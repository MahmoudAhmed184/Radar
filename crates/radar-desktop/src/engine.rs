use crate::power::PowerEvent;
use crate::sync_client::{ServerClient, SyncClientError, validate_server_url};
use chrono::{DateTime, Duration as ChronoDuration, Utc};
use futures_util::StreamExt;
use radar_core::{
    ApplyPolicy, BackupResult, BrowserFallback, BrowserFallbackConfig, BrowserFallbackEnvOverrides,
    CleanupResult, Clock, CompiledProfile, CoverageCheckConfig, CoverageWarning,
    CursorExpiredPayload, DEFAULT_TRACKED_EVENT_RETENTION_DAYS, DeleteTrackedRequest, DesktopJob,
    DetailFetchMeta, DetailFetchStatus, DetailRefreshOutcome, FilterProfile, FreelancerProfile,
    HealthWarning, HistoryAutoPruneSchedule, HttpTransport, IntoSseStream, JobSource,
    ListingSourceMode, MoliPriority, MonitoringMode, NotificationDispatchMode,
    NotificationPreferences, NotificationState, NotificationTraySink, PaginatedCatchUpConfig,
    Platform, PlatformHealth, PrefillPricingConfig, PriorityGate, ProxyCredentials, ProxyMode,
    QuietHoursConfig, RefreshCooldown, RefreshCooldownReason, ResolvedProxy, ScoreTier, ScrapedJob,
    ScraperEngine, ScraperStore, ServerConfig, ServerEvent, ServerHealthSnapshot, ServerJob,
    ServerTuning, SseResyncPayload, TrackedCheckResponse, TrackedEvent, TrackedEventKind,
    TrackedJob, TrackedSnapshot, TrackingFetchOutcome, TrackingState, UpsertTrackedRequest,
    WreqTransport, apply_detail_block_to_health, check_detail_refresh_cooldown,
    check_detail_refresh_deferral, check_tracking_manual_cooldown_with_secs,
    clamp_tracked_event_retention_days, evaluate_compiled_profiles, evaluate_profiles,
    evaluate_tracking_age_caps_with_days, evaluate_tracking_poll_outcome_with_tuning,
    is_stale_khamsat_listing, is_within_cairo_window, next_jittered_poll_interval_with_bounds,
    next_tracked_poll_interval_with_tuning, resolve_notification_state, truncate_utc_secs,
};
use radar_storage::{CatchUpJobOutcome, DesktopStore, StorageError, SyncState};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU8, Ordering},
};
use std::time::Duration;
use tokio::sync::{Notify, watch};
use tokio::task::JoinSet;
use tracing::{info, warn};

/// Domain bitflags indicating which slices of `AppState` changed on an engine UI wake.
pub struct UiDirty;

const TRACKED_EVENTS_PAGE_LIMIT: usize = 500;
const MAX_TRACKED_EVENT_CATCHUP_PAGES: usize = 100;
const SSE_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// Three times `radar-server`'s 15-second SSE keep-alive comment interval so half-open TCP
/// stalls time out at the HTTP chunk layer while quiet streams receiving `: keep-alive`
/// comments stay connected (#99).
const DEFAULT_SSE_READ_TIMEOUT: Duration = Duration::from_secs(45);
const SSE_TCP_KEEPALIVE: Duration = Duration::from_secs(15);
const SSE_TCP_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(5);
const SSE_TCP_KEEPALIVE_RETRIES: u32 = 3;

fn build_sse_client(read_timeout: Duration) -> Result<wreq::Client, wreq::Error> {
    wreq::Client::builder()
        .no_proxy()
        .connect_timeout(SSE_CONNECT_TIMEOUT)
        .read_timeout(read_timeout)
        .tcp_keepalive(Some(SSE_TCP_KEEPALIVE))
        .tcp_keepalive_interval(Some(SSE_TCP_KEEPALIVE_INTERVAL))
        .tcp_keepalive_retries(Some(SSE_TCP_KEEPALIVE_RETRIES))
        .build()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum CatchUpIngestStatus {
    Inserted,
    Merged,
    Skipped,
}

impl UiDirty {
    pub const JOBS: u8 = 1 << 0;
    pub const HEALTH: u8 = 1 << 1;
    pub const TRACKED: u8 = 1 << 2;
    pub const PROPOSALS: u8 = 1 << 3;
    pub const CONFIG: u8 = 1 << 4;
    pub const ALL: u8 = 0xFF;
}

/// Pre-loaded ingestion context shared across a catch-up page or local poll batch so per-job
/// ingestion does not re-query SQLite or re-compile filter profiles for every row.
struct BatchIngestContext {
    profiles: Vec<FilterProfile>,
    compiled: Vec<CompiledProfile>,
    has_active_profiles: bool,
    sync: SyncState,
    quiet: QuietHoursConfig,
    platform_enabled: [bool; 4],
    platform_alerts_muted: [bool; 4],
    freelancer_profile: FreelancerProfile,
    apply_policy: ApplyPolicy,
    prefill_settings: PrefillPricingConfig,
}

impl BatchIngestContext {
    fn load(store: &DesktopStore) -> Result<Self, String> {
        let (profiles, sync, quiet) = store.get_ingestion_context().map_err(|e| e.to_string())?;
        let compiled: Vec<CompiledProfile> =
            profiles.iter().map(CompiledProfile::compile).collect();
        let has_active_profiles = profiles.iter().any(|p| p.enabled);
        let mut platform_enabled = [true; 4];
        let mut platform_alerts_muted = [false; 4];
        if let Ok(prefs) = store.list_platform_preferences() {
            for pref in prefs {
                let idx = platform_slot(pref.platform);
                platform_enabled[idx] = pref.enabled;
                platform_alerts_muted[idx] = pref.alerts_muted;
            }
        }
        let freelancer_profile = store.get_freelancer_profile().unwrap_or_default();
        let apply_policy = store.get_apply_policy().unwrap_or_default();
        let prefill_settings = store.get_prefill_settings().unwrap_or_default();
        Ok(Self {
            profiles,
            compiled,
            has_active_profiles,
            sync,
            quiet,
            platform_enabled,
            platform_alerts_muted,
            freelancer_profile,
            apply_policy,
            prefill_settings,
        })
    }
}

#[inline]
fn platform_slot(p: Platform) -> usize {
    match p {
        Platform::Mostaql => 0,
        Platform::Khamsat => 1,
        Platform::Nafezly => 2,
        Platform::Kafiil => 3,
    }
}

/// Alert-eligible job queued during a local scrape batch along with its instant static tier (#64).
type LocalDispatchCandidate = (i64, ScrapedJob, Vec<String>, ScoreTier);

/// Optional UI wake callback notified whenever background sync or local fallback changes state.
pub type UiWake = Arc<dyn Fn() + Send + Sync>;
/// Optional live-arrival callback invoked for newly inserted, filter-matched jobs (`#167`).
pub type ArrivalHook = Arc<dyn Fn(DesktopJob) + Send + Sync>;

/// Per-loop state for the desktop local tracking coordinator (#76), tracking startup stagger,
/// scrape-window open transitions, and hourly 90-day event pruning.
#[derive(Debug, Default)]
pub struct LocalTrackingLoopState {
    initialized: bool,
    was_in_window: bool,
    last_prune: Option<DateTime<Utc>>,
}

impl LocalTrackingLoopState {
    pub fn new() -> Self {
        Self::default()
    }
}

/// Explicit outcome of syncing a desktop platform toggle to the Tailscale server.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PlatformSyncOutcome {
    Synced(ServerConfig),
    SavedLocallyOffline(String),
}

/// Routing decision for a manual Stage 2 detail refresh under the active monitoring mode (#29).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DetailRefreshRoute {
    Server,
    Local,
}

/// Resolves where a manual Stage 2 detail refresh should execute for `(mode, local_ip_enabled)` (#29).
pub fn resolve_detail_refresh_route(
    mode: MonitoringMode,
    local_ip_enabled: bool,
) -> DetailRefreshRoute {
    match mode {
        MonitoringMode::Local => DetailRefreshRoute::Local,
        MonitoringMode::Radar if local_ip_enabled => DetailRefreshRoute::Local,
        MonitoringMode::Radar => DetailRefreshRoute::Server,
    }
}

/// Outcome of a desktop-initiated manual Stage 2 detail refresh (#29).
#[derive(Debug, Clone, PartialEq)]
pub enum DesktopRefreshOutcome {
    Refreshed(DesktopJob),
    Deferred(DesktopJob),
    Throttled(RefreshCooldown),
    Failed {
        status: Option<u16>,
        error: String,
        job: Option<DesktopJob>,
    },
}

/// Single rule deriving desired remote server scraping state in Tailscale server mode.
pub fn desired_server_platform_enabled(platform_enabled: bool, local_ip_enabled: bool) -> bool {
    platform_enabled && !local_ip_enabled
}

/// Explicit remote-server connection lifecycle (mirroring `anomalyco/rune` fetch `Status`
/// paired with a monotonic generation guard so stale responses are ignored).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ServerConnectionState {
    Disconnected,
    Connecting { url: String },
    Connected { url: String, sse_live: bool },
    Error { url: String, message: String },
}

struct ConnectionTracker {
    generation: u64,
    monitoring_mode: MonitoringMode,
    state: ServerConnectionState,
    last_health: Option<ServerHealthSnapshot>,
    status_seq: u64,
    status_message: Option<String>,
}

impl ConnectionTracker {
    fn new(monitoring_mode: MonitoringMode) -> Self {
        Self {
            generation: 0,
            monitoring_mode,
            state: ServerConnectionState::Disconnected,
            last_health: None,
            status_seq: 0,
            status_message: None,
        }
    }

    fn set_status(&mut self, msg: String) {
        self.status_seq = self.status_seq.wrapping_add(1);
        self.status_message = Some(msg);
    }
}

/// Maximum number of completed suspend/resume spans retained for `OutageGap` exclusion (#77).
const MAX_RECORDED_SLEEP_SPANS: usize = 16;
/// Default delay before the first platform recovery discovery poll after system wake (#77).
const DEFAULT_WAKE_STAGGER_BASE: Duration = Duration::from_secs(2);
/// Default spacing between consecutive platforms' recovery discovery polls after wake (#77).
const DEFAULT_WAKE_STAGGER_STEP: Duration = Duration::from_secs(3);
/// Maximum extra time to wait for slow platforms before flushing coalesced wake alerts (#77).
const DEFAULT_WAKE_COALESCE_TIMEOUT: Duration = Duration::from_secs(30);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct SleepSignal {
    suspended: bool,
    wake_seq: u64,
}

#[derive(Debug)]
struct WakeAlertCoalescer {
    wake_seq: u64,
    pending_platforms: BTreeSet<Platform>,
    counts: BTreeMap<Platform, usize>,
    job_ids: Vec<i64>,
}

#[derive(Debug, Default)]
struct SleepWakeState {
    suspended: bool,
    wake_seq: u64,
    suspended_at: Option<DateTime<Utc>>,
    sleep_spans: Vec<(DateTime<Utc>, DateTime<Utc>)>,
    wake_coalesce: Option<WakeAlertCoalescer>,
}

/// Desktop background engine coordinating:
/// - A single active [`MonitoringMode`] (`radar` or `local`) at any time
/// - `radar`: Catch-up sync, live SSE, remote controls, and optional Local IP fallback
/// - `local`: Direct scraping for all four platforms with local pause & Cairo time window
#[derive(Clone)]
pub struct DesktopEngine {
    pub store: DesktopStore,
    transport: Arc<dyn HttpTransport>,
    clock: Arc<dyn Clock>,
    sink: Arc<dyn NotificationTraySink>,
    api_client: Option<wreq::Client>,
    sse_client: Option<wreq::Client>,
    sse_read_timeout: Duration,
    tracker: Arc<Mutex<ConnectionTracker>>,
    quiet_seed: Arc<Mutex<BTreeSet<Platform>>>,
    /// Tracks `(mode, platform)` pairs that have completed at least one poll in the current
    /// desktop session so restarting in Local mode never emits a false outage-gap warning (#27).
    local_session_polled: Arc<Mutex<BTreeSet<(MonitoringMode, Platform)>>>,
    /// Tracks `(platform, detected_at_ms)` coverage-gap warnings already popped via OS alerts (#94).
    notified_coverage_warnings: Arc<Mutex<BTreeSet<(Platform, i64)>>>,
    sleep_state: Arc<Mutex<SleepWakeState>>,
    sleep_signal_tx: Arc<watch::Sender<SleepSignal>>,
    wake_stagger_base: Duration,
    wake_stagger_step: Duration,
    wake_coalesce_timeout: Duration,
    catchup_cfg: PaginatedCatchUpConfig,
    pending_toasts: Arc<Mutex<Vec<String>>>,
    moli_gate: PriorityGate,
    browser_fallback: Option<BrowserFallback>,
    moli_env_overrides: BrowserFallbackEnvOverrides,
    wreq_transport: Option<Arc<WreqTransport>>,
    url_changed_tx: Arc<watch::Sender<u64>>,
    local_config_notify: Arc<Notify>,
    dirty_domains: Arc<AtomicU8>,
    ui_wake: Arc<Mutex<Option<UiWake>>>,
    arrival_hook: Arc<Mutex<Option<ArrivalHook>>>,
}

impl DesktopEngine {
    pub fn new(
        store: DesktopStore,
        transport: Arc<dyn HttpTransport>,
        clock: Arc<dyn Clock>,
        sink: Arc<dyn NotificationTraySink>,
    ) -> Self {
        let (url_changed_tx, _) = watch::channel(0_u64);
        let (sleep_signal_tx, _) = watch::channel(SleepSignal {
            suspended: false,
            wake_seq: 0,
        });
        let sync = store.get_sync_state().ok();
        let initial_mode = sync
            .as_ref()
            .map(|s| s.monitoring_mode)
            .unwrap_or(MonitoringMode::Radar);
        let initial_notif_prefs = sync
            .as_ref()
            .map(SyncState::notification_preferences)
            .unwrap_or_default();
        sink.apply_notification_preferences(initial_notif_prefs);
        // Reuse `WreqTransport::plain_local()` (`.no_proxy()`) for Tailscale API requests so
        // system HTTP proxy env vars can never hijack desktop <-> server traffic (#29).
        // SSE keeps a separate no-proxy client with per-chunk read timeout & TCP keepalive
        // (no total request timeout) so half-open TCP stalls reconnect while keep-alives survive (#99).
        let api_client = WreqTransport::plain_local().ok().map(|t| t.client());
        let sse_read_timeout = DEFAULT_SSE_READ_TIMEOUT;
        let sse_client = build_sse_client(sse_read_timeout).ok();
        Self {
            store,
            transport,
            clock,
            sink,
            api_client,
            sse_client,
            sse_read_timeout,
            tracker: Arc::new(Mutex::new(ConnectionTracker::new(initial_mode))),
            quiet_seed: Arc::new(Mutex::new(BTreeSet::new())),
            local_session_polled: Arc::new(Mutex::new(BTreeSet::new())),
            notified_coverage_warnings: Arc::new(Mutex::new(BTreeSet::new())),
            sleep_state: Arc::new(Mutex::new(SleepWakeState::default())),
            sleep_signal_tx: Arc::new(sleep_signal_tx),
            wake_stagger_base: DEFAULT_WAKE_STAGGER_BASE,
            wake_stagger_step: DEFAULT_WAKE_STAGGER_STEP,
            wake_coalesce_timeout: DEFAULT_WAKE_COALESCE_TIMEOUT,
            catchup_cfg: PaginatedCatchUpConfig::default(),
            pending_toasts: Arc::new(Mutex::new(Vec::new())),
            moli_gate: PriorityGate::new(),
            browser_fallback: None,
            moli_env_overrides: BrowserFallbackEnvOverrides::from_env(),
            wreq_transport: None,
            url_changed_tx: Arc::new(url_changed_tx),
            local_config_notify: Arc::new(Notify::new()),
            dirty_domains: Arc::new(AtomicU8::new(0)),
            ui_wake: Arc::new(Mutex::new(None)),
            arrival_hook: Arc::new(Mutex::new(None)),
        }
    }

    /// Registers a hook called for every newly inserted live job that passes Inbox Filters (`#167`).
    pub fn set_arrival_hook(&self, hook: ArrivalHook) {
        *self.arrival_hook.lock().expect("arrival_hook mutex") = Some(hook);
    }

    fn notify_arrival_hook(&self, job: DesktopJob) {
        let cb = self
            .arrival_hook
            .lock()
            .expect("arrival_hook mutex")
            .clone();
        if let Some(f) = cb {
            f(job);
        }
    }

    /// Overrides post-wake recovery stagger and alert-coalescing timeout (primarily for tests).
    pub fn with_wake_timing(
        mut self,
        stagger_base: Duration,
        stagger_step: Duration,
        coalesce_timeout: Duration,
    ) -> Self {
        self.wake_stagger_base = stagger_base;
        self.wake_stagger_step = stagger_step;
        self.wake_coalesce_timeout = coalesce_timeout;
        self
    }

    /// Overrides the SSE HTTP chunk idle read timeout (default 45s; primarily for tests).
    pub fn with_sse_read_timeout(mut self, timeout: Duration) -> Self {
        self.sse_read_timeout = timeout;
        self.sse_client = build_sse_client(timeout).ok();
        self
    }

    pub fn is_suspended(&self) -> bool {
        self.sleep_state
            .lock()
            .expect("sleep_state mutex")
            .suspended
    }

    pub fn recorded_sleep_spans(&self) -> Vec<(DateTime<Utc>, DateTime<Utc>)> {
        self.sleep_state
            .lock()
            .expect("sleep_state mutex")
            .sleep_spans
            .clone()
    }

    /// Computes total seconds within `[prev_success_at, now]` covered by recorded system suspend
    /// intervals so `OutageGap` detection ignores normal sleep spans (#77).
    pub fn recorded_sleep_overlap_secs(
        &self,
        prev_success_at: Option<DateTime<Utc>>,
        now: DateTime<Utc>,
    ) -> u64 {
        let Some(prev) = prev_success_at else {
            return 0;
        };
        if now <= prev {
            return 0;
        }
        let spans = self.recorded_sleep_spans();
        let mut clipped: Vec<(DateTime<Utc>, DateTime<Utc>)> = spans
            .into_iter()
            .filter_map(|(s, e)| {
                let start = s.max(prev);
                let end = e.min(now);
                (end > start).then_some((start, end))
            })
            .collect();
        if clipped.is_empty() {
            return 0;
        }
        clipped.sort_by_key(|(s, _)| *s);
        let mut merged_secs = 0_u64;
        let mut cur_start = clipped[0].0;
        let mut cur_end = clipped[0].1;
        for (s, e) in clipped.into_iter().skip(1) {
            if s <= cur_end {
                if e > cur_end {
                    cur_end = e;
                }
            } else {
                merged_secs = merged_secs.saturating_add(
                    u64::try_from(cur_end.signed_duration_since(cur_start).num_seconds())
                        .unwrap_or(0),
                );
                cur_start = s;
                cur_end = e;
            }
        }
        merged_secs.saturating_add(
            u64::try_from(cur_end.signed_duration_since(cur_start).num_seconds()).unwrap_or(0),
        )
    }

    /// Handles a system power-state transition (`PrepareForSleep(true)` / `PrepareForSleep(false)`):
    /// - `Suspend`: cancels in-flight local scrapes/tracked polls and records the suspend timestamp.
    /// - `Resume`: records the completed sleep span (for `OutageGap` suppression), arms wake-up
    ///   alert coalescing, staggers desktop-owned tracked polls, and wakes coordinator loops to
    ///   run staggered recovery discovery polls (#77).
    pub fn handle_power_event(&self, event: PowerEvent) {
        let now = self.clock.now_utc();
        match event {
            PowerEvent::Suspend => {
                let signal = {
                    let mut st = self.sleep_state.lock().expect("sleep_state mutex");
                    if st.suspended {
                        return;
                    }
                    st.suspended = true;
                    st.suspended_at = Some(now);
                    st.wake_coalesce = None;
                    SleepSignal {
                        suspended: true,
                        wake_seq: st.wake_seq,
                    }
                };
                let _ = self.sleep_signal_tx.send(signal);
                self.local_config_notify.notify_waiters();
            }
            PowerEvent::Resume => {
                let active_mode = self.monitoring_mode();
                let local_paused = active_mode == MonitoringMode::Local
                    && self
                        .store
                        .get_sync_state()
                        .is_ok_and(|sync| sync.local_paused);
                let pending_platforms: BTreeSet<Platform> = if local_paused {
                    BTreeSet::new()
                } else {
                    Platform::ALL
                        .into_iter()
                        .filter(|p| {
                            self.is_platform_enabled(*p)
                                && self.is_local_ip_enabled(active_mode, *p)
                        })
                        .collect()
                };
                let signal = {
                    let mut st = self.sleep_state.lock().expect("sleep_state mutex");
                    if let Some(start) = st.suspended_at.take()
                        && now > start
                    {
                        st.sleep_spans.push((start, now));
                        if st.sleep_spans.len() > MAX_RECORDED_SLEEP_SPANS {
                            let overflow = st.sleep_spans.len() - MAX_RECORDED_SLEEP_SPANS;
                            st.sleep_spans.drain(0..overflow);
                        }
                    }
                    st.suspended = false;
                    st.wake_seq = st.wake_seq.wrapping_add(1);
                    st.wake_coalesce =
                        (!pending_platforms.is_empty()).then(|| WakeAlertCoalescer {
                            wake_seq: st.wake_seq,
                            pending_platforms,
                            counts: BTreeMap::new(),
                            job_ids: Vec::new(),
                        });
                    SleepSignal {
                        suspended: false,
                        wake_seq: st.wake_seq,
                    }
                };

                if Platform::ALL
                    .into_iter()
                    .any(|p| self.should_poll_tracked_locally(active_mode, p))
                    && let Err(err) = self.store.stagger_tracked_next_polls(now)
                {
                    warn!(error = %err, "failed to stagger local tracked polls on system wake");
                }

                let _ = self.sleep_signal_tx.send(signal);
                self.local_config_notify.notify_waiters();
            }
        }
    }

    /// Flushes any buffered post-wake job summary alerts immediately (#77).
    pub fn flush_wake_job_summary(&self) {
        self.flush_wake_job_summary_for_seq(None);
    }

    fn flush_wake_job_summary_for_seq(&self, expected_seq: Option<u64>) {
        let completed = {
            let mut st = self.sleep_state.lock().expect("sleep_state mutex");
            let should_take = st
                .wake_coalesce
                .as_ref()
                .is_some_and(|wc| expected_seq.is_none_or(|seq| wc.wake_seq == seq));
            if should_take {
                st.wake_coalesce.take()
            } else {
                None
            }
        };
        if let Some(wc) = completed {
            self.dispatch_wake_job_summary(wc);
        }
    }

    fn record_wake_poll_result(
        &self,
        platform: Platform,
        still_enabled: bool,
        dispatch_candidates: &[LocalDispatchCandidate],
    ) -> bool {
        let (handled, completed) = {
            let mut st = self.sleep_state.lock().expect("sleep_state mutex");
            if let Some(wc) = st.wake_coalesce.as_mut()
                && wc.pending_platforms.remove(&platform)
            {
                if still_enabled && !dispatch_candidates.is_empty() {
                    *wc.counts.entry(platform).or_insert(0) += dispatch_candidates.len();
                    wc.job_ids
                        .extend(dispatch_candidates.iter().map(|(id, _, _, _)| *id));
                }
                let done = if wc.pending_platforms.is_empty() {
                    st.wake_coalesce.take()
                } else {
                    None
                };
                (true, done)
            } else {
                (false, None)
            }
        };
        if let Some(wc) = completed {
            self.dispatch_wake_job_summary(wc);
        }
        handled
    }

    fn drop_platform_from_wake_coalescer(&self, platform: Platform) {
        let completed = {
            let mut st = self.sleep_state.lock().expect("sleep_state mutex");
            if let Some(wc) = st.wake_coalesce.as_mut()
                && wc.pending_platforms.remove(&platform)
                && wc.pending_platforms.is_empty()
            {
                st.wake_coalesce.take()
            } else {
                None
            }
        };
        if let Some(wc) = completed {
            self.dispatch_wake_job_summary(wc);
        }
    }

    fn dispatch_wake_job_summary(&self, wc: WakeAlertCoalescer) {
        let counts: Vec<(Platform, usize)> = Platform::ALL
            .into_iter()
            .filter_map(|p| {
                wc.counts
                    .get(&p)
                    .copied()
                    .filter(|c| *c > 0)
                    .map(|c| (p, c))
            })
            .collect();
        if counts.is_empty() {
            return;
        }
        if let Err(err) = self.sink.notify_wake_job_summary(&counts) {
            warn!(
                kind = "wake_job_summary",
                error = %err,
                "recording failed wake summary notification state"
            );
            let _ = self
                .store
                .set_notification_state_batch(&wc.job_ids, NotificationState::Failed);
        }
    }

    /// Synchronizes the system tray menu with the current persisted monitoring mode,
    /// active scraper pause state, and desktop alert mute state (#77).
    pub fn sync_tray_menu(&self) {
        let Ok(sync) = self.store.get_sync_state() else {
            return;
        };
        let mode = self.monitoring_mode();
        let scraper_paused = match mode {
            MonitoringMode::Local => sync.local_paused,
            MonitoringMode::Radar => self
                .cached_server_health()
                .is_some_and(|h| h.config.global_paused),
        };
        self.sink
            .sync_tray_menu(mode, scraper_paused, sync.alerts_paused);
    }

    /// Persists desktop alert mute state and synchronizes the system tray menu immediately (#77).
    pub fn set_alerts_paused(&self, paused: bool) -> Result<(), String> {
        self.store
            .set_alerts_paused(paused)
            .map_err(|e| e.to_string())?;
        self.sync_tray_menu();
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(())
    }

    /// Reads persisted granular notification preferences, falling back to defaults on error (#94).
    pub fn notification_preferences(&self) -> NotificationPreferences {
        self.store
            .get_sync_state()
            .map(|s| s.notification_preferences())
            .unwrap_or_default()
    }

    /// Pushes persisted notification preferences live into the active [`NotificationTraySink`] (#94).
    pub fn apply_notification_preferences_to_sink(&self) -> NotificationPreferences {
        let prefs = self.notification_preferences();
        self.sink.apply_notification_preferences(prefs);
        prefs
    }

    /// Persists granular notification preferences, updates the live sink, refreshes the tray
    /// badge, and notifies the UI (#94).
    pub fn set_notification_preferences(
        &self,
        prefs: &NotificationPreferences,
    ) -> Result<(), String> {
        self.store
            .set_notification_preferences(prefs)
            .map_err(|e| e.to_string())?;
        self.sink.apply_notification_preferences(*prefs);
        self.refresh_unread_badge();
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(())
    }

    fn notification_gate_for_platform(&self, platform: Platform) -> NotificationState {
        let alerts_paused = self
            .store
            .get_sync_state()
            .map(|s| s.alerts_paused)
            .unwrap_or(false);
        let in_quiet = self.is_quiet_hours_active().unwrap_or(false);
        let platform_muted = self
            .store
            .is_platform_alerts_muted(platform)
            .unwrap_or(false);
        resolve_notification_state(alerts_paused, in_quiet, platform_muted, false)
    }

    fn maybe_notify_health_warning(&self, warning: &HealthWarning) {
        if !self.is_platform_enabled(warning.platform) {
            info!(
                platform = %warning.platform,
                "suppressing health warning for disabled platform"
            );
            return;
        }
        if !self.notification_preferences().health_warnings_enabled {
            info!(
                platform = %warning.platform,
                "suppressing health warning popup (disabled in notification settings)"
            );
            return;
        }
        let gate = self.notification_gate_for_platform(warning.platform);
        if gate != NotificationState::Dispatched {
            info!(
                platform = %warning.platform,
                state = ?gate,
                "suppressing health warning popup"
            );
            return;
        }
        let _ = self.sink.notify_health_warning(warning);
    }

    fn maybe_notify_coverage_gap(&self, warning: &CoverageWarning) {
        if !self.is_platform_enabled(warning.platform) {
            return;
        }
        if !self.notification_preferences().coverage_gap_os_alerts {
            return;
        }
        if self.notification_gate_for_platform(warning.platform) != NotificationState::Dispatched {
            return;
        }
        let key = (warning.platform, warning.detected_at.timestamp_millis());
        let first_time = self
            .notified_coverage_warnings
            .lock()
            .expect("notified_coverage_warnings mutex")
            .insert(key);
        if first_time {
            let _ = self.sink.notify_coverage_gap(warning);
        }
    }

    fn maybe_notify_tracked_event(&self, ev: &TrackedEvent, title: &str) {
        if !ev.is_high_signal {
            return;
        }
        if !self.is_platform_enabled(ev.platform) {
            return;
        }
        if !self.notification_preferences().tracked_alerts_enabled {
            return;
        }
        if self.notification_gate_for_platform(ev.platform) != NotificationState::Dispatched {
            return;
        }
        let _ = self.sink.notify_tracked_event(ev, title);
    }

    fn maybe_notify_tracked_summary(&self, events: &[TrackedEvent]) {
        if events.is_empty() {
            return;
        }
        if !self.notification_preferences().tracked_alerts_enabled {
            return;
        }
        let alerts_paused = self
            .store
            .get_sync_state()
            .map(|s| s.alerts_paused)
            .unwrap_or(false);
        let in_quiet = self.is_quiet_hours_active().unwrap_or(false);
        if resolve_notification_state(alerts_paused, in_quiet, false, false)
            != NotificationState::Dispatched
        {
            return;
        }
        let deliverable: Vec<TrackedEvent> = events
            .iter()
            .filter(|ev| {
                self.is_platform_enabled(ev.platform)
                    && resolve_notification_state(
                        alerts_paused,
                        in_quiet,
                        self.store
                            .is_platform_alerts_muted(ev.platform)
                            .unwrap_or(false),
                        false,
                    ) == NotificationState::Dispatched
            })
            .cloned()
            .collect();
        if deliverable.is_empty() {
            return;
        }
        let _ = self.sink.notify_tracked_summary(&deliverable);
    }

    pub fn with_moli_gate(mut self, gate: PriorityGate) -> Self {
        self.moli_gate = gate;
        self
    }

    pub fn with_catchup_config(mut self, catchup_cfg: PaginatedCatchUpConfig) -> Self {
        self.catchup_cfg = catchup_cfg;
        self
    }

    pub fn with_browser_fallback(mut self, fallback: Option<BrowserFallback>) -> Self {
        self.browser_fallback = fallback;
        self
    }

    pub fn with_moli_env_overrides(mut self, overrides: BrowserFallbackEnvOverrides) -> Self {
        self.moli_env_overrides = overrides;
        self
    }

    pub fn with_wreq_transport(mut self, transport: Arc<WreqTransport>) -> Self {
        self.wreq_transport = Some(transport);
        self
    }

    pub fn wreq_transport(&self) -> Option<&Arc<WreqTransport>> {
        self.wreq_transport.as_ref()
    }

    pub fn browser_fallback(&self) -> Option<&BrowserFallback> {
        self.browser_fallback.as_ref()
    }

    pub fn moli_env_overrides(&self) -> BrowserFallbackEnvOverrides {
        self.moli_env_overrides.clone()
    }

    /// Re-reads persisted `moli` settings from `DesktopStore`, overlays active environment
    /// overrides, and pushes the effective config live into the shared `BrowserFallback`.
    pub fn reload_moli_config(&self) -> Result<BrowserFallbackConfig, String> {
        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        let effective = self
            .moli_env_overrides
            .apply_to(sync.browser_fallback_config());
        if let Some(fb) = &self.browser_fallback {
            fb.update_config(effective.clone());
        }
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(effective)
    }

    /// Persists `moli` settings and applies them live (honoring active environment overrides).
    pub fn apply_moli_settings(
        &self,
        enabled: bool,
        moli_path: &str,
        readiness_timeout_secs: u64,
        process_timeout_secs: u64,
    ) -> Result<BrowserFallbackConfig, String> {
        self.store
            .set_moli_settings(
                enabled,
                moli_path,
                readiness_timeout_secs,
                process_timeout_secs,
            )
            .map_err(|e| e.to_string())?;
        self.reload_moli_config()
    }

    /// Re-reads persisted proxy settings from `DesktopStore`, combines them with `SecretStore`
    /// credentials, and live-rebuilds `WreqTransport` + updates `BrowserFallback` (#83).
    pub fn reload_proxy_config(
        &self,
        credentials: Option<ProxyCredentials>,
    ) -> Result<ResolvedProxy, String> {
        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        let cfg = sync.proxy_config(credentials);
        let resolved = if let Some(transport) = &self.wreq_transport {
            transport
                .update_proxy_config(cfg.clone())
                .map_err(|e| e.to_string())?
        } else {
            cfg.resolve()?
        };
        if let Some(fb) = &self.browser_fallback {
            fb.update_proxy_config(cfg);
        }
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(resolved)
    }

    /// Validates, persists (without credentials), and live-applies outbound proxy settings (#83).
    pub fn apply_proxy_settings(
        &self,
        mode: ProxyMode,
        custom_url: &str,
        credentials: Option<ProxyCredentials>,
    ) -> Result<ResolvedProxy, String> {
        let normalized_url = self
            .store
            .set_proxy_settings(mode, custom_url)
            .map_err(|e| e.to_string())?;
        let cfg = radar_core::ProxyConfig {
            mode,
            custom_url: (!normalized_url.is_empty()).then_some(normalized_url),
            custom_credentials: credentials,
            no_proxy: None,
        };
        let resolved = if let Some(transport) = &self.wreq_transport {
            transport
                .update_proxy_config(cfg.clone())
                .map_err(|e| e.to_string())?
        } else {
            cfg.resolve()?
        };
        if let Some(fb) = &self.browser_fallback {
            fb.update_proxy_config(cfg);
        }
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(resolved)
    }

    pub fn monitoring_mode(&self) -> MonitoringMode {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .monitoring_mode
    }

    fn server_client(&self, url: impl Into<String>) -> Result<ServerClient, SyncClientError> {
        if let Some(client) = &self.api_client {
            Ok(ServerClient::with_client(client.clone(), url))
        } else {
            ServerClient::new(url)
        }
    }

    pub fn has_sse_subscriber(&self) -> bool {
        self.url_changed_tx.receiver_count() > 0
    }

    pub fn set_ui_wake(&self, wake: UiWake) {
        *self.ui_wake.lock().expect("ui_wake mutex") = Some(wake);
    }

    pub fn notify_ui(&self) {
        self.notify_ui_domains(UiDirty::ALL);
    }

    pub fn notify_ui_domains(&self, domains: u8) {
        self.dirty_domains.fetch_or(domains, Ordering::AcqRel);
        let cb = self.ui_wake.lock().expect("ui_wake mutex").clone();
        if let Some(cb) = cb {
            cb();
        }
    }

    pub fn take_dirty_domains(&self) -> u8 {
        self.dirty_domains.swap(0, Ordering::AcqRel)
    }

    pub fn is_quiet_hours_active(&self) -> Result<bool, String> {
        let quiet = self.store.get_quiet_hours().map_err(|e| e.to_string())?;
        let now = self.clock.now_utc();
        Ok(quiet.enabled && is_within_cairo_window(now, &quiet.start_eet, &quiet.end_eet))
    }

    /// Dispatches a test notification through the real sink, bypassing `alerts_paused`,
    /// quiet hours, and filter profiles.
    pub fn send_test_notification(&self) -> Result<(), String> {
        self.sink.notify_test()
    }

    pub fn now_utc(&self) -> DateTime<Utc> {
        self.clock.now_utc()
    }

    pub fn clock(&self) -> Arc<dyn Clock> {
        Arc::clone(&self.clock)
    }

    pub fn sink(&self) -> Arc<dyn NotificationTraySink> {
        Arc::clone(&self.sink)
    }

    pub fn cached_server_health(&self) -> Option<ServerHealthSnapshot> {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .last_health
            .clone()
    }

    pub fn connection_state(&self) -> ServerConnectionState {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .state
            .clone()
    }

    pub fn latest_status_message(&self) -> Option<(u64, String)> {
        let t = self.tracker.lock().expect("connection tracker mutex");
        t.status_message.as_ref().map(|m| (t.status_seq, m.clone()))
    }

    pub fn push_toast(&self, message: impl Into<String>) {
        self.pending_toasts
            .lock()
            .expect("pending_toasts mutex")
            .push(message.into());
        self.notify_ui_domains(UiDirty::HEALTH);
    }

    pub fn drain_pending_toasts(&self) -> Vec<String> {
        std::mem::take(&mut *self.pending_toasts.lock().expect("pending_toasts mutex"))
    }

    pub fn is_platform_enabled(&self, platform: Platform) -> bool {
        self.store.is_platform_enabled(platform).unwrap_or(true)
    }

    fn is_local_ip_enabled(&self, mode: MonitoringMode, platform: Platform) -> bool {
        self.store
            .list_local_scraper_state(mode)
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.platform == platform))
            .is_some_and(|e| e.enabled)
    }

    pub fn is_quiet_seed_armed(&self, platform: Platform) -> bool {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .contains(&platform)
    }

    fn arm_quiet_seed(&self, platform: Platform) {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .insert(platform);
    }

    fn clear_quiet_seed(&self, platform: Platform) {
        self.quiet_seed
            .lock()
            .expect("quiet_seed mutex")
            .remove(&platform);
    }

    pub fn current_generation(&self) -> u64 {
        self.tracker
            .lock()
            .expect("connection tracker mutex")
            .generation
    }

    fn capture_target(&self) -> Result<(u64, String), SyncClientError> {
        let generation = self.current_generation();
        let sync = self
            .store
            .get_sync_state()
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let url = validate_server_url(&sync.server_base_url).map_err(SyncClientError::Http)?;
        Ok((generation, url))
    }

    /// Validates and persists a new server URL, advances the monotonic URL generation,
    /// clears stale cached server health, sets state to `Connecting`, and notifies the UI.
    pub fn set_server_url(&self, raw_url: &str) -> Result<(u64, String), String> {
        let url = validate_server_url(raw_url)?;
        self.store
            .set_server_base_url(&url)
            .map_err(|e| e.to_string())?;
        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.last_health = None;
            t.state = ServerConnectionState::Connecting { url: url.clone() };
            t.set_status(format!("Connecting to {url}…"));
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);
        Ok((generation, url))
    }

    /// Switches the active monitoring mode, resets `last_listing_ids_json`,
    /// queues active local tracked watches for remote handoff when switching `Local -> Radar` (#77),
    /// bumps the monotonic generation so in-flight work from the previous mode is ignored,
    /// updates the system tray menu, and notifies the mode coordinator to tear down the previous
    /// mode before starting the next.
    pub fn set_monitoring_mode(&self, mode: MonitoringMode) -> Result<u64, String> {
        let prev_mode = self.monitoring_mode();
        self.store
            .set_monitoring_mode(mode)
            .map_err(|e| e.to_string())?;
        if prev_mode == MonitoringMode::Local && mode == MonitoringMode::Radar {
            self.store
                .queue_active_tracked_for_remote_sync()
                .map_err(|e| e.to_string())?;
        }
        self.local_session_polled
            .lock()
            .expect("local_session_polled mutex")
            .clear();
        self.sleep_state
            .lock()
            .expect("sleep_state mutex")
            .wake_coalesce = None;
        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.monitoring_mode = mode;
            t.last_health = None;
            t.state = ServerConnectionState::Disconnected;
            t.set_status(format!("Switched mode to {}", mode.display_name()));
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.local_config_notify.notify_waiters();
        self.sync_tray_menu();
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);
        Ok(generation)
    }

    /// Resets remote sync cursors and in-memory coordinator caches after a live database
    /// restore so active loops reconnect cleanly and replay silently with deduplication (#84).
    pub fn reset_after_restore(&self) -> Result<u64, String> {
        self.store.reset_sync_cursors().map_err(|e| e.to_string())?;
        self.quiet_seed.lock().expect("quiet_seed mutex").clear();
        self.local_session_polled
            .lock()
            .expect("local_session_polled mutex")
            .clear();
        self.notified_coverage_warnings
            .lock()
            .expect("notified_coverage_warnings mutex")
            .clear();
        self.sleep_state
            .lock()
            .expect("sleep_state mutex")
            .wake_coalesce = None;
        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        self.sink
            .apply_notification_preferences(sync.notification_preferences());
        let generation = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            t.generation = t.generation.wrapping_add(1);
            t.monitoring_mode = sync.monitoring_mode;
            t.last_health = None;
            t.state = ServerConnectionState::Disconnected;
            t.set_status("Database restored; syncing…".to_string());
            t.generation
        };
        let _ = self.url_changed_tx.send(generation);
        self.local_config_notify.notify_waiters();
        self.sync_tray_menu();
        self.refresh_unread_badge();
        self.notify_ui_domains(UiDirty::ALL);
        Ok(generation)
    }

    pub fn set_local_paused(&self, paused: bool) -> Result<(), String> {
        self.store
            .set_local_paused(paused)
            .map_err(|e| e.to_string())?;
        if paused {
            self.flush_wake_job_summary();
        } else {
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(m, _)| *m != MonitoringMode::Local);
        }
        self.local_config_notify.notify_waiters();
        self.sync_tray_menu();
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);
        Ok(())
    }

    pub fn set_local_window(&self, start_eet: &str, end_eet: &str) -> Result<(), String> {
        radar_core::validate_hhmm_pair(start_eet, end_eet).map_err(|e| e.to_string())?;
        self.store
            .set_local_window(start_eet, end_eet)
            .map_err(|e| e.to_string())?;
        self.local_config_notify.notify_waiters();
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(())
    }

    fn mark_connecting(&self, generation: u64, url: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation || !matches!(t.state, ServerConnectionState::Disconnected)
            {
                return;
            }
            t.state = ServerConnectionState::Connecting {
                url: url.to_string(),
            };
            t.set_status(format!("Connecting to {url}…"));
            true
        };
        if changed {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
    }

    fn set_sse_live(&self, generation: u64, url: &str, sse_live: bool) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            match &mut t.state {
                ServerConnectionState::Connected {
                    url: cur_url,
                    sse_live: cur_live,
                } if cur_url == url => {
                    if *cur_live == sse_live {
                        return;
                    }
                    *cur_live = sse_live;
                }
                _ if sse_live => {
                    t.state = ServerConnectionState::Connected {
                        url: url.to_string(),
                        sse_live: true,
                    };
                }
                _ => return,
            }
            if sse_live {
                t.set_status(format!("Connected to {url} (live SSE)"));
            } else {
                t.set_status(format!("Connected to {url} (SSE reconnecting…)"));
            }
            true
        };
        if changed {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
    }

    fn record_sse_status_error(&self, generation: u64, url: &str, message: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.set_status(format!("Connected to {url} (SSE unavailable: {message})"));
            true
        };
        if changed {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
    }

    /// Runs the full evaluation + quiet-hours gate + persistence + notification/badge pipeline
    /// for a single incoming job with an explicit [`NotificationDispatchMode`].
    pub fn ingest_job_with_mode(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
    ) -> Result<Option<DesktopJob>, String> {
        self.ingest_job_inner(
            job,
            source,
            server_seq_id,
            mode,
            mode != NotificationDispatchMode::BatchDeferred,
            None,
        )
    }

    fn ingest_job_inner(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
        notify_immediately: bool,
        detail_meta: Option<&DetailFetchMeta>,
    ) -> Result<Option<DesktopJob>, String> {
        self.ingest_job_with_ctx(
            job,
            source,
            server_seq_id,
            mode,
            notify_immediately,
            detail_meta,
            None,
        )
        .map(|opt| opt.map(|(dj, _)| dj))
    }

    #[allow(clippy::too_many_arguments)]
    fn ingest_job_with_ctx(
        &self,
        job: &ScrapedJob,
        source: JobSource,
        server_seq_id: Option<i64>,
        mode: NotificationDispatchMode,
        notify_immediately: bool,
        detail_meta: Option<&DetailFetchMeta>,
        batch_ctx: Option<&BatchIngestContext>,
    ) -> Result<Option<(DesktopJob, ScoreTier)>, String> {
        let enabled = match batch_ctx {
            Some(ctx) => ctx.platform_enabled[platform_slot(job.platform)],
            None => self
                .store
                .is_platform_enabled(job.platform)
                .map_err(|e| e.to_string())?,
        };
        if !enabled {
            // Drop disabled-platform jobs before inserting/notifying, while still advancing cursor.
            if let Some(seq_id) = server_seq_id {
                self.store
                    .advance_last_synced_seq_id(seq_id)
                    .map_err(|e| e.to_string())?;
            }
            return Ok(None);
        }

        let (
            matched_ids,
            matched_names,
            alert_eligible,
            alerts_paused,
            in_quiet,
            platform_muted,
            mute_low_quality,
            owned_scoring_ctx,
        ) = if let Some(ctx) = batch_ctx {
            let matched_ids = evaluate_compiled_profiles(job, &ctx.compiled);
            let matched_names: Vec<String> = if mode == NotificationDispatchMode::Live {
                ctx.profiles
                    .iter()
                    .filter(|p| matched_ids.contains(&p.id))
                    .map(|p| p.name.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let alert_eligible = !ctx.has_active_profiles || !matched_ids.is_empty();
            let now = self.clock.now_utc();
            let in_quiet = ctx.quiet.enabled
                && is_within_cairo_window(now, &ctx.quiet.start_eet, &ctx.quiet.end_eet);
            (
                matched_ids,
                matched_names,
                alert_eligible,
                ctx.sync.alerts_paused,
                in_quiet,
                ctx.platform_alerts_muted[platform_slot(job.platform)],
                ctx.sync.mute_low_quality_alerts,
                None,
            )
        } else {
            let (profiles, sync, quiet) = self
                .store
                .get_ingestion_context()
                .map_err(|e| e.to_string())?;
            let has_active_profiles = profiles.iter().any(|p| p.enabled);
            let matched_ids = evaluate_profiles(job, &profiles);
            let matched_names: Vec<String> = if mode == NotificationDispatchMode::Live {
                profiles
                    .iter()
                    .filter(|p| matched_ids.contains(&p.id))
                    .map(|p| p.name.clone())
                    .collect()
            } else {
                Vec::new()
            };
            let alert_eligible = !has_active_profiles || !matched_ids.is_empty();
            let now = self.clock.now_utc();
            let in_quiet =
                quiet.enabled && is_within_cairo_window(now, &quiet.start_eet, &quiet.end_eet);
            let platform_muted = if alert_eligible && mode != NotificationDispatchMode::CatchUp {
                self.store
                    .is_platform_alerts_muted(job.platform)
                    .map_err(|e| e.to_string())?
            } else {
                false
            };
            let fp = self.store.get_freelancer_profile().unwrap_or_default();
            let pol = self.store.get_apply_policy().unwrap_or_default();
            let pricing = self.store.get_prefill_settings().unwrap_or_default();
            (
                matched_ids,
                matched_names,
                alert_eligible,
                sync.alerts_paused,
                in_quiet,
                platform_muted,
                sync.mute_low_quality_alerts,
                Some((fp, pol, pricing)),
            )
        };

        // Compute deterministic static tier synchronously before insert so `mute_low_quality_alerts`
        // persists `SuppressedLowQuality` atomically and live notifications carry the instant tier
        // with zero extra network or LLM latency (#64, #92).
        let now = self.clock.now_utc();
        let (scoring_fp, scoring_pol, scoring_pricing) =
            match (batch_ctx, owned_scoring_ctx.as_ref()) {
                (Some(ctx), _) => (
                    &ctx.freelancer_profile,
                    &ctx.apply_policy,
                    ctx.prefill_settings,
                ),
                (None, Some((fp, pol, pricing))) => (fp, pol, *pricing),
                (None, None) => unreachable!(),
            };
        let (stage1, static_out) = crate::scoring::compute_static_score_for_job(
            job,
            scoring_fp,
            scoring_pol,
            scoring_pricing,
            enabled,
            false,
            now,
        );
        let static_tier = static_out.tier;
        let low_quality_muted = mute_low_quality && static_tier == ScoreTier::Low;

        let notif_state = if !alert_eligible {
            NotificationState::NotMatched
        } else if mode == NotificationDispatchMode::CatchUp {
            NotificationState::SuppressedCatchUp
        } else {
            let is_stale = is_stale_khamsat_listing(job, now);
            let base = resolve_notification_state(
                alerts_paused,
                in_quiet,
                platform_muted,
                low_quality_muted && !is_stale,
            );
            if base == NotificationState::Dispatched && is_stale {
                NotificationState::SuppressedStale
            } else {
                base
            }
        };

        let inserted = match detail_meta {
            Some(meta) => self
                .store
                .insert_incoming_job_with_detail(
                    job,
                    source,
                    server_seq_id,
                    &matched_ids,
                    notif_state,
                    meta,
                )
                .map_err(|e| e.to_string())?,
            None => self
                .store
                .insert_incoming_job(job, source, server_seq_id, &matched_ids, notif_state)
                .map_err(|e| e.to_string())?,
        };

        if let Some(mut dj) = inserted {
            if let Err(err) = crate::scoring::persist_static_decision_for_job(
                &self.store,
                &dj,
                scoring_fp,
                scoring_pol,
                stage1,
                static_out,
                now,
            ) {
                warn!(
                    job_id = dj.id,
                    key = %dj.job.composite_key(),
                    error = %err,
                    "failed to persist static score on arrival"
                );
            }
            if mode == NotificationDispatchMode::Live
                && notif_state == NotificationState::Dispatched
                && let Err(err) =
                    self.sink
                        .notify_job_with_quality(job, &matched_names, static_tier)
            {
                warn!(
                    kind = "job",
                    key = %job.composite_key(),
                    error = %err,
                    "recording failed notification state"
                );
                let _ = self
                    .store
                    .set_notification_state(dj.id, NotificationState::Failed);
                dj.notification_state = NotificationState::Failed;
            }
            if notify_immediately {
                self.refresh_unread_badge();
                self.notify_ui_domains(UiDirty::JOBS);
            }
            return Ok(Some((dj, static_tier)));
        }

        Ok(None)
    }

    /// Runs deterministic static scoring synchronously on arrival or detail enrichment at zero
    /// token cost (`#92`), preserving any existing LLM-refined decision for the same content hash.
    fn score_job_statically_on_arrival(
        &self,
        dj: &DesktopJob,
        batch_ctx: Option<&BatchIngestContext>,
    ) {
        let now = self.clock.now_utc();
        let res = if let Some(ctx) = batch_ctx {
            crate::scoring::evaluate_job_static_with_context(
                &self.store,
                dj,
                &ctx.freelancer_profile,
                &ctx.apply_policy,
                ctx.prefill_settings,
                ctx.platform_enabled[platform_slot(dj.job.platform)],
                false,
                now,
            )
        } else {
            crate::scoring::evaluate_job_static(&self.store, dj, false, now)
        };
        if let Err(err) = res {
            warn!(
                job_id = dj.id,
                key = %dj.job.composite_key(),
                error = %err,
                "failed to compute static score on arrival"
            );
        }
    }

    /// Refreshes the system tray unread Inbox count badge immediately and returns the count.
    pub fn refresh_unread_badge(&self) -> Option<u32> {
        let unread = self.store.unread_inbox_count().ok()?;
        self.sink.set_unread_badge(unread);
        Some(unread)
    }

    /// Updates the system tray unread badge from an already-computed count (#148).
    pub fn sync_unread_badge(&self, unread: u32) {
        self.sink.set_unread_badge(unread);
    }

    /// Catches up all missed server jobs starting from `last_synced_seq_id`.
    pub async fn catch_up_once(&self) -> Result<usize, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        self.catch_up_once_for_generation(generation, &url).await
    }

    /// Persists a `ServerJob` during Remote catch-up: inserts unseen rows silently
    /// (`SuppressedCatchUp` / `NotMatched`), or non-destructively merges Stage 2 details onto
    /// existing local jobs without downgrading an existing `DetailFetchStatus::Ready` row and
    /// without firing duplicate notifications (#99).
    fn ingest_catch_up_server_job(
        &self,
        sj: &ServerJob,
        batch_ctx: &BatchIngestContext,
    ) -> Result<CatchUpIngestStatus, String> {
        let enabled = batch_ctx.platform_enabled[platform_slot(sj.job.platform)];
        if !enabled {
            self.store
                .advance_last_synced_seq_id(sj.seq_id)
                .map_err(|e| e.to_string())?;
            return Ok(CatchUpIngestStatus::Skipped);
        }

        let matched_ids = evaluate_compiled_profiles(&sj.job, &batch_ctx.compiled);
        let alert_eligible = !batch_ctx.has_active_profiles || !matched_ids.is_empty();
        let notif_state = if !alert_eligible {
            NotificationState::NotMatched
        } else {
            NotificationState::SuppressedCatchUp
        };

        match self
            .store
            .upsert_catch_up_server_job(sj, JobSource::Server, &matched_ids, notif_state)
            .map_err(|e| e.to_string())?
        {
            CatchUpJobOutcome::Inserted(dj) => {
                self.score_job_statically_on_arrival(&dj, Some(batch_ctx));
                Ok(CatchUpIngestStatus::Inserted)
            }
            CatchUpJobOutcome::Merged(dj) => {
                self.score_job_statically_on_arrival(&dj, Some(batch_ctx));
                Ok(CatchUpIngestStatus::Merged)
            }
            CatchUpJobOutcome::Unchanged(_) => Ok(CatchUpIngestStatus::Skipped),
        }
    }

    /// Catches up missed server jobs for a specific URL generation, stopping early if superseded.
    pub async fn catch_up_once_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        let client = self.server_client(url)?;
        let mut cursor = self
            .store
            .get_sync_state()
            .map_err(|e| SyncClientError::Http(e.to_string()))?
            .last_synced_seq_id;
        let mut total_inserted = 0usize;

        loop {
            if self.current_generation() != generation {
                return Ok(total_inserted);
            }
            let page = client.fetch_jobs_since(cursor, 200).await?;
            if self.current_generation() != generation {
                return Ok(total_inserted);
            }
            if page.jobs.is_empty() {
                break;
            }
            // Load ingestion context & compiled filter profiles once per page instead of per job.
            let batch_ctx = BatchIngestContext::load(&self.store).map_err(SyncClientError::Http)?;
            let mut page_inserted = 0usize;
            let mut page_merged = 0usize;
            for sj in &page.jobs {
                if self.current_generation() != generation {
                    if page_inserted > 0 {
                        self.refresh_unread_badge();
                    }
                    if page_inserted > 0 || page_merged > 0 {
                        self.notify_ui_domains(UiDirty::JOBS);
                    }
                    return Ok(total_inserted);
                }
                cursor = cursor.max(sj.seq_id);
                match self.ingest_catch_up_server_job(sj, &batch_ctx) {
                    Ok(CatchUpIngestStatus::Inserted) => {
                        total_inserted += 1;
                        page_inserted += 1;
                    }
                    Ok(CatchUpIngestStatus::Merged) => {
                        page_merged += 1;
                    }
                    Ok(CatchUpIngestStatus::Skipped) | Err(_) => {}
                }
            }
            if page_inserted > 0 {
                self.refresh_unread_badge();
            }
            if page_inserted > 0 || page_merged > 0 {
                self.notify_ui_domains(UiDirty::JOBS);
            }
            if !page.has_more {
                break;
            }
        }

        Ok(total_inserted)
    }

    /// Records a catch-up failure that occurred after a successful health check.
    pub fn record_catch_up_error(&self, generation: u64, url: &str, message: &str) {
        let changed = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.set_status(format!(
                "Connected to {url}, but catch-up failed: {message}"
            ));
            true
        };
        if changed {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
    }

    /// Runs a fresh health check + platform state reconciliation first (fast-fail when
    /// unreachable) followed by job catch-up for a specific URL generation.
    pub async fn connect_for_generation(&self, generation: u64, url: String) {
        if let Err(err) = self
            .reconcile_platforms_for_generation(generation, &url)
            .await
        {
            warn!(url = %url, error = %err, "server health check/reconciliation failed");
            return;
        }
        if let Err(err) = self.catch_up_once_for_generation(generation, &url).await {
            warn!(url = %url, error = %err, "catch-up failed after connecting");
            self.record_catch_up_error(generation, &url, &err.to_string());
        }
    }

    /// Connects to `GET /events` after fetching health and running a `since_seq` catch-up,
    /// deduplicating overlap by `seq_id <= last_synced_seq_id` and `(platform, external_id)`.
    /// Restarts immediately when the server URL generation changes and reconnects on stream drop.
    pub async fn run_sse_loop(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut url_changed = self.url_changed_tx.subscribe();
        let mut retry_secs = 2_u64;

        'outer: loop {
            if *shutdown_rx.borrow() {
                break;
            }

            let generation = *url_changed.borrow_and_update();
            let target_url = match self.store.get_sync_state() {
                Ok(sync) => match validate_server_url(&sync.server_base_url) {
                    Ok(url) => url,
                    Err(err) => {
                        self.record_connection_error(generation, sync.server_base_url, err);
                        tokio::select! {
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                retry_secs = 2;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                        continue 'outer;
                    }
                },
                Err(err) => {
                    self.record_connection_error(generation, String::new(), err.to_string());
                    if !wait_retry_or_cancel(&mut retry_secs, &mut url_changed, &mut shutdown_rx)
                        .await
                    {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            self.mark_connecting(generation, &target_url);

            let health_res = tokio::select! {
                res = self.reconcile_platforms_for_generation(generation, &target_url) => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };
            if let Err(SyncClientError::Http(err)) = &health_res {
                warn!(url = %target_url, error = %err, "server unreachable; backing off");
                if !wait_retry_or_cancel(&mut retry_secs, &mut url_changed, &mut shutdown_rx).await
                {
                    break 'outer;
                }
                continue 'outer;
            }

            let catch_up_res = tokio::select! {
                res = self.catch_up_once_for_generation(generation, &target_url) => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };
            if let Err(err) = catch_up_res {
                warn!(url = %target_url, error = %err, "catch-up failed before SSE connect");
                if health_res.is_ok() {
                    self.record_catch_up_error(generation, &target_url, &err.to_string());
                }
            }

            // Flush offline tracking mutations and catch up missed tracking events (coalesced notify).
            let _ = self
                .flush_pending_tracked_sync_for_generation(generation, &target_url)
                .await;
            if let Err(err) = self
                .catch_up_tracked_events_for_generation(generation, &target_url)
                .await
            {
                warn!(url = %target_url, error = %err, "tracked event catch-up failed before SSE connect");
            }

            let events_url = format!("{target_url}/events");
            let last_event_seq = self
                .store
                .get_sync_state()
                .map(|s| s.last_event_seq_id)
                .unwrap_or(0);
            // Reuse the persistent SSE client (10s connect timeout, per-chunk read timeout,
            // TCP keepalive, and no total request timeout).
            let sse_client = match &self.sse_client {
                Some(c) => c.clone(),
                None => match build_sse_client(self.sse_read_timeout) {
                    Ok(c) => c,
                    Err(err) => {
                        self.record_connection_error(
                            generation,
                            target_url.clone(),
                            format!("SSE client error: {err}"),
                        );
                        if !wait_retry_or_cancel(
                            &mut retry_secs,
                            &mut url_changed,
                            &mut shutdown_rx,
                        )
                        .await
                        {
                            break 'outer;
                        }
                        continue 'outer;
                    }
                },
            };
            let mut sse_req = sse_client.get(&events_url);
            if last_event_seq > 0 {
                sse_req = sse_req.header("last-event-id", last_event_seq.to_string());
            }
            let resp = tokio::select! {
                res = sse_req.send() => res,
                res = url_changed.changed() => {
                    if res.is_err() {
                        break 'outer;
                    }
                    retry_secs = 2;
                    continue 'outer;
                }
                _ = shutdown_rx.changed() => {
                    if *shutdown_rx.borrow() {
                        break 'outer;
                    }
                    continue 'outer;
                }
            };

            match resp {
                Ok(r) if r.status().as_u16() == 200 => {
                    info!(url = %events_url, "connected to Radar server SSE stream");
                    retry_secs = 2;
                    self.set_sse_live(generation, &target_url, true);
                    let mut stream = r.bytes_stream().sse_events();
                    loop {
                        tokio::select! {
                            next = stream.next() => {
                                match next {
                                    Some(Ok(ev)) => {
                                        if self.current_generation() != generation {
                                            retry_secs = 2;
                                            continue 'outer;
                                        }
                                        if ev.event == "resync" {
                                            let skipped = serde_json::from_str::<SseResyncPayload>(
                                                &ev.data,
                                            )
                                            .map(|p| p.skipped)
                                            .unwrap_or(0);
                                            warn!(
                                                url = %target_url,
                                                skipped,
                                                "received SSE resync signal; catching up /jobs and /tracked/events"
                                            );
                                            let jobs_res = tokio::select! {
                                                res = self.catch_up_once_for_generation(generation, &target_url) => res,
                                                res = url_changed.changed() => {
                                                    if res.is_err() {
                                                        break 'outer;
                                                    }
                                                    retry_secs = 2;
                                                    continue 'outer;
                                                }
                                                res = shutdown_rx.changed() => {
                                                    if res.is_err() || *shutdown_rx.borrow() {
                                                        break 'outer;
                                                    }
                                                    continue 'outer;
                                                }
                                            };
                                            if let Err(err) = jobs_res {
                                                warn!(
                                                    url = %target_url,
                                                    error = %err,
                                                    "jobs catch-up failed after SSE resync; reconnecting"
                                                );
                                                self.set_sse_live(generation, &target_url, false);
                                                break;
                                            }
                                            let tracked_res = tokio::select! {
                                                res = self.catch_up_tracked_events_for_generation(generation, &target_url) => res,
                                                res = url_changed.changed() => {
                                                    if res.is_err() {
                                                        break 'outer;
                                                    }
                                                    retry_secs = 2;
                                                    continue 'outer;
                                                }
                                                res = shutdown_rx.changed() => {
                                                    if res.is_err() || *shutdown_rx.borrow() {
                                                        break 'outer;
                                                    }
                                                    continue 'outer;
                                                }
                                            };
                                            if let Err(err) = tracked_res {
                                                warn!(
                                                    url = %target_url,
                                                    error = %err,
                                                    "tracked event catch-up failed after SSE resync; reconnecting"
                                                );
                                                self.set_sse_live(generation, &target_url, false);
                                                break;
                                            }
                                            if self.current_generation() != generation {
                                                retry_secs = 2;
                                                continue 'outer;
                                            }
                                            continue;
                                        }
                                        self.handle_sse_frame(&ev.event, &ev.data);
                                    }
                                    Some(Err(err)) => {
                                        warn!(
                                            url = %target_url,
                                            error = %err,
                                            "SSE stream error; reconnecting"
                                        );
                                        self.set_sse_live(generation, &target_url, false);
                                        break;
                                    }
                                    None => {
                                        warn!(
                                            url = %target_url,
                                            "SSE stream closed by server; reconnecting"
                                        );
                                        self.set_sse_live(generation, &target_url, false);
                                        break;
                                    }
                                }
                            }
                            res = url_changed.changed() => {
                                if res.is_err() {
                                    break 'outer;
                                }
                                retry_secs = 2;
                                continue 'outer;
                            }
                            _ = shutdown_rx.changed() => {
                                if *shutdown_rx.borrow() {
                                    break 'outer;
                                }
                            }
                        }
                    }
                }
                Ok(r) => {
                    let status = r.status().as_u16();
                    warn!(url = %events_url, status, "SSE endpoint returned non-200");
                    self.set_sse_live(generation, &target_url, false);
                    if health_res.is_ok() {
                        self.record_sse_status_error(
                            generation,
                            &target_url,
                            &format!("HTTP {status}"),
                        );
                    }
                }
                Err(err) => {
                    warn!(url = %events_url, error = %err, "SSE connect failed");
                    self.set_sse_live(generation, &target_url, false);
                    if health_res.is_ok() {
                        self.record_sse_status_error(generation, &target_url, &err.to_string());
                    }
                }
            }

            if !wait_retry_or_cancel(&mut retry_secs, &mut url_changed, &mut shutdown_rx).await {
                break 'outer;
            }
        }
    }

    pub fn handle_sse_data(&self, data: &str) {
        self.handle_sse_frame("", data);
    }

    pub fn handle_sse_frame(&self, event_name: &str, data: &str) {
        if event_name == "cursor_expired" {
            let Ok(_expired) = serde_json::from_str::<CursorExpiredPayload>(data) else {
                return;
            };
            if self.monitoring_mode() == MonitoringMode::Radar
                && let Ok((generation, url)) = self.capture_target()
            {
                let engine = self.clone();
                if let Ok(handle) = tokio::runtime::Handle::try_current() {
                    handle.spawn(async move {
                        let _ = engine
                            .recover_tracked_snapshot_for_generation(generation, &url)
                            .await;
                    });
                }
            }
            return;
        }
        let Ok(event) = serde_json::from_str::<ServerEvent>(data) else {
            return;
        };
        match event {
            ServerEvent::Job { job } => {
                // If this job already exists locally (e.g. server re-emitted it after a manual
                // detail refresh), upsert non-destructively even when `seq_id <= last_seq`,
                // without duplicating notifications or touching user triage/notes (#29).
                if let Ok(Some(_)) = self
                    .store
                    .get_job_by_composite_key(job.job.platform, &job.job.external_id)
                {
                    if let Ok((upserted, _)) = self.store.upsert_server_job(
                        &job,
                        JobSource::Server,
                        &[],
                        NotificationState::NotMatched,
                    ) {
                        self.score_job_statically_on_arrival(&upserted, None);
                        self.notify_ui_domains(UiDirty::JOBS);
                    }
                    return;
                }
                let last_seq = self
                    .store
                    .get_sync_state()
                    .map(|s| s.last_synced_seq_id)
                    .unwrap_or(0);
                if job.seq_id <= last_seq {
                    return;
                }
                if let Ok(Some(dj)) = self.ingest_job_inner(
                    &job.job,
                    JobSource::Server,
                    Some(job.seq_id),
                    NotificationDispatchMode::Live,
                    true,
                    Some(&DetailFetchMeta {
                        status: job.detail_status,
                        fetched_at: job.detail_fetched_at,
                        last_attempt_at: job.detail_last_attempt_at,
                        error: job.detail_error.clone(),
                    }),
                ) && dj.notification_state != NotificationState::NotMatched
                {
                    self.notify_arrival_hook(dj);
                }
            }
            ServerEvent::Health { health, warning } => {
                let coverage_warning = health.unacknowledged_coverage_warning().cloned();
                {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if let Some(snapshot) = t.last_health.as_mut()
                        && let Some(slot) = snapshot
                            .platforms
                            .iter_mut()
                            .find(|p| p.platform == health.platform)
                    {
                        *slot = *health;
                    }
                }
                if let Some(w) = warning {
                    self.maybe_notify_health_warning(&w);
                }
                if let Some(cw) = coverage_warning {
                    self.maybe_notify_coverage_gap(&cw);
                }
                self.notify_ui_domains(UiDirty::HEALTH);
            }
            ServerEvent::Config { config } => {
                let global_paused = config.global_paused;
                let had_snapshot = {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if let Some(snapshot) = t.last_health.as_mut() {
                        snapshot.config = config;
                        true
                    } else {
                        false
                    }
                };
                if had_snapshot {
                    self.sync_tray_menu();
                } else if self.monitoring_mode() == MonitoringMode::Radar {
                    let alerts_paused = self
                        .store
                        .get_sync_state()
                        .map(|s| s.alerts_paused)
                        .unwrap_or(false);
                    self.sink
                        .sync_tray_menu(MonitoringMode::Radar, global_paused, alerts_paused);
                }
                self.notify_ui_domains(UiDirty::HEALTH);
            }
            ServerEvent::Tracked { tracked, event } => {
                let advance = self.monitoring_mode() == MonitoringMode::Radar;
                if let Ok(inserted) = self.store.apply_server_tracked_event(
                    Some(tracked.as_ref()),
                    event.as_deref(),
                    advance,
                ) {
                    if inserted && let Some(ev) = event.as_deref() {
                        let title = ev
                            .job_title
                            .as_deref()
                            .map(ToOwned::to_owned)
                            .or_else(|| {
                                self.store
                                    .get_job_by_composite_key(ev.platform, &ev.external_id)
                                    .ok()
                                    .flatten()
                                    .map(|j| j.job.title)
                            })
                            .unwrap_or_else(|| ev.external_id.clone());
                        self.maybe_notify_tracked_event(ev, &title);
                    }
                    self.notify_ui_domains(UiDirty::TRACKED);
                }
            }
        }
    }

    /// Runs one local scrape cycle for `(mode, platform)`.
    /// In `MonitoringMode::Local`, respects `local_paused` and the local Cairo time window and
    /// tags inserted jobs as `JobSource::Local`. In `Radar` mode, scrapes 24/7
    /// when Local IP is toggled on and tags inserted jobs as `JobSource::LocalFallback`.
    pub async fn poll_local_scraper_once(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<usize, String> {
        if self.is_suspended() {
            return Ok(0);
        }
        if !self.is_platform_enabled(platform) {
            return Ok(0);
        }
        let entries = self
            .store
            .list_local_scraper_state(mode)
            .map_err(|e| e.to_string())?;
        let Some(entry) = entries.into_iter().find(|e| e.platform == platform) else {
            return Ok(0);
        };
        if !entry.enabled {
            return Ok(0);
        }

        let (paused, window_start, window_end, job_source) = if mode == MonitoringMode::Local {
            let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
            (
                sync.local_paused,
                sync.local_window_start_eet,
                sync.local_window_end_eet,
                JobSource::Local,
            )
        } else {
            (
                false,
                "00:00".to_string(),
                "00:00".to_string(),
                JobSource::LocalFallback,
            )
        };

        let quiet_seed = self.is_quiet_seed_armed(platform);
        let dispatch_mode = if quiet_seed {
            NotificationDispatchMode::CatchUp
        } else {
            NotificationDispatchMode::BatchDeferred
        };
        let already_polled_this_session = self
            .local_session_polled
            .lock()
            .expect("local_session_polled mutex")
            .contains(&(mode, platform));
        // Disable outage gap check on the first poll of a desktop session in Local/fallback mode
        // so normal app restarts stay quiet, and exclude recorded system sleep spans (#77).
        let check_outage_gap = already_polled_this_session;
        let sleep_span_secs =
            self.recorded_sleep_overlap_secs(entry.health.last_success_at, self.clock.now_utc());
        let tuning = self.store.get_tuning().unwrap_or_default().server;
        let listing_source_mode = self
            .store
            .get_platform_listing_source(platform)
            .unwrap_or(ListingSourceMode::HtmlOnly);
        let coverage_cfg =
            CoverageCheckConfig::from_tuning(&tuning, check_outage_gap, sleep_span_secs);
        let prev_status = entry.health.status;
        let prev_error = entry.health.last_error.clone();
        let prev_warning_present = entry.health.coverage_warning.is_some();
        let adapter =
            LocalScraperStoreAdapter::new(self, mode, job_source, dispatch_mode, quiet_seed);
        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock))
                .with_catchup_config(self.catchup_cfg);
        let mut sleep_rx = self.sleep_signal_tx.subscribe();
        let result = tokio::select! {
            biased;
            _ = sleep_rx.wait_for(|s| s.suspended) => {
                let (inserted, _, _) = adapter.into_results();
                if inserted > 0 {
                    self.refresh_unread_badge();
                    self.notify_ui_domains(UiDirty::JOBS);
                }
                info!(
                    mode = %mode,
                    platform = %platform,
                    "cancelled in-flight local scrape on system suspend"
                );
                return Ok(inserted);
            }
            res = scraper.poll_platform_with_source(
                platform,
                entry.health,
                &adapter,
                true,
                paused,
                &window_start,
                &window_end,
                coverage_cfg,
                listing_source_mode,
            ) => res,
        };

        let (inserted, dispatch_candidates, arrival_candidates) = adapter.into_results();

        if result.skipped_reason.is_none() {
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .insert((mode, platform));
        }

        let poll_succeeded = result.skipped_reason.is_none()
            && result.health.last_error.is_none()
            && result.health.status == radar_core::HealthStatus::Healthy;

        if quiet_seed && poll_succeeded {
            self.clear_quiet_seed(platform);
        }

        // Re-check enabled flag after async poll in case the platform was disabled mid-flight.
        let still_enabled = self.is_platform_enabled(platform);
        let handled_by_wake =
            self.record_wake_poll_result(platform, still_enabled, &dispatch_candidates);
        if !still_enabled && inserted == 0 {
            return Ok(0);
        }

        if inserted > 0 {
            self.refresh_unread_badge();
        }

        if still_enabled && !handled_by_wake {
            let batch_threshold = self.notification_preferences().batch_summary_threshold as usize;
            let count = dispatch_candidates.len();
            if count == 0 {
                // No alert-eligible jobs.
            } else if count < batch_threshold {
                for (job_id, job, matched_names, tier) in &dispatch_candidates {
                    if let Err(err) = self.sink.notify_job_with_quality(job, matched_names, *tier) {
                        warn!(
                            kind = "job",
                            key = %job.composite_key(),
                            error = %err,
                            "recording failed notification state"
                        );
                        let _ = self
                            .store
                            .set_notification_state(*job_id, NotificationState::Failed);
                    }
                }
            } else if let Err(err) = self.sink.notify_job_summary(platform, count) {
                warn!(
                    kind = "job_summary",
                    platform = %platform,
                    count,
                    error = %err,
                    "recording failed summary notification state"
                );
                let ids: Vec<i64> = dispatch_candidates
                    .iter()
                    .map(|(id, _, _, _)| *id)
                    .collect();
                let _ = self
                    .store
                    .set_notification_state_batch(&ids, NotificationState::Failed);
            }
            for dj in arrival_candidates {
                self.notify_arrival_hook(dj);
            }
        }

        if let Some(warning) = &result.warning {
            self.maybe_notify_health_warning(warning);
        }
        if let Some(cw) = result.health.unacknowledged_coverage_warning() {
            self.maybe_notify_coverage_gap(cw);
        }
        let health_changed = result.skipped_reason.is_none()
            || result.warning.is_some()
            || result.health.status != prev_status
            || result.health.last_error != prev_error
            || result.health.coverage_warning.is_some() != prev_warning_present;
        if inserted > 0 {
            self.notify_ui_domains(UiDirty::JOBS | UiDirty::HEALTH);
        } else if health_changed {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
        Ok(inserted)
    }

    /// Persists acknowledgement of an active coverage warning on either local scraper state
    /// or `radar-server` (via `POST /health/{platform}/acknowledge-gap`).
    pub async fn acknowledge_coverage_gap(&self, platform: Platform) -> Result<(), String> {
        let mode = self.monitoring_mode();
        let local_on = self.is_local_ip_enabled(mode, platform);
        if mode == MonitoringMode::Local || local_on {
            self.store
                .acknowledge_local_coverage_gap(mode, platform)
                .map_err(|e| e.to_string())?;
            self.notify_ui_domains(UiDirty::HEALTH);
            return Ok(());
        }
        if mode == MonitoringMode::Radar {
            let (generation, url) = self.capture_target().map_err(|e| e.to_string())?;
            let client = self.server_client(url).map_err(|e| e.to_string())?;
            let updated = client
                .acknowledge_coverage_gap(platform)
                .await
                .map_err(|e| e.to_string())?;
            {
                let mut t = self.tracker.lock().expect("connection tracker mutex");
                if t.generation == generation
                    && let Some(snap) = t.last_health.as_mut()
                    && let Some(slot) = snap.platforms.iter_mut().find(|h| h.platform == platform)
                {
                    *slot = updated;
                }
            }
            self.notify_ui_domains(UiDirty::HEALTH);
        }
        Ok(())
    }

    /// Backwards-compatible wrapper running one local IP fallback cycle in `MonitoringMode::Radar`.
    pub async fn poll_local_fallback_once(&self, platform: Platform) -> Result<usize, String> {
        self.poll_local_scraper_once(MonitoringMode::Radar, platform)
            .await
    }

    /// Runs the single active monitoring mode coordinator.
    /// Switching modes cancels all running tasks, closes SSE sockets, stops poll timers,
    /// and awaits teardown (dropping any active `moli` child with `kill_on_drop(true)`) before
    /// starting the next mode.
    pub async fn run_mode_coordinator(&self, mut shutdown_rx: watch::Receiver<bool>) {
        let mut gen_rx = self.url_changed_tx.subscribe();
        loop {
            if *shutdown_rx.borrow() {
                break;
            }
            let _ = gen_rx.borrow_and_update();
            let active_mode = self.monitoring_mode();
            let (mode_stop_tx, mode_stop_rx) = watch::channel(false);
            let mut tasks = JoinSet::new();

            match active_mode {
                MonitoringMode::Radar => {
                    let eng = self.clone();
                    let rx = mode_stop_rx.clone();
                    tasks.spawn(async move {
                        eng.run_sse_loop(rx).await;
                    });
                }
                MonitoringMode::Local => {}
            }

            const LOCAL_STAGGER_STEP: Duration = Duration::from_secs(3);
            for (idx, platform) in Platform::ALL.into_iter().enumerate() {
                let engine = self.clone();
                let mut stop = mode_stop_rx.clone();
                let mut sleep_rx = engine.sleep_signal_tx.subscribe();
                let mut last_wake_seq = sleep_rx.borrow().wake_seq;
                let initial_delay = if active_mode == MonitoringMode::Local {
                    LOCAL_STAGGER_STEP.saturating_mul(idx as u32)
                } else {
                    Duration::ZERO
                };
                tasks.spawn(async move {
                    if !initial_delay.is_zero() {
                        tokio::select! {
                            _ = tokio::time::sleep(initial_delay) => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    return;
                                }
                            }
                            _ = sleep_rx.changed() => {}
                        }
                    }
                    loop {
                        if *stop.borrow() {
                            break;
                        }
                        if sleep_rx.borrow().suspended {
                            tokio::select! {
                                res = sleep_rx.wait_for(|s| !s.suspended) => {
                                    if res.is_err() {
                                        break;
                                    }
                                }
                                _ = stop.changed() => {
                                    if *stop.borrow() {
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        let cur_wake_seq = sleep_rx.borrow().wake_seq;
                        if cur_wake_seq != last_wake_seq {
                            last_wake_seq = cur_wake_seq;
                            let wake_delay = engine
                                .wake_stagger_base
                                .saturating_add(engine.wake_stagger_step.saturating_mul(idx as u32));
                            if !wake_delay.is_zero() {
                                tokio::select! {
                                    _ = tokio::time::sleep(wake_delay) => {}
                                    _ = sleep_rx.wait_for(|s| s.suspended || s.wake_seq != cur_wake_seq) => {
                                        continue;
                                    }
                                    _ = stop.changed() => {
                                        if *stop.borrow() {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        // Sleep reactively with zero timer wakeups / SQLite polls when local scraping
                        // is disabled for this platform (e.g. default Radar server mode).
                        let should_run = engine.is_platform_enabled(platform)
                            && engine.is_local_ip_enabled(active_mode, platform);
                        if !should_run {
                            let notified = engine.local_config_notify.notified();
                            tokio::pin!(notified);
                            notified.as_mut().enable();
                            if engine.is_platform_enabled(platform)
                                && engine.is_local_ip_enabled(active_mode, platform)
                            {
                                continue;
                            }
                            tokio::select! {
                                _ = notified => continue,
                                _ = sleep_rx.changed() => continue,
                                _ = stop.changed() => {
                                    if *stop.borrow() {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }
                        let notified = engine.local_config_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        if let Err(err) =
                            engine.poll_local_scraper_once(active_mode, platform).await
                        {
                            warn!(
                                mode = %active_mode,
                                platform = %platform,
                                error = %err,
                                "local scraper poll failed"
                            );
                        }
                        if sleep_rx.borrow().suspended {
                            continue;
                        }
                        let tuning = engine.store.get_tuning().unwrap_or_default().server;
                        let wait = {
                            let mut rng = rand::rng();
                            next_jittered_poll_interval_with_bounds(
                                &mut rng,
                                tuning.discovery_poll_min_secs,
                                tuning.discovery_poll_max_secs,
                            )
                        };
                        tokio::select! {
                            _ = tokio::time::sleep(wait) => {}
                            _ = notified => {}
                            _ = sleep_rx.changed() => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }

            // Bounded wake-coalescing safety flush task so slow/stalled platforms never block
            // wake summary notifications indefinitely (#77).
            {
                let engine = self.clone();
                let mut stop = mode_stop_rx.clone();
                let mut sleep_rx = engine.sleep_signal_tx.subscribe();
                let mut last_wake_seq = sleep_rx.borrow().wake_seq;
                tasks.spawn(async move {
                    loop {
                        if *stop.borrow() {
                            break;
                        }
                        tokio::select! {
                            res = sleep_rx.changed() => {
                                if res.is_err() {
                                    break;
                                }
                            }
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                                continue;
                            }
                        }
                        let sig = *sleep_rx.borrow();
                        if sig.suspended || sig.wake_seq == last_wake_seq {
                            continue;
                        }
                        last_wake_seq = sig.wake_seq;
                        let deadline = engine
                            .wake_stagger_base
                            .saturating_add(
                                engine
                                    .wake_stagger_step
                                    .saturating_mul(Platform::ALL.len() as u32),
                            )
                            .saturating_add(engine.wake_coalesce_timeout);
                        tokio::select! {
                            _ = tokio::time::sleep(deadline) => {
                                engine.flush_wake_job_summary_for_seq(Some(sig.wake_seq));
                            }
                            _ = sleep_rx.changed() => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }

            // Lightweight local tracking loop (sleeps reactively until at least one platform is desktop-owned).
            {
                let engine = self.clone();
                let mut stop = mode_stop_rx.clone();
                let mut sleep_rx = engine.sleep_signal_tx.subscribe();
                let mut last_wake_seq = sleep_rx.borrow().wake_seq;
                tasks.spawn(async move {
                    let mut tracking_state = LocalTrackingLoopState::new();
                    loop {
                        if *stop.borrow() {
                            break;
                        }
                        if sleep_rx.borrow().suspended {
                            tokio::select! {
                                res = sleep_rx.wait_for(|s| !s.suspended) => {
                                    if res.is_err() {
                                        break;
                                    }
                                }
                                _ = stop.changed() => {
                                    if *stop.borrow() {
                                        break;
                                    }
                                }
                            }
                            continue;
                        }
                        let cur_wake_seq = sleep_rx.borrow().wake_seq;
                        if cur_wake_seq != last_wake_seq {
                            last_wake_seq = cur_wake_seq;
                            let wake_delay = engine.wake_stagger_base.saturating_add(
                                engine
                                    .wake_stagger_step
                                    .saturating_mul(Platform::ALL.len() as u32),
                            );
                            if !wake_delay.is_zero() {
                                tokio::select! {
                                    _ = tokio::time::sleep(wake_delay) => {}
                                    _ = sleep_rx.wait_for(|s| s.suspended || s.wake_seq != cur_wake_seq) => {
                                        continue;
                                    }
                                    _ = stop.changed() => {
                                        if *stop.borrow() {
                                            break;
                                        }
                                    }
                                }
                            }
                        }
                        let notified = engine.local_config_notify.notified();
                        tokio::pin!(notified);
                        notified.as_mut().enable();
                        let any_owned = Platform::ALL
                            .into_iter()
                            .any(|p| engine.should_poll_tracked_locally(active_mode, p));
                        let tick_res = tokio::select! {
                            biased;
                            _ = sleep_rx.wait_for(|s| s.suspended) => continue,
                            res = engine.run_local_tracking_tick(active_mode, &mut tracking_state) => res,
                        };
                        if let Err(err) = tick_res {
                            warn!(
                                mode = %active_mode,
                                error = %err,
                                "local tracking loop tick failed"
                            );
                        }
                        let _ = engine.maybe_run_scheduled_history_prune();
                        let _ = engine.maybe_run_scheduled_backup_async().await;
                        if !any_owned {
                            if Platform::ALL
                                .into_iter()
                                .any(|p| engine.should_poll_tracked_locally(active_mode, p))
                            {
                                continue;
                            }
                            tokio::select! {
                                _ = tokio::time::sleep(Duration::from_secs(3600)) => continue,
                                _ = notified => continue,
                                _ = sleep_rx.changed() => continue,
                                _ = stop.changed() => {
                                    if *stop.borrow() {
                                        break;
                                    }
                                    continue;
                                }
                            }
                        }
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs(30)) => {}
                            _ = notified => {}
                            _ = sleep_rx.changed() => {}
                            _ = stop.changed() => {
                                if *stop.borrow() {
                                    break;
                                }
                            }
                        }
                    }
                });
            }

            // Wait until either the app shuts down OR the active mode changes.
            let should_exit = loop {
                tokio::select! {
                    _ = shutdown_rx.changed() => {
                        if *shutdown_rx.borrow() {
                            break true;
                        }
                    }
                    res = gen_rx.changed() => {
                        if res.is_err() {
                            break true;
                        }
                        if self.monitoring_mode() != active_mode {
                            break false;
                        }
                    }
                }
            };

            let _ = mode_stop_tx.send(true);
            tasks.abort_all();
            while tasks.join_next().await.is_some() {}

            if should_exit {
                break;
            }
        }
    }

    async fn sync_platform_desired_state(
        &self,
        platform: Platform,
        desired_server_enabled: bool,
    ) -> PlatformSyncOutcome {
        let (generation, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        match client
            .set_platform_enabled(platform, desired_server_enabled)
            .await
        {
            Ok(cfg) => {
                self.apply_config_if_current(generation, cfg.clone());
                PlatformSyncOutcome::Synced(cfg)
            }
            Err(err) => {
                let msg = err.to_string();
                warn!(
                    platform = %platform,
                    desired_server_enabled,
                    error = %msg,
                    "failed to sync platform state to server; keeping local state"
                );
                self.push_toast(format!(
                    "{} saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                PlatformSyncOutcome::SavedLocallyOffline(msg)
            }
        }
    }

    async fn sync_platform_listing_source_remote(
        &self,
        platform: Platform,
        mode: ListingSourceMode,
    ) -> PlatformSyncOutcome {
        let (generation, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} source saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                let msg = err.to_string();
                self.push_toast(format!(
                    "{} source saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                return PlatformSyncOutcome::SavedLocallyOffline(msg);
            }
        };
        match client.set_platform_listing_source(platform, mode).await {
            Ok(cfg) => {
                self.apply_config_if_current(generation, cfg.clone());
                PlatformSyncOutcome::Synced(cfg)
            }
            Err(err) => {
                let msg = err.to_string();
                warn!(
                    platform = %platform,
                    mode = %mode,
                    error = %msg,
                    "failed to sync listing source mode to server; keeping local state"
                );
                self.push_toast(format!(
                    "{} source saved locally — server will update on reconnect",
                    platform.display_name()
                ));
                PlatformSyncOutcome::SavedLocallyOffline(msg)
            }
        }
    }

    /// Persists the desktop-owned Stage 1 listing source mode for `platform` and syncs it to
    /// `radar-server` in Remote (`Radar`) mode (#82).
    pub async fn set_platform_listing_source(
        &self,
        platform: Platform,
        mode: ListingSourceMode,
    ) -> Result<PlatformSyncOutcome, String> {
        let normalized = mode.normalized_for(platform);
        self.store
            .set_platform_listing_source(platform, normalized)
            .map_err(|e| e.to_string())?;
        self.local_config_notify.notify_waiters();
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);

        if self.monitoring_mode() == MonitoringMode::Radar && platform.supports_rss() {
            Ok(self
                .sync_platform_listing_source_remote(platform, normalized)
                .await)
        } else {
            Ok(PlatformSyncOutcome::SavedLocallyOffline(
                "non-radar mode".to_string(),
            ))
        }
    }

    /// Toggles the global desktop-owned `enabled` flag for `platform`.
    /// Persists locally first, syncs `platform_enabled && !local_ip_enabled` to the remote server
    /// ONLY in `MonitoringMode::Radar`, keeps local state on failure, and quiet-seeds an immediate
    /// local poll when re-enabling a platform whose local scraper toggle is saved on.
    pub async fn set_platform_enabled(
        &self,
        platform: Platform,
        enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let mode = self.monitoring_mode();
        let was_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_platform_enabled(platform, enabled)
            .map_err(|e| e.to_string())?;
        let local_ip_enabled = self.is_local_ip_enabled(mode, platform);

        let reenabled_with_local_poll = !was_enabled && enabled && local_ip_enabled;
        if !enabled {
            self.clear_quiet_seed(platform);
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(_, p)| *p != platform);
            self.drop_platform_from_wake_coalescer(platform);
        } else if reenabled_with_local_poll {
            self.arm_quiet_seed(platform);
            self.local_session_polled
                .lock()
                .expect("local_session_polled mutex")
                .retain(|(_, p)| *p != platform);
        }
        self.local_config_notify.notify_waiters();
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);

        let outcome = if mode == MonitoringMode::Radar {
            let desired = desired_server_platform_enabled(enabled, local_ip_enabled);
            self.sync_platform_desired_state(platform, desired).await
        } else {
            PlatformSyncOutcome::SavedLocallyOffline("non-radar mode".to_string())
        };

        if reenabled_with_local_poll {
            let _ = self.poll_local_scraper_once(mode, platform).await;
        }
        Ok(outcome)
    }

    /// Persists the desktop-owned per-platform `alerts_muted` flag without touching scraping,
    /// server state, or previously suppressed job rows (unmuting never replays muted popups).
    pub fn set_platform_alerts_muted(&self, platform: Platform, muted: bool) -> Result<(), String> {
        self.store
            .set_platform_alerts_muted(platform, muted)
            .map_err(|e| e.to_string())?;
        self.notify_ui_domains(UiDirty::CONFIG);
        Ok(())
    }

    /// Switches a platform's saved local scraper toggle for `mode`.
    /// Only syncs `platform_enabled && !local_ip_enabled` to the Tailscale server in `Radar` mode
    /// and never mutates another mode's toggles.
    pub async fn set_platform_local_scraper(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        let platform_enabled = self
            .store
            .is_platform_enabled(platform)
            .map_err(|e| e.to_string())?;
        self.store
            .set_local_scraper_enabled(mode, platform, local_enabled)
            .map_err(|e| e.to_string())?;
        if !local_enabled {
            self.drop_platform_from_wake_coalescer(platform);
        }
        self.local_config_notify.notify_waiters();
        self.notify_ui_domains(UiDirty::CONFIG | UiDirty::HEALTH);

        if mode == MonitoringMode::Radar {
            // Single-owner handoff (#18): when returning a platform from local fallback to the
            // server, push latest desktop tracked snapshot baselines under a bumped ownership_epoch
            // BEFORE re-enabling server polling so the server emits no duplicate change event.
            if !local_enabled {
                let _ = self.handoff_tracked_platform_to_server(platform).await;
            }
            let desired = desired_server_platform_enabled(platform_enabled, local_enabled);
            Ok(self.sync_platform_desired_state(platform, desired).await)
        } else {
            Ok(PlatformSyncOutcome::SavedLocallyOffline(
                "non-radar mode".to_string(),
            ))
        }
    }

    /// Switches a platform's saved Local IP preference in `MonitoringMode::Radar`.
    pub async fn set_platform_local_fallback(
        &self,
        platform: Platform,
        local_enabled: bool,
    ) -> Result<PlatformSyncOutcome, String> {
        self.set_platform_local_scraper(MonitoringMode::Radar, platform, local_enabled)
            .await
    }

    /// Fetches a fresh `ServerHealthSnapshot` and reconciles only mismatched platforms against
    /// `platform_enabled && !local_ip_enabled`, isolating errors per platform.
    pub async fn reconcile_platforms_with_server(&self) -> Result<usize, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        self.reconcile_platforms_for_generation(generation, &url)
            .await
    }

    /// Fetches a fresh `ServerHealthSnapshot` for `generation` and reconciles only mismatched
    /// platforms against `platform_enabled && !local_ip_enabled`.
    pub async fn reconcile_platforms_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        let snapshot = self
            .fetch_server_health_for_generation(generation, url)
            .await?;
        let prefs = self
            .store
            .list_platform_preferences()
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let fallbacks = self
            .store
            .list_local_scraper_state(MonitoringMode::Radar)
            .map_err(|e| SyncClientError::Http(e.to_string()))?;
        let client = self.server_client(url)?;

        let mut reconciled = 0usize;
        for platform in Platform::ALL {
            if self.current_generation() != generation {
                return Ok(reconciled);
            }
            let platform_enabled = prefs
                .iter()
                .find(|p| p.platform == platform)
                .is_none_or(|p| p.enabled);
            let local_ip_enabled = fallbacks
                .iter()
                .find(|e| e.platform == platform)
                .is_some_and(|e| e.enabled);
            let desired = desired_server_platform_enabled(platform_enabled, local_ip_enabled);
            let actual = snapshot.config.is_platform_enabled(platform);
            if actual == desired {
                continue;
            }
            match client.set_platform_enabled(platform, desired).await {
                Ok(cfg) => {
                    self.apply_config_if_current(generation, cfg);
                    reconciled += 1;
                }
                Err(err) => {
                    warn!(
                        platform = %platform,
                        desired,
                        error = %err,
                        "failed to reconcile platform state on server; continuing"
                    );
                }
            }
        }
        for platform in Platform::ALL {
            if !platform.supports_rss() {
                continue;
            }
            if self.current_generation() != generation {
                return Ok(reconciled);
            }
            let desired_source = prefs
                .iter()
                .find(|p| p.platform == platform)
                .map(|p| p.listing_source_mode.normalized_for(platform))
                .unwrap_or(ListingSourceMode::HtmlOnly);
            let actual_source = snapshot.config.listing_source_for(platform);
            if actual_source == desired_source {
                continue;
            }
            match client
                .set_platform_listing_source(platform, desired_source)
                .await
            {
                Ok(cfg) => {
                    self.apply_config_if_current(generation, cfg);
                    reconciled += 1;
                }
                Err(err) => {
                    warn!(
                        platform = %platform,
                        desired_source = %desired_source,
                        error = %err,
                        "failed to reconcile listing source mode on server; continuing"
                    );
                }
            }
        }
        Ok(reconciled)
    }

    fn apply_config_if_current(&self, generation: u64, cfg: ServerConfig) -> bool {
        let updated = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return false;
            }
            if let Some(snapshot) = t.last_health.as_mut() {
                snapshot.config = cfg;
                true
            } else {
                false
            }
        };
        if updated {
            self.sync_tray_menu();
            self.notify_ui_domains(UiDirty::HEALTH);
        }
        updated
    }

    pub async fn fetch_server_health(&self) -> Result<ServerHealthSnapshot, SyncClientError> {
        let (generation, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                let generation = self.current_generation();
                self.record_connection_error(generation, String::new(), err.to_string());
                return Err(err);
            }
        };
        self.fetch_server_health_for_generation(generation, &url)
            .await
    }

    /// Fetches `/health` for a specific URL generation. Updates cached health, connection state,
    /// and status message only if the URL generation still matches; clears stale health on error.
    pub async fn fetch_server_health_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<ServerHealthSnapshot, SyncClientError> {
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                self.record_connection_error(generation, url.to_string(), err.to_string());
                return Err(err);
            }
        };
        match client.fetch_health().await {
            Ok(snapshot) => {
                let updated = {
                    let mut t = self.tracker.lock().expect("connection tracker mutex");
                    if t.generation != generation {
                        return Ok(snapshot);
                    }
                    let sse_live = matches!(
                        &t.state,
                        ServerConnectionState::Connected {
                            url: cur_url,
                            sse_live: true,
                        } if cur_url == url
                    );
                    t.last_health = Some(snapshot.clone());
                    t.state = ServerConnectionState::Connected {
                        url: url.to_string(),
                        sse_live,
                    };
                    if sse_live {
                        t.set_status(format!("Connected to {url} (live SSE)"));
                    } else {
                        t.set_status(format!("Connected to {url}"));
                    }
                    true
                };
                if updated {
                    for p in &snapshot.platforms {
                        if let Some(cw) = p.unacknowledged_coverage_warning() {
                            self.maybe_notify_coverage_gap(cw);
                        }
                    }
                    self.sync_tray_menu();
                    self.notify_ui_domains(UiDirty::HEALTH);
                }
                Ok(snapshot)
            }
            Err(err) => {
                self.record_connection_error(generation, url.to_string(), err.to_string());
                Err(err)
            }
        }
    }

    fn record_connection_error(&self, generation: u64, url: String, message: String) {
        let updated = {
            let mut t = self.tracker.lock().expect("connection tracker mutex");
            if t.generation != generation {
                return;
            }
            t.last_health = None;
            let status = if url.is_empty() {
                format!("Server connection error: {message}")
            } else {
                format!("Failed to connect to {url}: {message}")
            };
            t.state = ServerConnectionState::Error { url, message };
            t.set_status(status);
            true
        };
        if updated {
            self.notify_ui_domains(UiDirty::HEALTH);
        }
    }

    pub fn notify_local_config(&self) {
        self.local_config_notify.notify_waiters();
    }

    pub async fn update_server_schedule(
        &self,
        start_eet: &str,
        end_eet: &str,
    ) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.update_schedule(start_eet, end_eet).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub async fn update_server_retention_days(
        &self,
        days: u32,
    ) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.update_retention_days(days).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub async fn update_server_tuning(
        &self,
        tuning: &ServerTuning,
    ) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.update_tuning(tuning).await?;
        self.apply_config_if_current(generation, cfg.clone());
        Ok(cfg)
    }

    pub async fn set_server_paused(&self, paused: bool) -> Result<ServerConfig, SyncClientError> {
        let (generation, url) = self.capture_target()?;
        let client = self.server_client(url)?;
        let cfg = client.set_paused(paused).await?;
        let updated = self.apply_config_if_current(generation, cfg.clone());
        if !updated
            && self.current_generation() == generation
            && self.monitoring_mode() == MonitoringMode::Radar
        {
            let alerts_paused = self
                .store
                .get_sync_state()
                .map(|s| s.alerts_paused)
                .unwrap_or(false);
            self.sink
                .sync_tray_menu(MonitoringMode::Radar, cfg.global_paused, alerts_paused);
        }
        Ok(cfg)
    }

    /// Runs a one-shot manual Stage 2 detail refresh following the source-mode matrix (#29):
    /// - `Radar` (no Local IP): `POST /jobs/{platform}/{external_id}/refresh-detail` + upsert
    /// - `Radar` (Local IP on) / `Local`: local `ScraperEngine` with cooldown/backoff/deferral
    pub async fn refresh_job_detail(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        let mode = self.monitoring_mode();
        let local_ip_enabled = self.is_local_ip_enabled(mode, platform);
        match resolve_detail_refresh_route(mode, local_ip_enabled) {
            DetailRefreshRoute::Server => {
                self.refresh_job_detail_via_server(platform, external_id)
                    .await
            }
            DetailRefreshRoute::Local => {
                self.refresh_job_detail_locally(mode, platform, external_id)
                    .await
            }
        }
    }

    async fn refresh_job_detail_via_server(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        let (_, url) = match self.capture_target() {
            Ok(pair) => pair,
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };
        let client = match self.server_client(url) {
            Ok(c) => c,
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };

        match client.refresh_job_detail(platform, external_id).await {
            Ok(sj) => {
                let upserted = match self.store.upsert_server_job(
                    &sj,
                    JobSource::Server,
                    &[],
                    NotificationState::NotMatched,
                ) {
                    Ok((job, _)) => job,
                    Err(err) => {
                        return DesktopRefreshOutcome::Failed {
                            status: None,
                            error: err.to_string(),
                            job: None,
                        };
                    }
                };
                self.score_job_statically_on_arrival(&upserted, None);
                self.notify_ui();
                if upserted.detail_status == DetailFetchStatus::Deferred {
                    DesktopRefreshOutcome::Deferred(upserted)
                } else {
                    DesktopRefreshOutcome::Refreshed(upserted)
                }
            }
            Err(SyncClientError::ServerStatus {
                status: 429,
                body,
                retry_after_secs,
            }) => {
                let parsed: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
                let reason = match parsed.get("reason").and_then(|v| v.as_str()) {
                    Some("platform_backoff") => RefreshCooldownReason::PlatformBackoff,
                    _ => RefreshCooldownReason::JobCooldown,
                };
                let wait = parsed
                    .get("retry_after_secs")
                    .and_then(|v| v.as_u64())
                    .or(retry_after_secs)
                    .unwrap_or(60)
                    .max(1);
                DesktopRefreshOutcome::Throttled(RefreshCooldown {
                    reason,
                    retry_after_secs: wait,
                })
            }
            Err(SyncClientError::ServerStatus { status, body, .. }) => {
                let error = serde_json::from_str::<serde_json::Value>(&body)
                    .ok()
                    .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_owned))
                    .unwrap_or(body);
                let job = self
                    .store
                    .get_job_by_composite_key(platform, external_id)
                    .ok()
                    .flatten();
                DesktopRefreshOutcome::Failed {
                    status: Some(status),
                    error,
                    job,
                }
            }
            Err(err) => {
                let job = self
                    .store
                    .get_job_by_composite_key(platform, external_id)
                    .ok()
                    .flatten();
                DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job,
                }
            }
        }
    }

    async fn refresh_job_detail_locally(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        external_id: &str,
    ) -> DesktopRefreshOutcome {
        let existing = match self.store.get_job_by_composite_key(platform, external_id) {
            Ok(Some(job)) => job,
            Ok(None) => {
                return DesktopRefreshOutcome::Failed {
                    status: Some(404),
                    error: format!("job {platform}:{external_id} not found"),
                    job: None,
                };
            }
            Err(err) => {
                return DesktopRefreshOutcome::Failed {
                    status: None,
                    error: err.to_string(),
                    job: None,
                };
            }
        };

        if !self.is_platform_enabled(platform) {
            return DesktopRefreshOutcome::Failed {
                status: Some(409),
                error: format!("{} is disabled in Sources", platform.display_name()),
                job: Some(existing),
            };
        }

        let mut health = self
            .store
            .list_local_scraper_state(mode)
            .ok()
            .and_then(|entries| entries.into_iter().find(|e| e.platform == platform))
            .map(|e| e.health)
            .unwrap_or_else(|| PlatformHealth::new(platform));
        let now = self.clock.now_utc();
        if let Err(cd) =
            check_detail_refresh_cooldown(&health, existing.detail_last_attempt_at, now)
        {
            return DesktopRefreshOutcome::Throttled(cd);
        }

        let outside_window = if mode == MonitoringMode::Local {
            let sync = match self.store.get_sync_state() {
                Ok(s) => s,
                Err(err) => {
                    return DesktopRefreshOutcome::Failed {
                        status: None,
                        error: err.to_string(),
                        job: Some(existing),
                    };
                }
            };
            !is_within_cairo_window(
                now,
                &sync.local_window_start_eet,
                &sync.local_window_end_eet,
            )
        } else {
            false
        };
        let moli_busy = self
            .browser_fallback
            .as_ref()
            .is_some_and(BrowserFallback::is_busy)
            || self.moli_gate.is_busy();
        if let Some(reason) = check_detail_refresh_deferral(outside_window, moli_busy) {
            let meta = DetailFetchMeta::deferred_at(now, reason);
            if let Ok(Some(updated)) =
                self.store
                    .update_job_detail(platform, external_id, None, &meta)
            {
                self.notify_ui();
                return DesktopRefreshOutcome::Deferred(updated);
            }
            return DesktopRefreshOutcome::Deferred(existing);
        }

        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let outcome = scraper
            .fetch_job_detail_with_priority(platform, &existing.job.url, MoliPriority::CheckNow)
            .await;

        match outcome {
            DetailRefreshOutcome::Success { detail, fetched_at } => {
                let meta = DetailFetchMeta::ready_at(fetched_at);
                match self.store.update_job_detail(
                    platform,
                    external_id,
                    Some(detail.as_ref()),
                    &meta,
                ) {
                    Ok(Some(updated)) => {
                        self.score_job_statically_on_arrival(&updated, None);
                        self.notify_ui();
                        DesktopRefreshOutcome::Refreshed(updated)
                    }
                    Ok(None) => DesktopRefreshOutcome::Failed {
                        status: Some(404),
                        error: format!("job {platform}:{external_id} not found"),
                        job: None,
                    },
                    Err(err) => DesktopRefreshOutcome::Failed {
                        status: None,
                        error: err.to_string(),
                        job: Some(existing),
                    },
                }
            }
            DetailRefreshOutcome::Inaccessible { http_status, error } => {
                let attempt_at = self.clock.now_utc();
                let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
                let updated = self
                    .store
                    .update_job_detail(platform, external_id, None, &meta)
                    .ok()
                    .flatten();
                self.notify_ui();
                DesktopRefreshOutcome::Failed {
                    status: Some(http_status),
                    error,
                    job: updated.or(Some(existing)),
                }
            }
            DetailRefreshOutcome::Blocked {
                http_status,
                retry_after_secs,
                error,
            } => {
                let attempt_at = self.clock.now_utc();
                let (backoff, warning) = apply_detail_block_to_health(
                    &mut health,
                    http_status,
                    retry_after_secs,
                    attempt_at,
                    true,
                );
                let _ = self.store.save_local_scraper_health(mode, &health);
                let meta = DetailFetchMeta::failed_at(attempt_at, error);
                let _ = self
                    .store
                    .update_job_detail(platform, external_id, None, &meta);
                if let Some(w) = warning {
                    self.maybe_notify_health_warning(&w);
                }
                self.notify_ui();
                DesktopRefreshOutcome::Throttled(RefreshCooldown {
                    reason: RefreshCooldownReason::PlatformBackoff,
                    retry_after_secs: backoff.as_secs().max(1),
                })
            }
            DetailRefreshOutcome::TransientError { error } => {
                let attempt_at = self.clock.now_utc();
                let meta = DetailFetchMeta::failed_at(attempt_at, error.clone());
                let updated = self
                    .store
                    .update_job_detail(platform, external_id, None, &meta)
                    .ok()
                    .flatten();
                self.notify_ui();
                DesktopRefreshOutcome::Failed {
                    status: Some(502),
                    error,
                    job: updated.or(Some(existing)),
                }
            }
        }
    }

    pub fn emit_warning_direct(&self, warning: &HealthWarning) {
        self.maybe_notify_health_warning(warning);
    }

    /// Returns `true` when the desktop owns tracking polls for `(mode, platform)`:
    /// - `local` mode is always desktop-driven (never mutating server cursors)
    /// - `radar` mode is server-driven EXCEPT for platforms with Local IP fallback enabled.
    pub fn should_poll_tracked_locally(&self, mode: MonitoringMode, platform: Platform) -> bool {
        if !self.is_platform_enabled(platform) {
            return false;
        }
        match mode {
            MonitoringMode::Local => true,
            MonitoringMode::Radar => self.is_local_ip_enabled(mode, platform),
        }
    }

    /// Fetches missed tracking events from `GET /tracked/events?since_seq={last_event_seq_id}`,
    /// paginating until caught up to `latest_seq_id` (with a bounded safety cap), recovers via
    /// `GET /tracked` on `410 Gone`, commits events before advancing the cursor, and coalesces
    /// missed high-signal notifications into a single summary popup (respecting Quiet Hours with
    /// no replay).
    pub async fn catch_up_tracked_events_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        self.catch_up_tracked_events_for_generation_with_limits(
            generation,
            url,
            TRACKED_EVENTS_PAGE_LIMIT,
            MAX_TRACKED_EVENT_CATCHUP_PAGES,
        )
        .await
    }

    async fn catch_up_tracked_events_for_generation_with_limits(
        &self,
        generation: u64,
        url: &str,
        page_limit: usize,
        max_pages: usize,
    ) -> Result<usize, SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(0);
        }
        let client = self.server_client(url)?;
        let mut since_seq = self
            .store
            .get_sync_state()
            .map(|s| s.last_event_seq_id)
            .unwrap_or(0);

        let mut snapshot_rows: Option<Vec<TrackedJob>> = None;
        let mut snapshot_map: HashMap<Platform, HashMap<String, TrackedJob>> = HashMap::new();
        let mut high_signal_missed: Vec<TrackedEvent> = Vec::new();
        let mut applied = 0usize;
        let mut pages_fetched = 0usize;
        let mut latest_seq_id = since_seq;
        let mut caught_up = false;
        let mut commit_failed = false;

        let page_limit = page_limit.max(1);
        let max_pages = max_pages.max(1);

        while pages_fetched < max_pages {
            if self.current_generation() != generation
                || self.monitoring_mode() != MonitoringMode::Radar
            {
                if applied > 0 {
                    self.notify_ui_domains(UiDirty::TRACKED);
                }
                return Ok(applied);
            }

            let resp = match client
                .fetch_tracked_events_since(since_seq, page_limit)
                .await
            {
                Ok(r) => r,
                Err(SyncClientError::ServerStatus { status: 410, .. }) => {
                    self.maybe_notify_tracked_summary(&high_signal_missed);
                    self.recover_tracked_snapshot_for_generation(generation, url)
                        .await?;
                    return Ok(applied);
                }
                Err(err) => {
                    self.maybe_notify_tracked_summary(&high_signal_missed);
                    if applied > 0 {
                        self.notify_ui_domains(UiDirty::TRACKED);
                    }
                    return Err(err);
                }
            };

            if self.current_generation() != generation
                || self.monitoring_mode() != MonitoringMode::Radar
            {
                if applied > 0 {
                    self.notify_ui_domains(UiDirty::TRACKED);
                }
                return Ok(applied);
            }

            pages_fetched += 1;
            latest_seq_id = latest_seq_id.max(resp.latest_seq_id);

            if resp.events.is_empty() {
                if resp.latest_seq_id <= since_seq {
                    caught_up = true;
                }
                break;
            }

            // Refresh latest tracked job state from snapshot once any events arrive,
            // or if a subsequent page references a watch not yet present in `snapshot_map`.
            let missing_watch = snapshot_rows.is_none()
                || resp.events.iter().any(|ev| {
                    snapshot_map
                        .get(&ev.platform)
                        .and_then(|by_id| by_id.get(ev.external_id.as_str()))
                        .is_none()
                });
            if missing_watch && let Ok(snap) = client.fetch_tracked().await {
                snapshot_map.clear();
                for row in &snap.tracked {
                    snapshot_map
                        .entry(row.platform)
                        .or_default()
                        .insert(row.external_id.clone(), row.clone());
                }
                snapshot_rows = Some(snap.tracked);
            }

            let mut page_max_seq = since_seq;
            for ev in &resp.events {
                if self.current_generation() != generation
                    || self.monitoring_mode() != MonitoringMode::Radar
                {
                    if applied > 0 {
                        self.notify_ui_domains(UiDirty::TRACKED);
                    }
                    return Ok(applied);
                }
                let matching_tracked = snapshot_map
                    .get(&ev.platform)
                    .and_then(|by_id| by_id.get(ev.external_id.as_str()));
                match self
                    .store
                    .apply_server_tracked_event(matching_tracked, Some(ev), true)
                {
                    Ok(inserted) => {
                        page_max_seq = page_max_seq.max(ev.event_seq_id);
                        if inserted {
                            applied += 1;
                            if ev.is_high_signal
                                && !self
                                    .store
                                    .is_platform_alerts_muted(ev.platform)
                                    .unwrap_or(false)
                            {
                                let mut with_title = ev.clone();
                                if with_title.job_title.is_none() {
                                    with_title.job_title = self
                                        .store
                                        .get_job_by_composite_key(ev.platform, &ev.external_id)
                                        .ok()
                                        .flatten()
                                        .map(|j| j.job.title);
                                }
                                high_signal_missed.push(with_title);
                            }
                        }
                    }
                    Err(err) => {
                        warn!(seq = ev.event_seq_id, error = %err, "failed to commit tracked event; cursor not advanced");
                        commit_failed = true;
                        break;
                    }
                }
            }

            if commit_failed {
                break;
            }
            if page_max_seq <= since_seq {
                warn!(
                    since_seq,
                    page_max_seq,
                    latest_seq_id,
                    "tracked event catch-up page did not advance cursor; stopping pagination"
                );
                break;
            }
            since_seq = page_max_seq;
            if since_seq >= resp.latest_seq_id {
                caught_up = true;
                break;
            }
        }

        if !caught_up && !commit_failed && pages_fetched >= max_pages && since_seq < latest_seq_id {
            warn!(
                since_seq,
                latest_seq_id,
                pages_fetched,
                "tracked event catch-up hit bounded page cap; preserving cursor for next pass"
            );
        }

        // Refresh the snapshot once after multi-page catch-up so tracked_jobs reflects the
        // latest server state without advancing the cursor past unfetched events.
        if pages_fetched > 1
            && snapshot_rows.is_some()
            && self.current_generation() == generation
            && self.monitoring_mode() == MonitoringMode::Radar
            && let Ok(snap) = client.fetch_tracked().await
        {
            snapshot_rows = Some(snap.tracked);
        }

        if let Some(rows) = snapshot_rows
            && self.current_generation() == generation
            && self.monitoring_mode() == MonitoringMode::Radar
        {
            let advance_cursor = caught_up && !commit_failed;
            let final_seq = if advance_cursor {
                latest_seq_id.max(since_seq)
            } else {
                since_seq
            };
            let _ = self
                .store
                .replace_tracked_snapshot(&rows, final_seq, advance_cursor);
        }

        // Coalesced summary notification on reconnect; strictly suppressed during Quiet Hours
        // with no replay afterward.
        self.maybe_notify_tracked_summary(&high_signal_missed);
        if applied > 0 {
            self.notify_ui_domains(UiDirty::TRACKED);
        }
        Ok(applied)
    }

    /// Full snapshot recovery after `cursor_expired` (HTTP 410 or SSE `event: cursor_expired`).
    pub async fn recover_tracked_snapshot_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<(), SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(());
        }
        let client = self.server_client(url)?;
        let snapshot = client.fetch_tracked().await?;
        if self.current_generation() != generation
            || self.monitoring_mode() != MonitoringMode::Radar
        {
            return Ok(());
        }
        let _ =
            self.store
                .replace_tracked_snapshot(&snapshot.tracked, snapshot.latest_seq_id, true);
        self.notify_ui_domains(UiDirty::TRACKED);
        Ok(())
    }

    /// Pushes offline `sync_pending` tracking mutations to `radar-server`.
    pub async fn flush_pending_tracked_sync_for_generation(
        &self,
        generation: u64,
        url: &str,
    ) -> Result<usize, SyncClientError> {
        if self.monitoring_mode() != MonitoringMode::Radar
            || self.current_generation() != generation
        {
            return Ok(0);
        }
        let pending = self.store.list_pending_sync_tracked().unwrap_or_default();
        if pending.is_empty() {
            return Ok(0);
        }
        let client = self.server_client(url)?;
        let mut flushed = 0usize;
        for row in pending {
            if self.is_local_ip_enabled(MonitoringMode::Radar, row.platform) {
                continue;
            }
            let res = if row.is_tracked {
                let req = UpsertTrackedRequest {
                    is_applied: row.is_applied,
                    manual_retrack_on_closed: Some(row.manual_retrack_on_closed),
                    baseline_snapshot: row.latest_snapshot.clone(),
                    ownership_epoch: Some(row.ownership_epoch),
                    client_updated_at: row.client_updated_at,
                    first_seen_at: Some(row.first_seen_at),
                    is_tracked: Some(true),
                    tracking_state: Some(row.tracking_state),
                    stop_reason: row.stop_reason,
                    last_change_at: row.last_change_at,
                };
                client
                    .upsert_tracked(row.platform, &row.external_id, &req)
                    .await
                    .map(Some)
            } else {
                let req = DeleteTrackedRequest {
                    client_updated_at: row.client_updated_at,
                    ownership_epoch: Some(row.ownership_epoch),
                };
                client
                    .delete_tracked(row.platform, &row.external_id, &req)
                    .await
            };
            match res {
                Ok(Some(srv)) => {
                    let _ = self
                        .store
                        .mark_tracked_synced(row.platform, &row.external_id, &srv);
                    flushed += 1;
                }
                Ok(None) => {
                    let _ = self.store.clear_tracked_sync_pending(
                        row.platform,
                        &row.external_id,
                        row.client_updated_at,
                    );
                    flushed += 1;
                }
                Err(SyncClientError::ServerStatus {
                    status: 404, body, ..
                }) if row.is_tracked => {
                    info!(
                        platform = %row.platform,
                        external_id = %row.external_id,
                        error = %body,
                        "tracked job absent from radar-server (HTTP 404); clearing sync_pending"
                    );
                    let _ = self.store.clear_tracked_sync_pending(
                        row.platform,
                        &row.external_id,
                        row.client_updated_at,
                    );
                }
                Err(SyncClientError::ServerStatus {
                    status: 409, body, ..
                }) => {
                    warn!(platform = %row.platform, external_id = %row.external_id, error = %body, "tracked sync hit 25-job cap");
                }
                Err(err) => {
                    warn!(platform = %row.platform, external_id = %row.external_id, error = %err, "deferred tracked sync retry");
                }
            }
        }
        if flushed > 0 {
            self.notify_ui();
        }
        Ok(flushed)
    }

    /// Single-owner fallback handoff: pushes desktop's latest tracked baselines under a bumped
    /// `ownership_epoch` before re-enabling server polling for `platform`.
    pub async fn handoff_tracked_platform_to_server(
        &self,
        platform: Platform,
    ) -> Result<usize, String> {
        if self.monitoring_mode() != MonitoringMode::Radar {
            return Ok(0);
        }
        let rows = self
            .store
            .bump_platform_ownership_epoch(platform)
            .map_err(|e| e.to_string())?;
        if rows.is_empty() {
            return Ok(0);
        }
        let (_gen, url) = self.capture_target().map_err(|e| e.to_string())?;
        let client = self.server_client(url).map_err(|e| e.to_string())?;
        let mut pushed = 0usize;
        for row in rows {
            let req = UpsertTrackedRequest {
                is_applied: row.is_applied,
                manual_retrack_on_closed: Some(row.manual_retrack_on_closed),
                baseline_snapshot: row.latest_snapshot.clone(),
                ownership_epoch: Some(row.ownership_epoch),
                client_updated_at: row.client_updated_at,
                first_seen_at: Some(row.first_seen_at),
                is_tracked: Some(row.is_tracked),
                tracking_state: Some(row.tracking_state),
                stop_reason: row.stop_reason,
                last_change_at: row.last_change_at,
            };
            if let Ok(srv) = client
                .upsert_tracked(row.platform, &row.external_id, &req)
                .await
            {
                let _ = self
                    .store
                    .mark_tracked_synced(row.platform, &row.external_id, &srv);
                pushed += 1;
            }
        }
        Ok(pushed)
    }

    /// Toggles tracking for `(platform, external_id)`, enforcing the 25-cap, writing locally with
    /// `sync_pending` when offline, and syncing immediately to `radar-server` in server-driven
    /// `radar` mode.
    pub async fn toggle_job_tracked(
        &self,
        platform: Platform,
        external_id: &str,
        enable: bool,
    ) -> Result<(TrackedJob, bool /* warn_20 */), String> {
        let job = self
            .store
            .get_job_by_composite_key(platform, external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("job {platform}:{external_id} not found"))?;
        let now = self.clock.now_utc();
        let mode = self.monitoring_mode();
        let server_driven =
            mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, job.job.platform);
        let snap = Some(TrackedSnapshot::from_job(&job.job));
        let (local, warn_20) = self
            .store
            .set_tracked_local(
                job.job.platform,
                &job.job.external_id,
                enable,
                job.is_applied,
                snap.clone(),
                job.job.scraped_at,
                now,
                server_driven,
            )
            .map_err(|e| match e {
                StorageError::TrackCapExceeded(msg) => msg,
                other => other.to_string(),
            })?;
        self.notify_ui();

        if server_driven
            && let Ok((_gen, url)) = self.capture_target()
            && let Ok(client) = self.server_client(url)
        {
            let sync_res = if enable {
                let req = UpsertTrackedRequest {
                    is_applied: local.is_applied,
                    manual_retrack_on_closed: Some(local.manual_retrack_on_closed),
                    baseline_snapshot: snap,
                    ownership_epoch: Some(local.ownership_epoch),
                    client_updated_at: local.client_updated_at,
                    first_seen_at: Some(local.first_seen_at),
                    is_tracked: Some(true),
                    tracking_state: None,
                    stop_reason: None,
                    last_change_at: local.last_change_at,
                };
                client
                    .upsert_tracked(local.platform, &local.external_id, &req)
                    .await
                    .map(Some)
            } else {
                let req = DeleteTrackedRequest {
                    client_updated_at: local.client_updated_at,
                    ownership_epoch: Some(local.ownership_epoch),
                };
                client
                    .delete_tracked(local.platform, &local.external_id, &req)
                    .await
            };
            match sync_res {
                Ok(Some(srv)) => {
                    let _ =
                        self.store
                            .mark_tracked_synced(local.platform, &local.external_id, &srv);
                    self.notify_ui();
                    return Ok((srv, warn_20));
                }
                Err(SyncClientError::ServerStatus {
                    status: 409, body, ..
                }) => {
                    // Server rejected due to 25-job cap: roll back local enable.
                    let _ = self.store.set_tracked_local(
                        job.job.platform,
                        &job.job.external_id,
                        false,
                        job.is_applied,
                        None,
                        job.job.scraped_at,
                        now,
                        false,
                    );
                    self.notify_ui();
                    return Err(body);
                }
                Ok(None) => {
                    let cleared = self
                        .store
                        .clear_tracked_sync_pending(
                            local.platform,
                            &local.external_id,
                            local.client_updated_at,
                        )
                        .unwrap_or(false);
                    let synced = self
                        .store
                        .get_tracked(local.platform, &local.external_id)
                        .ok()
                        .flatten()
                        .unwrap_or_else(|| {
                            let mut row = local;
                            if cleared {
                                row.sync_pending = false;
                            }
                            row
                        });
                    self.notify_ui();
                    return Ok((synced, warn_20));
                }
                Err(_) => {
                    // Offline or transient failure: keep `sync_pending = true` for reconnect flush.
                }
            }
        }
        Ok((local, warn_20))
    }

    /// Immediately syncs `is_applied` changes on an already-tracked job to `radar-server`
    /// so Mostaql `مغلق` slow-poll behavior stays accurate (#18).
    pub async fn sync_tracked_is_applied(
        &self,
        platform: Platform,
        external_id: &str,
        is_applied: bool,
    ) -> Result<(), String> {
        let now = self.clock.now_utc();
        let mode = self.monitoring_mode();
        let server_driven =
            mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, platform);
        let Some(local) = self
            .store
            .set_tracked_applied_local(platform, external_id, is_applied, now, server_driven)
            .map_err(|e| e.to_string())?
        else {
            return Ok(());
        };
        if server_driven
            && let Ok((_gen, url)) = self.capture_target()
            && let Ok(client) = self.server_client(url)
        {
            let req = UpsertTrackedRequest {
                is_applied: local.is_applied,
                manual_retrack_on_closed: Some(local.manual_retrack_on_closed),
                baseline_snapshot: local.latest_snapshot.clone(),
                ownership_epoch: Some(local.ownership_epoch),
                client_updated_at: local.client_updated_at,
                first_seen_at: Some(local.first_seen_at),
                is_tracked: Some(local.is_tracked),
                tracking_state: Some(local.tracking_state),
                stop_reason: local.stop_reason,
                last_change_at: local.last_change_at,
            };
            if let Ok(srv) = client.upsert_tracked(platform, external_id, &req).await {
                let _ = self.store.mark_tracked_synced(platform, external_id, &srv);
            }
        }
        self.notify_ui();
        Ok(())
    }

    /// Executes a manual Check now request for a tracked project (60s cooldown, routes to
    /// server in server-driven `radar` mode or local `moli_gate` otherwise).
    pub async fn check_tracked_now(
        &self,
        platform: Platform,
        external_id: &str,
    ) -> Result<TrackedCheckResponse, String> {
        let mode = self.monitoring_mode();
        if mode == MonitoringMode::Radar && !self.is_local_ip_enabled(mode, platform) {
            let (_gen, url) = self.capture_target().map_err(|e| e.to_string())?;
            let client = self.server_client(url).map_err(|e| e.to_string())?;
            match client.check_tracked_now(platform, external_id).await {
                Ok(resp) => {
                    let _ = self.store.apply_server_tracked_event(
                        Some(&resp.tracked),
                        resp.event.as_ref(),
                        true,
                    );
                    self.notify_ui();
                    return Ok(resp);
                }
                Err(SyncClientError::ServerStatus {
                    status: 429,
                    retry_after_secs,
                    ..
                }) => {
                    let secs = retry_after_secs.unwrap_or(60);
                    return Err(format!("Check now cooldown active ({secs}s left)"));
                }
                Err(err) => return Err(err.to_string()),
            }
        }

        let tracked = self
            .store
            .get_tracked(platform, external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| "Job is not tracked".to_string())?;
        if !self.is_platform_enabled(platform) {
            return Err(format!(
                "{} is disabled in Sources",
                platform.display_name()
            ));
        }
        let now = self.clock.now_utc();
        let tuning = self.store.get_tuning().unwrap_or_default().server;
        let health_backoff = self
            .store
            .get_local_scraper_health(mode, platform)
            .ok()
            .and_then(|h| h.backoff_until);
        if let Err(cd) = check_tracking_manual_cooldown_with_secs(
            tracked.last_manual_check_at,
            health_backoff,
            now,
            tuning.tracked_manual_check_cooldown_secs,
        ) {
            return Err(format!(
                "Check now cooldown active ({}s left)",
                cd.retry_after_secs
            ));
        }
        let tracked = self
            .store
            .set_tracked_manual_check_at(platform, external_id, now)
            .map_err(|e| e.to_string())?
            .unwrap_or(tracked);
        self.run_local_tracked_poll(mode, &tracked, MoliPriority::CheckNow)
            .await
    }

    fn is_local_platform_backed_off(
        &self,
        mode: MonitoringMode,
        platform: Platform,
        now: DateTime<Utc>,
    ) -> bool {
        self.store
            .get_local_scraper_health(mode, platform)
            .ok()
            .and_then(|h| h.backoff_until)
            .is_some_and(|until| now < until)
    }

    /// Runs hourly pruning of desktop `tracked_events` older than the configured retention days
    /// (default `90`), returning the number of deleted rows (#76, #95).
    pub fn maybe_prune_local_tracked_events(&self, state: &mut LocalTrackingLoopState) -> usize {
        let now = self.clock.now_utc();
        let due = state
            .last_prune
            .is_none_or(|last| now.signed_duration_since(last) >= ChronoDuration::hours(1));
        if !due {
            return 0;
        }
        let retention_days = self
            .store
            .get_sync_state()
            .map(|s| s.tracked_event_retention_days)
            .unwrap_or(DEFAULT_TRACKED_EVENT_RETENTION_DAYS);
        let cutoff = now
            - ChronoDuration::days(i64::from(clamp_tracked_event_retention_days(
                retention_days,
            )));
        let deleted = match self.store.prune_tracked_events(cutoff) {
            Ok(deleted) => {
                if deleted > 0 {
                    info!(deleted, retention_days, "pruned old local tracked events");
                }
                deleted
            }
            Err(err) => {
                warn!(error = %err, "failed to prune old local tracked events");
                0
            }
        };
        state.last_prune = Some(now);
        deleted
    }

    /// Runs automatic desktop job history pruning when `history_auto_prune_schedule` is
    /// `Daily` or `Weekly` and the configured cadence has elapsed (#95).
    pub fn maybe_run_scheduled_history_prune(&self) -> Option<CleanupResult> {
        let sync = self.store.get_sync_state().ok()?;
        if sync.history_auto_prune_schedule == HistoryAutoPruneSchedule::Off {
            return None;
        }
        let interval = sync.history_auto_prune_schedule.interval_duration()?;
        let now = self.clock.now_utc();
        if let Some(last) = sync.last_history_prune_at
            && now.signed_duration_since(last) < interval
        {
            return None;
        }
        match self
            .store
            .run_history_cleanup_at(sync.cleanup_cutoff_days, now)
        {
            Ok(res) => {
                let _ = self.store.set_last_history_prune_at(now);
                if res.deleted_count > 0 {
                    info!(
                        deleted = res.deleted_count,
                        cutoff_days = sync.cleanup_cutoff_days,
                        schedule = %sync.history_auto_prune_schedule,
                        "ran scheduled desktop history prune"
                    );
                    self.notify_ui_domains(UiDirty::JOBS);
                }
                Some(res)
            }
            Err(err) => {
                warn!(error = %err, "scheduled desktop history prune failed");
                None
            }
        }
    }

    /// Runs a scheduled automatic `VACUUM INTO` desktop backup when `auto_backup_enabled` is
    /// `true` and the configured `Daily` or `Weekly` cadence has elapsed (#84).
    pub fn maybe_run_scheduled_backup(&self) -> Option<BackupResult> {
        let sync = self.store.get_sync_state().ok()?;
        if !sync.auto_backup_enabled {
            return None;
        }
        let interval = sync.backup_cadence.interval_duration();
        let now = self.clock.now_utc();
        if let Some(last) = sync.last_auto_backup_at
            && now.signed_duration_since(last) < interval
        {
            return None;
        }
        match self.store.create_auto_backup_at(now) {
            Ok(res) => {
                info!(
                    path = %res.path.display(),
                    size_bytes = res.size_bytes,
                    cadence = %sync.backup_cadence,
                    retention = sync.backup_retention_count,
                    "created scheduled automatic desktop backup"
                );
                self.notify_ui_domains(UiDirty::CONFIG);
                Some(res)
            }
            Err(err) => {
                warn!(error = %err, "scheduled automatic desktop backup failed");
                None
            }
        }
    }

    /// Async wrapper running [`Self::maybe_run_scheduled_backup`] on a blocking worker thread so
    /// `VACUUM INTO` never stalls Tokio async tasks (#84).
    pub async fn maybe_run_scheduled_backup_async(&self) -> Option<BackupResult> {
        let eng = self.clone();
        tokio::task::spawn_blocking(move || eng.maybe_run_scheduled_backup())
            .await
            .ok()
            .flatten()
    }

    /// Executes one maintenance + poll tick of the desktop local tracking loop (#76):
    /// - Staggers `next_poll_at` on startup and whenever the scrape window opens
    /// - Runs hourly 90-day pruning on `tracked_events`
    /// - Polls due tracked watches for each desktop-owned platform
    pub async fn run_local_tracking_tick(
        &self,
        mode: MonitoringMode,
        state: &mut LocalTrackingLoopState,
    ) -> Result<usize, String> {
        let now = self.clock.now_utc();
        let any_owned = Platform::ALL
            .into_iter()
            .any(|p| self.should_poll_tracked_locally(mode, p));
        let in_window = if !any_owned {
            false
        } else if mode == MonitoringMode::Local {
            self.store.get_sync_state().ok().is_some_and(|sync| {
                !sync.local_paused
                    && is_within_cairo_window(
                        now,
                        &sync.local_window_start_eet,
                        &sync.local_window_end_eet,
                    )
            })
        } else {
            true
        };

        if !state.initialized {
            state.initialized = true;
            if any_owned && let Err(err) = self.store.stagger_tracked_next_polls(now) {
                warn!(error = %err, "failed to stagger initial local tracked poll schedule");
            }
            state.was_in_window = in_window;
        } else {
            if in_window
                && !state.was_in_window
                && let Err(err) = self.store.stagger_tracked_next_polls(now)
            {
                warn!(error = %err, "failed to stagger local tracked poll schedule on window open");
            }
            state.was_in_window = in_window;
        }

        self.maybe_prune_local_tracked_events(state);

        if !any_owned {
            return Ok(0);
        }

        let mut polled = 0usize;
        for platform in Platform::ALL {
            if self.should_poll_tracked_locally(mode, platform) {
                match self.poll_local_tracked_once(mode, platform).await {
                    Ok(n) => polled += n,
                    Err(err) => warn!(
                        mode = %mode,
                        platform = %platform,
                        error = %err,
                        "local tracked poll pass failed"
                    ),
                }
            }
        }
        Ok(polled)
    }

    /// Runs one pass of local tracking polls for desktop-owned `platform` without mutating
    /// `last_event_seq_id` or `last_synced_seq_id` (mode isolation!).
    /// Skips polling while the platform has an active `backoff_until` in `local_scraper_state`.
    pub async fn poll_local_tracked_once(
        &self,
        mode: MonitoringMode,
        platform: Platform,
    ) -> Result<usize, String> {
        if self.is_suspended() {
            return Ok(0);
        }
        if !self.should_poll_tracked_locally(mode, platform) {
            return Ok(0);
        }
        let now = self.clock.now_utc();
        if mode == MonitoringMode::Local {
            let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
            if sync.local_paused
                || !is_within_cairo_window(
                    now,
                    &sync.local_window_start_eet,
                    &sync.local_window_end_eet,
                )
            {
                return Ok(0);
            }
        }
        if self.is_local_platform_backed_off(mode, platform, now) {
            return Ok(0);
        }
        let due = self
            .store
            .list_due_local_tracked(platform, now, 10)
            .map_err(|e| e.to_string())?;
        let mut count = 0usize;
        for tracked in due {
            if self.is_local_platform_backed_off(mode, platform, self.clock.now_utc()) {
                break;
            }
            if self
                .run_local_tracked_poll(mode, &tracked, MoliPriority::BackgroundTrack)
                .await
                .is_ok()
            {
                count += 1;
            }
        }
        Ok(count)
    }

    async fn run_local_tracked_poll(
        &self,
        mode: MonitoringMode,
        tracked: &TrackedJob,
        priority: MoliPriority,
    ) -> Result<TrackedCheckResponse, String> {
        let now = truncate_utc_secs(self.clock.now_utc());
        let existing_job = self
            .store
            .get_job_by_composite_key(tracked.platform, &tracked.external_id)
            .map_err(|e| e.to_string())?
            .ok_or_else(|| format!("job {}:{} not found", tracked.platform, tracked.external_id))?;

        let tuning = self.store.get_tuning().unwrap_or_default().server;
        // Fast-path age/inactivity caps before hitting the network for background polls;
        // manual Check now (`MoliPriority::CheckNow`) remains able to run on demand.
        if priority == MoliPriority::BackgroundTrack
            && let Some(cap_reason) = evaluate_tracking_age_caps_with_days(
                tracked,
                existing_job.job.posted_at,
                now,
                i64::from(tuning.tracked_inactivity_days),
                i64::from(tuning.tracked_max_age_days),
            )
        {
            let mut stopped = tracked.clone();
            stopped.tracking_state = TrackingState::Stopped;
            stopped.stop_reason = Some(cap_reason);
            stopped.next_poll_at = None;
            stopped.last_poll_at = Some(now);
            let ev = TrackedEvent {
                event_seq_id: 0,
                platform: stopped.platform,
                external_id: stopped.external_id.clone(),
                event_kind: TrackedEventKind::AutoStopped,
                changed_fields: Vec::new(),
                is_high_signal: false,
                snapshot: stopped.latest_snapshot.clone().unwrap_or_default(),
                recorded_at: now,
                job_title: Some(existing_job.job.title.clone()),
            };
            self.store
                .record_local_tracked_poll_with_detail(&stopped, Some(&ev), None)
                .map_err(|e| e.to_string())?;
            self.notify_ui_domains(UiDirty::TRACKED);
            return Ok(TrackedCheckResponse {
                tracked: stopped,
                event: Some(ev),
            });
        }

        let scraper =
            ScraperEngine::for_local_fallback(Arc::clone(&self.transport), Arc::clone(&self.clock));
        let outcome = if priority == MoliPriority::BackgroundTrack {
            if self.is_suspended() {
                return Err("suspended".to_string());
            }
            let mut sleep_rx = self.sleep_signal_tx.subscribe();
            tokio::select! {
                biased;
                _ = sleep_rx.wait_for(|s| s.suspended) => {
                    info!(
                        mode = %mode,
                        platform = %tracked.platform,
                        external_id = %tracked.external_id,
                        "cancelled in-flight local tracked poll on system suspend"
                    );
                    return Err("suspended".to_string());
                }
                res = scraper.fetch_tracked_detail(tracked.platform, &existing_job.job.url, priority) => res,
            }
        } else {
            scraper
                .fetch_tracked_detail(tracked.platform, &existing_job.job.url, priority)
                .await
        };

        let mut health_updated = false;
        if let TrackingFetchOutcome::Blocked {
            http_status,
            retry_after_secs,
            ..
        } = &outcome
        {
            let mut health = self
                .store
                .get_local_scraper_health(mode, tracked.platform)
                .map_err(|e| e.to_string())?;
            let (_, warning) = apply_detail_block_to_health(
                &mut health,
                *http_status,
                *retry_after_secs,
                self.clock.now_utc(),
                true,
            );
            let _ = self.store.save_local_scraper_health(mode, &health);
            health_updated = true;
            if let Some(w) = warning {
                self.maybe_notify_health_warning(&w);
            }
        }

        let next_interval = {
            let mut rng = rand::rng();
            next_tracked_poll_interval_with_tuning(tracked.tracking_state, &tuning, &mut rng)
        };
        let poll_now = self.clock.now_utc();
        let transition = evaluate_tracking_poll_outcome_with_tuning(
            tracked,
            existing_job.job.posted_at,
            Some(&existing_job.job.title),
            outcome,
            poll_now,
            next_interval,
            &tuning,
        );
        let detail_meta = transition
            .merged_detail
            .as_ref()
            .map(|detail| (detail, DetailFetchMeta::ready_at(poll_now)));
        let updated_job = self
            .store
            .record_local_tracked_poll_with_detail(
                &transition.updated,
                transition.event.as_ref(),
                detail_meta.as_ref().map(|(d, m)| (*d, m)),
            )
            .map_err(|e| e.to_string())?;

        if let Some(ev) = &transition.event {
            self.maybe_notify_tracked_event(ev, &existing_job.job.title);
        }

        let mut dirty = UiDirty::TRACKED;
        if updated_job.is_some() {
            dirty |= UiDirty::JOBS;
        }
        if health_updated {
            dirty |= UiDirty::HEALTH;
        }
        self.notify_ui_domains(dirty);
        Ok(TrackedCheckResponse {
            tracked: transition.updated,
            event: transition.event,
        })
    }

    /// Streams a WAL-safe backup snapshot from `radar-server`'s `POST /backup/export` endpoint
    /// directly to `dest_path`, surfacing HTTP `409 Conflict` explicitly (#28).
    pub async fn export_server_backup_to(
        &self,
        dest_path: &std::path::Path,
    ) -> Result<u64, String> {
        let sync = self.store.get_sync_state().map_err(|e| e.to_string())?;
        if sync.monitoring_mode != MonitoringMode::Radar {
            return Err("Server backup export is only available in Radar server mode.".to_string());
        }
        let client = self
            .server_client(&sync.server_base_url)
            .map_err(|e| e.to_string())?;
        match client.export_server_backup_to(dest_path).await {
            Ok(bytes) => Ok(bytes),
            Err(SyncClientError::ServerStatus { status: 409, .. }) => Err(
                "A server backup export is already running. Try again once it finishes."
                    .to_string(),
            ),
            Err(SyncClientError::ServerStatus { status, body, .. }) => {
                Err(format!("Server backup failed (HTTP {status}): {body}"))
            }
            Err(err) => Err(err.to_string()),
        }
    }
}

/// Adapter connecting `ScraperEngine` to `DesktopEngine`'s local ingestion pipeline so
/// deduplication, filter evaluation, quiet-hours gating, and actual SQLite inserts execute
/// inside `ScraperStore::insert_job` / `insert_job_with_detail`. This ensures `total_inserted`
/// and `last_new_job_at` advance strictly on real inserts (matching `CapturingServerStore`).
struct LocalScraperStoreAdapter<'a> {
    engine: &'a DesktopEngine,
    mode: MonitoringMode,
    job_source: JobSource,
    dispatch_mode: NotificationDispatchMode,
    quiet_seed: bool,
    batch_ctx: Mutex<Option<BatchIngestContext>>,
    inserted_count: Mutex<usize>,
    dispatch_candidates: Mutex<Vec<LocalDispatchCandidate>>,
    arrival_candidates: Mutex<Vec<DesktopJob>>,
}

impl<'a> LocalScraperStoreAdapter<'a> {
    fn new(
        engine: &'a DesktopEngine,
        mode: MonitoringMode,
        job_source: JobSource,
        dispatch_mode: NotificationDispatchMode,
        quiet_seed: bool,
    ) -> Self {
        Self {
            engine,
            mode,
            job_source,
            dispatch_mode,
            quiet_seed,
            batch_ctx: Mutex::new(None),
            inserted_count: Mutex::new(0),
            dispatch_candidates: Mutex::new(Vec::new()),
            arrival_candidates: Mutex::new(Vec::new()),
        }
    }

    fn ingest_one(
        &self,
        job: &ScrapedJob,
        detail: Option<&DetailFetchMeta>,
    ) -> Result<bool, String> {
        // Re-check enabled flag freshly so disabling a platform mid-flight skips inserting
        // without advancing `total_inserted` or `last_new_job_at`.
        if !self.engine.is_platform_enabled(job.platform) {
            return Ok(false);
        }

        let mut ctx_guard = self.batch_ctx.lock().expect("local batch_ctx mutex");
        if ctx_guard.is_none() {
            *ctx_guard = Some(BatchIngestContext::load(&self.engine.store)?);
        }
        let batch_ctx = ctx_guard.as_ref().expect("batch_ctx initialized");

        let inserted = self.engine.ingest_job_with_ctx(
            job,
            self.job_source,
            None,
            self.dispatch_mode,
            false,
            detail,
            Some(batch_ctx),
        )?;
        let Some((dj, static_tier)) = inserted else {
            return Ok(false);
        };

        *self
            .inserted_count
            .lock()
            .expect("local inserted_count mutex") += 1;
        if !self.quiet_seed && dj.notification_state != NotificationState::NotMatched {
            self.arrival_candidates
                .lock()
                .expect("local arrival_candidates mutex")
                .push(dj.clone());
        }
        if !self.quiet_seed && dj.notification_state == NotificationState::Dispatched {
            let matched_names: Vec<String> = batch_ctx
                .profiles
                .iter()
                .filter(|p| dj.matched_profile_ids.contains(&p.id))
                .map(|p| p.name.clone())
                .collect();
            self.dispatch_candidates
                .lock()
                .expect("local dispatch_candidates mutex")
                .push((dj.id, job.clone(), matched_names, static_tier));
        }
        Ok(true)
    }

    fn into_results(self) -> (usize, Vec<LocalDispatchCandidate>, Vec<DesktopJob>) {
        let count = self.inserted_count.into_inner().unwrap_or(0);
        let candidates = self.dispatch_candidates.into_inner().unwrap_or_default();
        let arrivals = self.arrival_candidates.into_inner().unwrap_or_default();
        (count, candidates, arrivals)
    }
}

impl ScraperStore for LocalScraperStoreAdapter<'_> {
    fn has_job(&self, platform: Platform, external_id: &str) -> bool {
        self.engine
            .store
            .has_job(platform, external_id)
            .unwrap_or(false)
    }

    fn insert_job(&self, job: &ScrapedJob) -> Result<bool, String> {
        self.ingest_one(job, None)
    }

    fn insert_job_with_detail(
        &self,
        job: &ScrapedJob,
        detail: &DetailFetchMeta,
    ) -> Result<bool, String> {
        self.ingest_one(job, Some(detail))
    }

    fn save_health(&self, health: &PlatformHealth) -> Result<(), String> {
        self.engine
            .store
            .save_local_scraper_health(self.mode, health)
            .map_err(|e| e.to_string())
    }
}

/// Sleeps for `*retry_secs` (exponential backoff up to 30s) while reacting immediately to URL
/// generation changes or shutdown. Returns `false` if the outer SSE loop should exit.
async fn wait_retry_or_cancel(
    retry_secs: &mut u64,
    url_changed: &mut watch::Receiver<u64>,
    shutdown_rx: &mut watch::Receiver<bool>,
) -> bool {
    tokio::select! {
        _ = tokio::time::sleep(Duration::from_secs(*retry_secs)) => {
            *retry_secs = (*retry_secs * 2).min(30);
            true
        }
        res = url_changed.changed() => {
            if res.is_err() {
                return false;
            }
            *retry_secs = 2;
            true
        }
        _ = shutdown_rx.changed() => {
            !*shutdown_rx.borrow()
        }
    }
}

#[cfg(test)]
mod tracked_catchup_tests {
    use super::*;
    use radar_core::{BoxFuture, HttpRequest, HttpResponse, TransportError};
    use radar_server::{AppState, build_router};
    use radar_storage::ServerStore;
    use tempfile::tempdir;
    use tokio::net::TcpListener;

    struct StaticClock(DateTime<Utc>);
    impl Clock for StaticClock {
        fn now_utc(&self) -> DateTime<Utc> {
            self.0
        }
    }

    struct DummyTransport;
    impl HttpTransport for DummyTransport {
        fn get(&self, req: HttpRequest) -> BoxFuture<'_, Result<HttpResponse, TransportError>> {
            Box::pin(async move {
                Ok(HttpResponse {
                    status: 200,
                    url: req.url,
                    headers: BTreeMap::new(),
                    body: String::new(),
                })
            })
        }
    }

    struct DummySink;
    impl NotificationTraySink for DummySink {
        fn notify_job(&self, _: &ScrapedJob, _: &[String]) -> Result<(), String> {
            Ok(())
        }
        fn notify_job_summary(&self, _: Platform, _: usize) -> Result<(), String> {
            Ok(())
        }
        fn notify_health_warning(&self, _: &HealthWarning) -> Result<(), String> {
            Ok(())
        }
        fn notify_admin_message(&self, _: &str, _: &str, _: Option<&str>) -> Result<(), String> {
            Ok(())
        }
        fn notify_tracked_event(&self, _: &TrackedEvent, _: &str) -> Result<(), String> {
            Ok(())
        }
        fn notify_tracked_summary(&self, _: &[TrackedEvent]) -> Result<(), String> {
            Ok(())
        }
        fn notify_test(&self) -> Result<(), String> {
            Ok(())
        }
        fn set_unread_badge(&self, _: u32) {}
    }

    #[tokio::test]
    async fn tracked_catchup_page_cap_does_not_skip_unfetched_events() {
        let dir = tempdir().unwrap();
        let srv_store = ServerStore::open(dir.path().join("srv_cap.db")).unwrap();
        let dsk_store = DesktopStore::open(dir.path().join("dsk_cap.db")).unwrap();
        let now = DateTime::parse_from_rfc3339("2026-06-01T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let clock = Arc::new(StaticClock(now));
        let srv_state = Arc::new(AppState::new(
            srv_store.clone(),
            Arc::new(DummyTransport),
            clock.clone(),
        ));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let server_url = format!("http://{}", listener.local_addr().unwrap());
        let srv_handle = tokio::spawn(async move {
            axum::serve(listener, build_router(srv_state))
                .await
                .unwrap();
        });

        let job = ScrapedJob {
            platform: Platform::Mostaql,
            external_id: "cap-1".into(),
            title: "Cap job".into(),
            description: "Desc".into(),
            url: "https://mostaql.com/project/cap-1".into(),
            budget_min: Some(100.0),
            budget_max: Some(200.0),
            currency: Some("USD".into()),
            budget_raw: None,
            category: None,
            skills: vec![],
            offers_count: Some(1),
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
        };
        srv_store.insert_job_if_unseen(&job).unwrap();
        dsk_store
            .insert_incoming_job(
                &job,
                JobSource::Server,
                Some(1),
                &[],
                NotificationState::NotMatched,
            )
            .unwrap();
        let (tracked, _, _) = srv_store
            .upsert_tracked(
                Platform::Mostaql,
                "cap-1",
                &UpsertTrackedRequest {
                    client_updated_at: now,
                    baseline_snapshot: Some(TrackedSnapshot::from_job(&job)),
                    ..UpsertTrackedRequest::default()
                },
                now,
            )
            .unwrap();
        // Record 13 more events -> 14 total (1 baseline + 13 changes).
        for step in 1..=13i64 {
            let ev = TrackedEvent {
                event_seq_id: 0,
                platform: Platform::Mostaql,
                external_id: "cap-1".into(),
                event_kind: TrackedEventKind::FieldChanged,
                changed_fields: vec![],
                is_high_signal: false,
                snapshot: tracked.latest_snapshot.clone().unwrap_or_default(),
                recorded_at: now + ChronoDuration::seconds(step),
                job_title: Some("Cap job".into()),
            };
            srv_store
                .record_tracked_poll_result(&tracked, Some(&ev), None)
                .unwrap();
        }

        let engine = DesktopEngine::new(
            dsk_store.clone(),
            Arc::new(DummyTransport),
            clock,
            Arc::new(DummySink),
        );
        let (generation, url) = engine.set_server_url(&server_url).unwrap();

        // First call capped at 2 pages * 5 events = 10 events: cursor must stop at 10, NOT 14!
        let first = engine
            .catch_up_tracked_events_for_generation_with_limits(generation, &url, 5, 2)
            .await
            .unwrap();
        assert_eq!(first, 10);
        assert_eq!(dsk_store.get_sync_state().unwrap().last_event_seq_id, 10);

        // Second call resumes cleanly from 10 and fetches the remaining 4 events up to 14.
        let second = engine
            .catch_up_tracked_events_for_generation_with_limits(generation, &url, 5, 2)
            .await
            .unwrap();
        assert_eq!(second, 4);
        assert_eq!(dsk_store.get_sync_state().unwrap().last_event_seq_id, 14);
        assert_eq!(
            dsk_store
                .list_tracked_events(Platform::Mostaql, "cap-1", 50)
                .unwrap()
                .len(),
            14
        );

        srv_handle.abort();
    }
}
