use chrono::Utc;
use futures_util::StreamExt;
use radar_core::{
    BoxFuture, Clock, HttpRequest, HttpResponse, HttpTransport, Platform, ScrapedJob,
    TransportError,
};
use radar_server::{AppState, build_router};
use radar_storage::ServerStore;
use std::fs;
use std::sync::Arc;
use tempfile::tempdir;
use tokio::net::TcpListener;

struct NoopTransport;

impl HttpTransport for NoopTransport {
    fn get(&self, _req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
        Box::pin(async { Err(TransportError::Network("unused".into())) })
    }
}

struct FixedClock;

impl Clock for FixedClock {
    fn now_utc(&self) -> chrono::DateTime<Utc> {
        Utc::now()
    }
}

async fn spawn_server(dir: &std::path::Path) -> (String, ServerStore, Arc<AppState>) {
    let store = ServerStore::open(dir.join("server.db")).unwrap();
    let state = Arc::new(AppState::new(
        store.clone(),
        Arc::new(NoopTransport),
        Arc::new(FixedClock),
    ));
    let router = build_router(Arc::clone(&state));
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });
    (format!("http://{addr}"), store, state)
}

fn count_temp_files(dir: &std::path::Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .flatten()
        .filter(|e| {
            e.file_name()
                .to_str()
                .is_some_and(|n| n.starts_with("radar-backup-") && n.ends_with(".db.tmp"))
        })
        .count()
}

async fn assert_temp_files_cleaned(dir: &std::path::Path, context: &str) {
    for _ in 0..50 {
        if count_temp_files(dir) == 0 {
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    assert_eq!(count_temp_files(dir), 0, "{context}");
}

#[tokio::test]
async fn backup_export_streams_valid_sqlite_cleans_temp_file_and_enforces_single_flight() {
    let dir = tempdir().unwrap();
    let (base_url, store, state) = spawn_server(dir.path()).await;

    let now = Utc::now();
    store
        .insert_job_if_unseen(&ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "srv-wal-1".into(),
            title: "Server WAL job".into(),
            description: "Committed in WAL".into(),
            url: "https://mostaql.com/project/srv-wal-1".into(),
            budget_min: Some(100.0),
            budget_max: Some(300.0),
            currency: Some("USD".into()),
            budget_raw: None,
            category: None,
            skills: vec!["rust".into()],
            offers_count: Some(2),
            offers_count_is_lower_bound: false,
            project_type: None,
            renew_every: None,
            renew_raw: None,
            duration_raw: None,
            duration_days: None,
            project_status: None,
            client_metrics_json: None,
            attachments_json: None,
            last_activity_at: None,
            agreed_price: None,
            agreed_duration_days: None,
            views_count: None,
            work_started_at: None,
            completed_at: None,
            category_id: None,
            posted_at: Some(now),
            posted_raw: None,
            scraped_at: now,
        })
        .unwrap();

    let client = wreq::Client::builder().no_proxy().build().unwrap();
    let resp = client
        .post(format!("{base_url}/backup/export"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status().as_u16(), 200);
    assert_eq!(
        resp.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok()),
        Some("application/octet-stream")
    );
    assert!(
        resp.headers()
            .get("content-disposition")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|v| v.contains("radar-server-backup.db"))
    );

    let mut bytes = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.unwrap());
    }
    assert!(bytes.starts_with(b"SQLite format 3\0"));

    let out_path = dir.path().join("downloaded.db");
    fs::write(&out_path, &bytes).unwrap();
    let restored = ServerStore::open(&out_path).unwrap();
    assert!(restored.exists(Platform::Mostaql, "srv-wal-1").unwrap());
    assert_temp_files_cleaned(
        dir.path(),
        "temp snapshot file was not cleaned up after successful download",
    )
    .await;

    // Early client drop must clean up the temp snapshot and release the lock.
    let early = client
        .post(format!("{base_url}/backup/export"))
        .send()
        .await
        .unwrap();
    assert_eq!(early.status().as_u16(), 200);
    drop(early);
    assert_temp_files_cleaned(
        dir.path(),
        "temp snapshot file was not cleaned up after early client drop",
    )
    .await;

    // Concurrent lock contention returns 409 Conflict, and succeeds once released.
    let permit = state.backup_lock.clone().lock_owned().await;
    let conflict = client
        .post(format!("{base_url}/backup/export"))
        .send()
        .await
        .unwrap();
    assert_eq!(conflict.status().as_u16(), 409);
    drop(permit);

    let after_release = client
        .post(format!("{base_url}/backup/export"))
        .send()
        .await
        .unwrap();
    assert_eq!(after_release.status().as_u16(), 200);
    let _ = after_release.bytes().await.unwrap();
    assert_temp_files_cleaned(
        dir.path(),
        "temp snapshot file was not cleaned up after successful download",
    )
    .await;
}
