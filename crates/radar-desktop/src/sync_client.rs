use futures_util::StreamExt;
use radar_core::{
    DEFAULT_MOLI_PROCESS_TIMEOUT_SECS, DeleteTrackedRequest, JobsPage, ListingSourceMode,
    ListingSourceUpdateRequest, Platform, PlatformHealth, PlatformToggleRequest,
    RetentionUpdateRequest, ScheduleUpdateRequest, ServerConfig, ServerHealthSnapshot, ServerJob,
    ServerTuning, TrackedCheckResponse, TrackedEventsResponse, TrackedJob, TrackedListResponse,
    UpsertTrackedRequest, WreqTransport,
};
use std::io::Write;
use std::path::Path;
use std::time::Duration;
use thiserror::Error;
use url::Url;
use wreq::Client;

/// Per-request HTTP timeout for server-side actions that may invoke the `moli` headless browser
/// fallback (`POST /jobs/.../refresh-detail` and `POST /tracked/.../check`).
///
/// Exceeds `DEFAULT_MOLI_PROCESS_TIMEOUT_SECS` (40s) with overhead for the initial HTTP attempt,
/// HTML parsing, SQLite persistence, and Tailscale RTT so valid `moli` fallbacks do not trigger
/// false client timeouts.
pub const REMOTE_MOLI_ACTION_TIMEOUT: Duration =
    Duration::from_secs(DEFAULT_MOLI_PROCESS_TIMEOUT_SECS + 15);

/// Validates that a server base URL is an `http://` or `https://` URL with a host
/// and no query string or fragment, returning the normalized string without a trailing slash.
pub fn validate_server_url(raw: &str) -> Result<String, String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err("Server URL cannot be empty".to_string());
    }
    let parsed = Url::parse(trimmed).map_err(|e| format!("Invalid server URL: {e}"))?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err("Server URL must start with http:// or https://".to_string());
    }
    if parsed.host_str().is_none_or(str::is_empty) {
        return Err("Server URL must include a host".to_string());
    }
    if parsed.query().is_some() || parsed.fragment().is_some() {
        return Err("Server URL cannot include a query string or fragment".to_string());
    }
    Ok(parsed.as_str().trim_end_matches('/').to_string())
}

#[derive(Debug, Error)]
pub enum SyncClientError {
    #[error("HTTP error contacting Radar server: {0}")]
    Http(String),
    #[error("server returned status {status}: {body}")]
    ServerStatus {
        status: u16,
        body: String,
        retry_after_secs: Option<u64>,
    },
    #[error("failed to decode server response: {0}")]
    Decode(String),
}

/// Tailscale HTTP client talking to `radar-server` sync & control endpoints.
#[derive(Clone)]
pub struct ServerClient {
    client: Client,
    base_url: String,
}

impl ServerClient {
    /// Builds a direct Tailscale client reusing `WreqTransport::plain_local()` (`.no_proxy()`).
    pub fn new(base_url: impl Into<String>) -> Result<Self, SyncClientError> {
        let transport =
            WreqTransport::plain_local().map_err(|e| SyncClientError::Http(e.to_string()))?;
        Ok(Self::with_client(transport.client(), base_url))
    }

    /// Reuses an existing `wreq::Client` connection pool and TLS context (wreq/reqwest docs).
    pub fn with_client(client: Client, base_url: impl Into<String>) -> Self {
        Self {
            client,
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub async fn fetch_jobs_since(
        &self,
        since_seq: i64,
        limit: usize,
    ) -> Result<JobsPage, SyncClientError> {
        let url = format!("{}/jobs?since_seq={since_seq}&limit={limit}", self.base_url);
        send_json(self.client.get(&url)).await
    }

    pub async fn fetch_health(&self) -> Result<ServerHealthSnapshot, SyncClientError> {
        let url = format!("{}/health", self.base_url);
        send_json(self.client.get(&url)).await
    }

    pub async fn acknowledge_coverage_gap(
        &self,
        platform: Platform,
    ) -> Result<PlatformHealth, SyncClientError> {
        let url = format!(
            "{}/health/{}/acknowledge-gap",
            self.base_url,
            platform.as_str()
        );
        send_json(self.client.post(&url)).await
    }

    pub async fn update_schedule(
        &self,
        window_start_eet: &str,
        window_end_eet: &str,
    ) -> Result<ServerConfig, SyncClientError> {
        let url = format!("{}/config/schedule", self.base_url);
        let body = ScheduleUpdateRequest {
            window_start_eet: window_start_eet.to_string(),
            window_end_eet: window_end_eet.to_string(),
        };
        send_json(self.client.put(&url).json(&body)).await
    }

    pub async fn update_retention_days(&self, days: u32) -> Result<ServerConfig, SyncClientError> {
        let url = format!("{}/config/retention", self.base_url);
        let body = RetentionUpdateRequest {
            tracked_event_retention_days: days,
        };
        send_json(self.client.put(&url).json(&body)).await
    }

    pub async fn update_tuning(
        &self,
        tuning: &ServerTuning,
    ) -> Result<ServerConfig, SyncClientError> {
        let url = format!("{}/config/tuning", self.base_url);
        send_json(self.client.put(&url).json(&tuning.clamped())).await
    }

    pub async fn set_paused(&self, paused: bool) -> Result<ServerConfig, SyncClientError> {
        let path = if paused {
            "/control/pause"
        } else {
            "/control/resume"
        };
        let url = format!("{}{path}", self.base_url);
        send_json(self.client.post(&url)).await
    }

    pub async fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<ServerConfig, SyncClientError> {
        let url = format!("{}/control/platforms/{}", self.base_url, platform.as_str());
        send_json(
            self.client
                .put(&url)
                .json(&PlatformToggleRequest { enabled }),
        )
        .await
    }

    pub async fn set_platform_listing_source(
        &self,
        platform: Platform,
        listing_source_mode: ListingSourceMode,
    ) -> Result<ServerConfig, SyncClientError> {
        let url = format!(
            "{}/config/platforms/{}/source",
            self.base_url,
            platform.as_str()
        );
        send_json(self.client.put(&url).json(&ListingSourceUpdateRequest {
            listing_source_mode,
        }))
        .await
    }

    /// Triggers a one-shot Stage 2 detail refresh on `radar-server` (#29).
    /// Accepts HTTP `200 OK` (refreshed) and `202 Accepted` (deferred).
    pub async fn refresh_job_detail(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<ServerJob, SyncClientError> {
        let url = format!(
            "{}/jobs/{}/{}/refresh-detail",
            self.base_url,
            platform.as_str(),
            external_id
        );
        send_json(self.client.post(&url).timeout(REMOTE_MOLI_ACTION_TIMEOUT)).await
    }

    pub async fn fetch_tracked(&self) -> Result<TrackedListResponse, SyncClientError> {
        let url = format!("{}/tracked", self.base_url);
        send_json(self.client.get(&url)).await
    }

    pub async fn fetch_tracked_events_since(
        &self,
        since_seq: i64,
        limit: usize,
    ) -> Result<TrackedEventsResponse, SyncClientError> {
        let url = format!(
            "{}/tracked/events?since_seq={since_seq}&limit={limit}",
            self.base_url
        );
        send_json(self.client.get(&url)).await
    }

    pub async fn upsert_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        body: &UpsertTrackedRequest,
    ) -> Result<TrackedJob, SyncClientError> {
        let url = format!(
            "{}/tracked/{}/{}",
            self.base_url,
            platform.as_str(),
            external_id
        );
        send_json(self.client.put(&url).json(body)).await
    }

    pub async fn delete_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        body: &DeleteTrackedRequest,
    ) -> Result<Option<TrackedJob>, SyncClientError> {
        let url = format!(
            "{}/tracked/{}/{}",
            self.base_url,
            platform.as_str(),
            external_id
        );
        let resp = self
            .client
            .delete(&url)
            .json(body)
            .send()
            .await
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        if resp.status().as_u16() == 204 {
            return Ok(None);
        }
        parse_json_response(resp).await.map(Some)
    }

    pub async fn check_tracked_now(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<TrackedCheckResponse, SyncClientError> {
        let url = format!(
            "{}/tracked/{}/{}/check",
            self.base_url,
            platform.as_str(),
            external_id
        );
        send_json(self.client.post(&url).timeout(REMOTE_MOLI_ACTION_TIMEOUT)).await
    }

    /// Streams a WAL-safe `VACUUM INTO` snapshot from `POST /backup/export` directly to `dest_path`
    /// in chunks without buffering the database in memory, calling `sync_all()` before returning (#28).
    pub async fn export_server_backup_to(&self, dest_path: &Path) -> Result<u64, SyncClientError> {
        if dest_path.exists() {
            return Err(SyncClientError::Http(format!(
                "backup destination already exists: {}",
                dest_path.display()
            )));
        }
        let url = format!("{}/backup/export", self.base_url);
        let resp = self
            .client
            .post(&url)
            .timeout(Duration::from_secs(300))
            .send()
            .await
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let status = resp.status().as_u16();
        if !(200..300).contains(&status) {
            let body = resp
                .text()
                .await
                .map_err(|e| SyncClientError::Http(e.to_string()))?;
            return Err(SyncClientError::ServerStatus {
                status,
                body,
                retry_after_secs: None,
            });
        }

        if let Some(parent) = dest_path.parent()
            && !parent.as_os_str().is_empty()
            && let Err(err) = std::fs::create_dir_all(parent)
        {
            return Err(SyncClientError::Http(format!(
                "failed to create backup directory: {err}"
            )));
        }

        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(dest_path)
            .map_err(|e| SyncClientError::Http(format!("failed to create backup file: {e}")))?;

        let mut stream = resp.bytes_stream();
        let mut total = 0u64;
        while let Some(chunk_res) = stream.next().await {
            let chunk = match chunk_res {
                Ok(c) => c,
                Err(err) => {
                    drop(file);
                    let _ = std::fs::remove_file(dest_path);
                    return Err(SyncClientError::Http(err.to_string()));
                }
            };
            if let Err(err) = file.write_all(&chunk) {
                drop(file);
                let _ = std::fs::remove_file(dest_path);
                return Err(SyncClientError::Http(format!(
                    "failed to write backup file: {err}"
                )));
            }
            total = total.saturating_add(chunk.len() as u64);
        }

        if let Err(err) = file.sync_all() {
            drop(file);
            let _ = std::fs::remove_file(dest_path);
            return Err(SyncClientError::Http(format!(
                "failed to sync backup file: {err}"
            )));
        }
        Ok(total)
    }
}

async fn send_json<T: serde::de::DeserializeOwned>(
    req: wreq::RequestBuilder,
) -> Result<T, SyncClientError> {
    let resp = req
        .send()
        .await
        .map_err(|e| SyncClientError::Http(e.to_string()))?;
    parse_json_response(resp).await
}

async fn parse_json_response<T: serde::de::DeserializeOwned>(
    resp: wreq::Response,
) -> Result<T, SyncClientError> {
    let status = resp.status().as_u16();
    let retry_after_secs = resp
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.trim().parse::<u64>().ok());
    let text = resp
        .text()
        .await
        .map_err(|e| SyncClientError::Http(e.to_string()))?;
    if !(200..300).contains(&status) {
        return Err(SyncClientError::ServerStatus {
            status,
            body: text,
            retry_after_secs,
        });
    }
    serde_json::from_str(&text).map_err(|e| SyncClientError::Decode(e.to_string()))
}
