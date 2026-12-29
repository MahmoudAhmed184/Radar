use crate::bridge::AuthFetchDispatchResult;
use crate::proposal_sync::AuthFetchPort;
use radar_core::{
    AuthFetchStatus, Platform, PrefillFormLimits, PrefillPagePrecheck, PrefillRequest, ScrapedJob,
    clamp_delivery_days, generate_uuid_v4, is_allowed_auth_fetch, parse_prefill_page_precheck,
    platform_min_bid_usd,
};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::sync::{Arc, Mutex};

const MAX_CACHED_JOB_FORM_LIMITS: usize = 512;

#[derive(Default)]
struct FormLimitsCacheInner {
    per_platform: BTreeMap<Platform, PrefillFormLimits>,
    per_job: HashMap<String, PrefillFormLimits>,
    per_job_order: VecDeque<String>,
}

/// Thread-safe cache of live-observed per-platform defaults and per-job form bounds (`#88`).
///
/// Resolution order (highest precedence first):
/// 1. Per-job live bounds (e.g. Nafezly dynamic `#cost` `min`/`max` for a specific project)
/// 2. Per-platform live defaults (e.g. `days_min`/`days_max`/`days_step`/`body_max_length`)
/// 3. Verified static platform baselines (`PrefillFormLimits::baseline_for_platform`)
#[derive(Clone, Default)]
pub struct PrefillFormLimitsCache {
    inner: Arc<Mutex<FormLimitsCacheInner>>,
}

impl std::fmt::Debug for PrefillFormLimitsCache {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let guard = self.inner.lock().expect("form limits cache mutex");
        f.debug_struct("PrefillFormLimitsCache")
            .field("platforms", &guard.per_platform.len())
            .field("jobs", &guard.per_job.len())
            .finish()
    }
}

impl PrefillFormLimitsCache {
    pub fn new() -> Self {
        Self::default()
    }

    /// Records observed form limits for a platform and optional composite job key (`"platform:id"`).
    ///
    /// When `job_key` is `Some`, all fields are cached for that job while only platform-wide
    /// attributes (`days_*`, `bid_step`, `body_max_length`, and unbounded `bid_min` floors like
    /// Mostaql's `$25`) promote to the platform default so per-project budget caps (e.g. Nafezly
    /// `#cost max="100"`) never leak onto unrelated projects.
    pub fn record(&self, platform: Platform, job_key: Option<&str>, limits: PrefillFormLimits) {
        let clean = limits.sanitized();
        if clean.is_empty() {
            return;
        }
        let mut guard = self.inner.lock().expect("form limits cache mutex");

        if let Some(raw_key) = job_key.map(str::trim).filter(|k| !k.is_empty()) {
            let key = raw_key.to_string();
            let merged = match guard.per_job.get(&key).copied() {
                Some(prev) => clean.merge_over(prev),
                None => {
                    guard.per_job_order.push_back(key.clone());
                    while guard.per_job_order.len() > MAX_CACHED_JOB_FORM_LIMITS {
                        if let Some(oldest) = guard.per_job_order.pop_front() {
                            guard.per_job.remove(&oldest);
                        }
                    }
                    clean
                }
            };
            guard.per_job.insert(key, merged);

            let platform_slice = PrefillFormLimits {
                bid_min: if clean.bid_max.is_none() || platform == Platform::Mostaql {
                    clean.bid_min
                } else {
                    None
                },
                bid_max: None,
                bid_step: clean.bid_step,
                days_min: clean.days_min,
                days_max: clean.days_max,
                days_step: clean.days_step,
                body_max_length: clean.body_max_length,
            };
            if !platform_slice.is_empty() {
                let prev = guard
                    .per_platform
                    .get(&platform)
                    .copied()
                    .unwrap_or_default();
                guard
                    .per_platform
                    .insert(platform, platform_slice.merge_over(prev));
            }
        } else {
            let prev = guard
                .per_platform
                .get(&platform)
                .copied()
                .unwrap_or_default();
            guard.per_platform.insert(platform, clean.merge_over(prev));
        }
    }

    pub fn record_for_job(&self, job: &ScrapedJob, limits: PrefillFormLimits) {
        self.record(job.platform, Some(&job.composite_key()), limits);
    }

    pub fn resolve_for_platform(&self, platform: Platform) -> PrefillFormLimits {
        let guard = self.inner.lock().expect("form limits cache mutex");
        let observed = guard
            .per_platform
            .get(&platform)
            .copied()
            .unwrap_or_default();
        observed.with_platform_baselines(platform)
    }

    pub fn resolve(&self, platform: Platform, job_key: Option<&str>) -> PrefillFormLimits {
        let guard = self.inner.lock().expect("form limits cache mutex");
        let platform_obs = guard
            .per_platform
            .get(&platform)
            .copied()
            .unwrap_or_default();
        let job_obs = job_key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .and_then(|k| guard.per_job.get(k).copied());
        let combined = match job_obs {
            Some(job_lim) => job_lim.merge_over(platform_obs),
            None => platform_obs,
        };
        combined.with_platform_baselines(platform)
    }

    pub fn resolve_for_job(&self, job: &ScrapedJob) -> PrefillFormLimits {
        self.resolve(job.platform, Some(&job.composite_key()))
    }
}

/// Optional read-only `auth_fetch` pre-check on an authenticated project page before launching
/// browser Autofill (`#88`).
///
/// Returns `None` when the extension is offline, the URL is not allowlisted, or the fetch hits a
/// transient/WAF/timeout error so callers transparently fall back to normal Autofill.
pub async fn precheck_prefill_page_via_auth_fetch(
    port: &dyn AuthFetchPort,
    platform: Platform,
    project_url: &str,
) -> Option<PrefillPagePrecheck> {
    if !port.is_connected() || !is_allowed_auth_fetch(platform, project_url, "GET") {
        return None;
    }
    let req_id = format!("prefill-precheck-{}", generate_uuid_v4());
    match port.auth_fetch(&req_id, platform, project_url).await {
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::Ok,
            login_detected: false,
            challenge_detected: false,
            body: Some(html),
            ..
        } => Some(parse_prefill_page_precheck(platform, &html)),
        AuthFetchDispatchResult::Response {
            status: AuthFetchStatus::LoginRequired,
            ..
        }
        | AuthFetchDispatchResult::Response {
            login_detected: true,
            ..
        } => Some(PrefillPagePrecheck {
            login_required: true,
            ..Default::default()
        }),
        _ => None,
    }
}

/// Synchronously runs [`precheck_prefill_page_via_auth_fetch`] from blocking worker threads
/// or synchronous tests without nesting Tokio runtimes (`#88`).
pub fn run_precheck_blocking(
    port: &dyn AuthFetchPort,
    platform: Platform,
    project_url: &str,
) -> Option<PrefillPagePrecheck> {
    if !port.is_connected() {
        return None;
    }
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        if handle.runtime_flavor() == tokio::runtime::RuntimeFlavor::MultiThread {
            tokio::task::block_in_place(|| {
                handle.block_on(precheck_prefill_page_via_auth_fetch(
                    port,
                    platform,
                    project_url,
                ))
            })
        } else {
            std::thread::scope(|s| {
                s.spawn(|| {
                    handle.block_on(precheck_prefill_page_via_auth_fetch(
                        port,
                        platform,
                        project_url,
                    ))
                })
                .join()
                .ok()
                .flatten()
            })
        }
    } else {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .ok()
            .and_then(|rt| {
                rt.block_on(precheck_prefill_page_via_auth_fetch(
                    port,
                    platform,
                    project_url,
                ))
            })
    }
}

/// Updates an outgoing [`PrefillRequest`] with freshly observed live pre-check findings
/// (clamping `amount` and `delivery_days` to live bounds, and clearing `delivery_days` on
/// recurring contracts).
pub fn apply_precheck_to_prefill_request(
    req: &mut PrefillRequest,
    platform: Platform,
    precheck: &PrefillPagePrecheck,
) {
    if precheck.recurring_form {
        req.delivery_days = None;
    } else if let Some(days) = req.delivery_days
        && let Ok((clamped_days, _)) = clamp_delivery_days(days, platform, precheck.form_limits)
    {
        req.delivery_days = Some(clamped_days);
    }

    if let Some(amount) = req.amount.filter(|v| v.is_finite() && *v > 0.0) {
        let floor = if platform == Platform::Mostaql {
            Some(platform_min_bid_usd(Platform::Mostaql) as f64)
        } else {
            None
        };
        let eff_min = match (
            precheck.form_limits.bid_min.filter(|v| v.is_finite()),
            floor,
        ) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (Some(a), None) => Some(a),
            (None, Some(b)) => Some(b),
            (None, None) => None,
        };
        let eff_max = precheck.form_limits.bid_max.filter(|v| v.is_finite());
        let valid_range = match (eff_min, eff_max) {
            (Some(lo), Some(hi)) => lo <= hi,
            _ => true,
        };
        if valid_range {
            let mut clamped = amount.round();
            if let Some(lo) = eff_min {
                clamped = clamped.max(lo.ceil());
            }
            if let Some(hi) = eff_max {
                clamped = clamped.min(hi.floor());
            }
            if let Some(step) = precheck
                .form_limits
                .bid_step
                .filter(|s| s.is_finite() && *s >= 1.0)
            {
                let base = eff_min.map(f64::ceil).unwrap_or(0.0);
                let snapped = base + ((clamped - base) / step).round() * step;
                let within_lo = eff_min.is_none_or(|lo| snapped >= lo.ceil());
                let within_hi = eff_max.is_none_or(|hi| snapped <= hi.floor());
                if within_lo && within_hi {
                    clamped = snapped;
                }
            }
            req.amount = Some(clamped);
        }
    }
}
