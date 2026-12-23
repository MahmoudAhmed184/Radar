use crate::engine::{DesktopEngine, ServerConnectionState};
use crate::sync_client::validate_server_url;
use chrono::{Duration, Utc};
use radar_core::{
    DesktopJob, DryRunReport, FilterProfile, HealthStatus, JobSource, KeywordMode,
    LocalFallbackEntry, NotificationState, Platform, PlatformHealth, QuietHoursConfig, ScrapedJob,
    ServerConfig, ServerHealthSnapshot, TriageStatus, dry_run_profile, validate_hhmm_pair,
};
use radar_storage::JobListFilter;
use rune::{TextEdit, Tx, WakeKey};
use rune_kit::shell::PaneState;
use std::sync::atomic::{AtomicBool, Ordering};

/// How long transient action confirmations remain in the bottom status bar before clearing.
pub const STATUS_MESSAGE_TIMEOUT_SECS: f64 = 4.0;
const STATUS_WAKE_KEY: WakeKey = WakeKey::new(0x5241_4441_5200_0001);

#[derive(Debug, Clone, Copy)]
enum StatusTimer {
    /// A new transient message awaits its deadline on the next `poll(now, tx)` pass.
    Arm,
    /// Active transient message expires at logical clock `due` (seconds).
    Due(f64),
    /// A persistent message cleared any active transient wake.
    Cancel,
}

/// Exactly the 3 views defined in Radar v1 spec.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ActiveView {
    Inbox,
    Filters,
    Settings,
}

/// Editable draft form state backing the Filters view.
pub struct ProfileDraft {
    pub id: i64,
    pub name: TextEdit,
    pub enabled: bool,
    pub platforms: Vec<Platform>,
    pub include_keywords: TextEdit,
    pub include_mode: KeywordMode,
    pub exclude_keywords: TextEdit,
    pub tags: TextEdit,
    pub min_budget: TextEdit,
    pub max_budget: TextEdit,
    pub allow_missing_budget: bool,
    pub max_offers: TextEdit,
}

impl ProfileDraft {
    pub fn from_profile(p: &FilterProfile) -> Self {
        Self {
            id: p.id,
            name: TextEdit::new(&p.name),
            enabled: p.enabled,
            platforms: p.platforms.clone(),
            include_keywords: TextEdit::new(p.include_keywords.join(", ")),
            include_mode: p.include_mode,
            exclude_keywords: TextEdit::new(p.exclude_keywords.join(", ")),
            tags: TextEdit::new(p.tags.join(", ")),
            min_budget: TextEdit::new(p.min_budget.map(|v| format!("{v:.0}")).unwrap_or_default()),
            max_budget: TextEdit::new(p.max_budget.map(|v| format!("{v:.0}")).unwrap_or_default()),
            allow_missing_budget: p.allow_missing_budget,
            max_offers: TextEdit::new(p.max_offers.map(|v| v.to_string()).unwrap_or_default()),
        }
    }

    pub fn to_profile(&self) -> FilterProfile {
        let split_csv = |s: &str| -> Vec<String> {
            s.split(',')
                .map(|part| part.trim().to_string())
                .filter(|part| !part.is_empty())
                .collect()
        };
        let min_budget = self.min_budget.text.trim().parse::<f64>().ok();
        let max_budget = self.max_budget.text.trim().parse::<f64>().ok();
        let max_offers = self.max_offers.text.trim().parse::<u32>().ok();

        FilterProfile {
            id: self.id,
            name: if self.name.text.trim().is_empty() {
                "Untitled Profile".to_string()
            } else {
                self.name.text.trim().to_string()
            },
            enabled: self.enabled,
            platforms: self.platforms.clone(),
            include_keywords: split_csv(&self.include_keywords.text),
            include_mode: self.include_mode,
            exclude_keywords: split_csv(&self.exclude_keywords.text),
            tags: split_csv(&self.tags.text),
            min_budget,
            max_budget,
            allow_missing_budget: self.allow_missing_budget,
            max_offers,
        }
    }
}

pub struct AppState {
    pub active_view: ActiveView,
    pub sidebar: PaneState,
    last_persisted_sidebar_collapsed: AtomicBool,
    pub inbox_filter: JobListFilter,
    pub platform_filter: Option<Platform>,
    pub jobs: Vec<DesktopJob>,
    pub all_jobs_archive: Vec<ScrapedJob>,
    pub selected_job_id: Option<i64>,
    pub unread_matched_count: u32,
    pub alerts_paused: bool,

    // Filters view state
    pub profiles: Vec<FilterProfile>,
    pub selected_profile_id: Option<i64>,
    pub draft: ProfileDraft,
    pub dry_run: DryRunReport,

    // Settings & Health view state
    pub quiet_hours: QuietHoursConfig,
    pub quiet_start_input: TextEdit,
    pub quiet_end_input: TextEdit,
    pub server_url_input: TextEdit,
    pub server_url_error: Option<String>,
    pub server_start_input: TextEdit,
    pub server_end_input: TextEdit,
    pub server_health: Option<ServerHealthSnapshot>,
    pub connection_state: ServerConnectionState,
    pub local_fallbacks: Vec<LocalFallbackEntry>,
    pub kwallet_ready: bool,
    pub kwallet_has_gemini_key: bool,
    pub last_synced_seq_id: i64,
    synced_server_url: String,
    synced_schedule_url: Option<String>,
    last_synced_server_start: String,
    last_synced_server_end: String,
    last_engine_status_seq: u64,

    // Status message line (transient actions expire via Rune's replaceable WakeKey deadline)
    pub status_message: String,
    pub base_status_message: String,
    status_timer: Option<StatusTimer>,

    // Live background engine (None in headless/scene tests)
    pub engine: Option<DesktopEngine>,
    pub tokio_handle: Option<tokio::runtime::Handle>,
}

impl AppState {
    pub fn empty() -> Self {
        let default_profile = FilterProfile::default();
        let draft = ProfileDraft::from_profile(&default_profile);
        let local_fallbacks = Platform::ALL
            .into_iter()
            .map(|platform| LocalFallbackEntry {
                platform,
                enabled: false,
                health: PlatformHealth::new(platform),
            })
            .collect();
        let quiet = QuietHoursConfig::default();

        Self {
            active_view: ActiveView::Inbox,
            sidebar: PaneState::new(216.0).range(188.0, 320.0),
            last_persisted_sidebar_collapsed: AtomicBool::new(false),
            inbox_filter: JobListFilter::All,
            platform_filter: None,
            jobs: Vec::new(),
            all_jobs_archive: Vec::new(),
            selected_job_id: None,
            unread_matched_count: 0,
            alerts_paused: false,
            profiles: Vec::new(),
            selected_profile_id: None,
            draft,
            dry_run: DryRunReport {
                total_evaluated: 0,
                matched_count: 0,
                samples: Vec::new(),
            },
            quiet_hours: quiet.clone(),
            quiet_start_input: TextEdit::new(&quiet.start_eet),
            quiet_end_input: TextEdit::new(&quiet.end_eet),
            server_url_input: TextEdit::new("http://100.64.0.1:8787"),
            server_url_error: None,
            server_start_input: TextEdit::new("09:00"),
            server_end_input: TextEdit::new("21:00"),
            server_health: None,
            connection_state: ServerConnectionState::Disconnected,
            local_fallbacks,
            kwallet_ready: true,
            kwallet_has_gemini_key: false,
            last_synced_seq_id: 0,
            synced_server_url: "http://100.64.0.1:8787".to_string(),
            synced_schedule_url: None,
            last_synced_server_start: "09:00".to_string(),
            last_synced_server_end: "21:00".to_string(),
            last_engine_status_seq: 0,
            status_message: "Not connected to a Radar server".to_string(),
            base_status_message: "Not connected to a Radar server".to_string(),
            status_timer: None,
            engine: None,
            tokio_handle: None,
        }
    }

    pub fn from_engine(
        engine: DesktopEngine,
        tokio_handle: tokio::runtime::Handle,
        kwallet_ready: bool,
        kwallet_has_gemini_key: bool,
    ) -> Self {
        let mut s = Self::empty();
        s.engine = Some(engine);
        s.tokio_handle = Some(tokio_handle);
        s.kwallet_ready = kwallet_ready;
        s.kwallet_has_gemini_key = kwallet_has_gemini_key;
        s.reload_from_store();
        s
    }

    /// Populates realistic Arabic + English sample data for headless UI verification scenes.
    pub fn seed_demo_data(&mut self) {
        let now = Utc::now();
        let p1 = FilterProfile {
            id: 1,
            name: "Rust & Systems".to_string(),
            enabled: true,
            platforms: vec![Platform::Mostaql, Platform::Nafezly, Platform::Kafiil],
            include_keywords: vec!["rust".into(), "اضافه".into(), "extension".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: vec!["wordpress".into()],
            tags: vec!["Rust".into(), "TypeScript".into()],
            min_budget: Some(150.0),
            max_budget: Some(1500.0),
            allow_missing_budget: true,
            max_offers: Some(12),
        };
        let p2 = FilterProfile {
            id: 2,
            name: "SQL & Databases".to_string(),
            enabled: true,
            platforms: vec![Platform::Khamsat, Platform::Mostaql],
            include_keywords: vec!["sql".into(), "database".into(), "قواعد البيانات".into()],
            include_mode: KeywordMode::Any,
            exclude_keywords: vec![],
            tags: vec![],
            min_budget: None,
            max_budget: None,
            allow_missing_budget: true,
            max_offers: None,
        };
        self.profiles = vec![p1.clone(), p2];
        self.selected_profile_id = Some(1);
        self.draft = ProfileDraft::from_profile(&p1);

        let demo_jobs = vec![
            DesktopJob {
                id: 1,
                server_seq_id: Some(42),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Mostaql,
                    external_id: "1293010".into(),
                    title: "Build Browser Extension with Rust & TypeScript (RTL Support)".into(),
                    description: "نحتاج إلى بناء إضافة متصفح حديثة تدعم اتجاه النص العربي وحقول RTL بدون كسر التخطيط.\n\nالمتطلبات:\n- Rust + WASM core module or lightweight native host\n- Clean TypeScript popup UI\n- Deterministic Arabic/English keyword filtering".into(),
                    url: "https://mostaql.com/project/1293010-design".into(),
                    budget_min: Some(500.0),
                    budget_max: Some(1000.0),
                    currency: Some("USD".into()),
                    category: Some("Programming".into()),
                    skills: vec!["Rust".into(), "TypeScript".into(), "Browser Extension".into()],
                    offers_count: Some(3),
                    posted_at: Some(now - Duration::minutes(18)),
                    posted_raw: Some("18 min ago".into()),
                    scraped_at: now - Duration::minutes(1),
                },
                triage_status: TriageStatus::Unread,
                is_matched: true,
                matched_profile_ids: vec![1],
                notification_state: NotificationState::Dispatched,
            },
            DesktopJob {
                id: 2,
                server_seq_id: Some(41),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Khamsat,
                    external_id: "801895".into(),
                    title: "مطلوب متخصص في قواعد البيانات لتنفيذ مشروع SQL".into(),
                    description: "Need an experienced database specialist to design normalized tables, write analytical SQL queries, and optimize indexing latency.".into(),
                    url: "https://khamsat.com/requests/801895".into(),
                    budget_min: None,
                    budget_max: None,
                    currency: None,
                    category: Some("community_requests".into()),
                    skills: vec!["SQL".into(), "PostgreSQL".into()],
                    offers_count: Some(8),
                    posted_at: Some(now - Duration::hours(1)),
                    posted_raw: Some("1 hr ago".into()),
                    scraped_at: now - Duration::minutes(12),
                },
                triage_status: TriageStatus::Unread,
                is_matched: true,
                matched_profile_ids: vec![2],
                notification_state: NotificationState::SuppressedQuietHours,
            },
            DesktopJob {
                id: 3,
                server_seq_id: Some(40),
                source: JobSource::LocalFallback,
                job: ScrapedJob {
                    platform: Platform::Nafezly,
                    external_id: "902".into(),
                    title: "تطبيق موبايل لإدارة حجوزات مع لوحة تحكم TypeScript".into(),
                    description: "نحتاج إلى بناء لوحة إدارة بسيطة ومتجاوبة باستخدام TypeScript و REST API مع دعم الإشعارات الفورية.".into(),
                    url: "https://nafezly.com/project/902-mobile-app".into(),
                    budget_min: Some(300.0),
                    budget_max: Some(600.0),
                    currency: Some("USD".into()),
                    category: Some("Web Development".into()),
                    skills: vec!["TypeScript".into(), "REST API".into()],
                    offers_count: Some(5),
                    posted_at: Some(now - Duration::hours(3)),
                    posted_raw: Some("3 hr ago".into()),
                    scraped_at: now - Duration::minutes(35),
                },
                triage_status: TriageStatus::Saved,
                is_matched: true,
                matched_profile_ids: vec![1],
                notification_state: NotificationState::Dispatched,
            },
            DesktopJob {
                id: 4,
                server_seq_id: Some(39),
                source: JobSource::Server,
                job: ScrapedJob {
                    platform: Platform::Kafiil,
                    external_id: "26920".into(),
                    title: "مطلوب مترجم محترف لترجمة ملف من العربية إلى الألمانية".into(),
                    description: "أبحث عن مترجم محترف لترجمة مستند تقني بدقة عالية مع الحفاظ على المصطلحات الرسمية والتنسيق الأصلي.".into(),
                    url: "https://kafiil.com/project/26920".into(),
                    budget_min: Some(25.0),
                    budget_max: Some(50.0),
                    currency: Some("USD".into()),
                    category: Some("Translation".into()),
                    skills: vec!["Translation".into(), "German".into()],
                    offers_count: Some(22),
                    posted_at: Some(now - Duration::days(2)),
                    posted_raw: Some("2 days ago".into()),
                    scraped_at: now - Duration::hours(4),
                },
                triage_status: TriageStatus::Dismissed,
                is_matched: false,
                matched_profile_ids: vec![],
                notification_state: NotificationState::NotMatched,
            },
        ];

        self.all_jobs_archive = demo_jobs.iter().map(|d| d.job.clone()).collect();
        self.jobs = demo_jobs;
        self.selected_job_id = Some(1);
        self.unread_matched_count = 2;
        self.last_synced_seq_id = 42;
        self.connection_state = ServerConnectionState::Connected {
            url: self.server_url_input.text.clone(),
            sse_live: true,
        };
        self.set_persistent_status(format!("Connected to {}", self.server_url_input.text));
        self.recompute_dry_run();

        self.server_health = Some(ServerHealthSnapshot {
            config: ServerConfig {
                window_start_eet: "09:00".into(),
                window_end_eet: "21:00".into(),
                global_paused: false,
                enabled_platforms: vec![Platform::Mostaql, Platform::Khamsat, Platform::Kafiil],
            },
            platforms: vec![
                PlatformHealth {
                    platform: Platform::Mostaql,
                    status: HealthStatus::Warning,
                    last_check_at: Some(now - Duration::seconds(42)),
                    last_success_at: None,
                    last_http_status: Some(202),
                    consecutive_http_failures: 3,
                    consecutive_zero_parses: 0,
                    backoff_until: Some(now + Duration::minutes(4)),
                    last_etag: None,
                    last_modified: None,
                    last_error: Some("AWS WAF challenge (HTTP 202 x-amzn-waf-action)".into()),
                    total_inserted: 18,
                },
                PlatformHealth {
                    platform: Platform::Khamsat,
                    status: HealthStatus::Backoff,
                    last_check_at: Some(now - Duration::seconds(28)),
                    last_success_at: Some(now - Duration::minutes(12)),
                    last_http_status: Some(202),
                    consecutive_http_failures: 1,
                    consecutive_zero_parses: 0,
                    backoff_until: Some(now + Duration::seconds(52)),
                    last_etag: None,
                    last_modified: None,
                    last_error: Some("AWS WAF challenge — cooling down 60s".into()),
                    total_inserted: 14,
                },
                PlatformHealth {
                    platform: Platform::Nafezly,
                    status: HealthStatus::Disabled,
                    last_check_at: Some(now - Duration::minutes(8)),
                    last_success_at: Some(now - Duration::minutes(9)),
                    last_http_status: Some(403),
                    consecutive_http_failures: 3,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: None,
                    last_modified: None,
                    last_error: Some("Paused on server (running on local desktop fallback)".into()),
                    total_inserted: 10,
                },
                PlatformHealth {
                    platform: Platform::Kafiil,
                    status: HealthStatus::Healthy,
                    last_check_at: Some(now - Duration::seconds(11)),
                    last_success_at: Some(now - Duration::seconds(11)),
                    last_http_status: Some(200),
                    consecutive_http_failures: 0,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: Some("\"k-89\"".into()),
                    last_modified: None,
                    last_error: None,
                    total_inserted: 31,
                },
            ],
            latest_seq_id: 42,
            total_jobs: 73,
            server_time: now,
        });

        self.local_fallbacks = vec![
            LocalFallbackEntry {
                platform: Platform::Mostaql,
                enabled: false,
                health: PlatformHealth::new(Platform::Mostaql),
            },
            LocalFallbackEntry {
                platform: Platform::Khamsat,
                enabled: false,
                health: PlatformHealth::new(Platform::Khamsat),
            },
            LocalFallbackEntry {
                platform: Platform::Nafezly,
                enabled: true,
                health: PlatformHealth {
                    platform: Platform::Nafezly,
                    status: HealthStatus::Healthy,
                    last_check_at: Some(now - Duration::seconds(19)),
                    last_success_at: Some(now - Duration::seconds(19)),
                    last_http_status: Some(200),
                    consecutive_http_failures: 0,
                    consecutive_zero_parses: 0,
                    backoff_until: None,
                    last_etag: Some("\"nf-4\"".into()),
                    last_modified: None,
                    last_error: None,
                    total_inserted: 6,
                },
            },
            LocalFallbackEntry {
                platform: Platform::Kafiil,
                enabled: false,
                health: PlatformHealth::new(Platform::Kafiil),
            },
        ];
    }

    pub fn reload_from_store(&mut self) {
        let Some(engine) = self.engine.clone() else {
            return;
        };
        if let Ok(jobs) = engine
            .store
            .list_jobs(self.inbox_filter, self.platform_filter, 500)
        {
            self.jobs = jobs;
            if self
                .selected_job_id
                .is_none_or(|id| !self.jobs.iter().any(|j| j.id == id))
            {
                self.selected_job_id = self.jobs.first().map(|j| j.id);
            }
        }
        if let Ok(archive) = engine.store.all_jobs_for_dry_run() {
            self.all_jobs_archive = archive;
        }
        if let Ok(count) = engine.store.unread_matched_count() {
            self.unread_matched_count = count;
        }
        if let Ok(sync) = engine.store.get_sync_state() {
            self.last_synced_seq_id = sync.last_synced_seq_id;
            self.alerts_paused = sync.alerts_paused;
            self.sidebar.set_open(!sync.sidebar_collapsed);
            self.last_persisted_sidebar_collapsed
                .store(sync.sidebar_collapsed, Ordering::Relaxed);
            if sync.server_base_url != self.synced_server_url
                && self.server_url_input.text == self.synced_server_url
            {
                self.server_url_input = TextEdit::new(&sync.server_base_url);
                self.synced_server_url = sync.server_base_url;
            }
        }
        if let Ok(profiles) = engine.store.list_filter_profiles() {
            self.profiles = profiles;
            if self.selected_profile_id.is_none()
                && let Some(first) = self.profiles.first()
            {
                self.selected_profile_id = Some(first.id);
                self.draft = ProfileDraft::from_profile(first);
            }
        }
        if let Ok(quiet) = engine.store.get_quiet_hours() {
            self.quiet_hours = quiet;
        }
        if let Ok(fallbacks) = engine.store.list_local_fallback() {
            self.local_fallbacks = fallbacks;
        }
        self.server_health = engine.cached_server_health();
        self.connection_state = engine.connection_state();
        if let Some((seq, msg)) = engine.latest_status_message()
            && seq != self.last_engine_status_seq
        {
            self.last_engine_status_seq = seq;
            self.base_status_message = msg.clone();
            if !self.has_active_transient_status() {
                self.status_message = msg;
            }
        }
        if let (ServerConnectionState::Connected { url, .. }, Some(snap)) =
            (&self.connection_state, &self.server_health)
            && self.synced_schedule_url.as_deref() != Some(url.as_str())
        {
            if self.server_start_input.text == self.last_synced_server_start {
                self.server_start_input = TextEdit::new(&snap.config.window_start_eet);
                self.last_synced_server_start = snap.config.window_start_eet.clone();
            }
            if self.server_end_input.text == self.last_synced_server_end {
                self.server_end_input = TextEdit::new(&snap.config.window_end_eet);
                self.last_synced_server_end = snap.config.window_end_eet.clone();
            }
            self.synced_schedule_url = Some(url.clone());
        }
        self.recompute_dry_run();
    }

    pub fn sync_sidebar_persistence(&self) {
        let collapsed = !self.sidebar.is_open();
        if self
            .last_persisted_sidebar_collapsed
            .swap(collapsed, Ordering::Relaxed)
            != collapsed
            && let Some(eng) = &self.engine
        {
            let _ = eng.store.set_sidebar_collapsed(collapsed);
        }
    }

    pub fn toggle_sidebar(&mut self) {
        self.sidebar.toggle();
        self.sync_sidebar_persistence();
    }

    pub fn recompute_dry_run(&mut self) {
        let profile = self.draft.to_profile();
        self.dry_run = dry_run_profile(&profile, &self.all_jobs_archive, 8);
    }

    pub fn visible_jobs(&self) -> Vec<&DesktopJob> {
        self.jobs
            .iter()
            .filter(|j| {
                let status_ok = match self.inbox_filter {
                    JobListFilter::All => true,
                    JobListFilter::Matched => j.is_matched,
                    JobListFilter::Unread => j.triage_status == TriageStatus::Unread,
                    JobListFilter::Saved => j.triage_status == TriageStatus::Saved,
                    JobListFilter::Applied => j.triage_status == TriageStatus::Applied,
                    JobListFilter::Dismissed => j.triage_status == TriageStatus::Dismissed,
                };
                let plat_ok = self.platform_filter.is_none_or(|p| j.job.platform == p);
                status_ok && plat_ok
            })
            .collect()
    }

    pub fn selected_job(&self) -> Option<&DesktopJob> {
        let id = self.selected_job_id?;
        self.jobs.iter().find(|j| j.id == id)
    }

    pub fn has_active_transient_status(&self) -> bool {
        matches!(
            self.status_timer,
            Some(StatusTimer::Arm | StatusTimer::Due(_))
        )
    }

    pub fn set_persistent_status(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.base_status_message = msg.clone();
        self.status_message = msg;
        self.status_timer = Some(StatusTimer::Cancel);
    }

    pub fn set_transient_status(&mut self, msg: impl Into<String>) {
        self.status_message = msg.into();
        self.status_timer = Some(StatusTimer::Arm);
    }

    pub fn set_transient_status_tx(&mut self, msg: impl Into<String>, tx: &mut Tx) {
        self.set_transient_status(msg);
        tx.request_poll();
    }

    /// Drives the auto-clear deadline for transient status-bar messages using Rune's replaceable
    /// [`WakeKey`] API (zero polling between state changes and expiry, zero duplicate message
    /// storage).
    pub fn sync_status_timer(&mut self, now: f64, tx: &mut Tx) -> bool {
        match self.status_timer {
            Some(StatusTimer::Arm) => {
                if now.is_finite() {
                    let due = now + STATUS_MESSAGE_TIMEOUT_SECS;
                    self.status_timer = Some(StatusTimer::Due(due));
                    tx.wake_at_key(STATUS_WAKE_KEY, due);
                }
                false
            }
            Some(StatusTimer::Cancel) => {
                self.status_timer = None;
                tx.cancel_wake(STATUS_WAKE_KEY);
                false
            }
            Some(StatusTimer::Due(due)) => {
                if now.is_finite() && now + 1e-3 >= due {
                    self.status_timer = None;
                    tx.cancel_wake(STATUS_WAKE_KEY);
                    if self.status_message != self.base_status_message {
                        self.status_message = self.base_status_message.clone();
                        return true;
                    }
                }
                false
            }
            None => false,
        }
    }

    pub fn set_triage(&mut self, job_id: i64, status: TriageStatus) {
        if let Some(job) = self.jobs.iter_mut().find(|j| j.id == job_id) {
            job.triage_status = status;
        }
        if let Some(engine) = &self.engine {
            let _ = engine.store.set_triage_status(job_id, status);
            engine.refresh_unread_badge();
            if let Ok(c) = engine.store.unread_matched_count() {
                self.unread_matched_count = c;
            }
        } else {
            self.unread_matched_count = self
                .jobs
                .iter()
                .filter(|j| j.is_matched && j.triage_status == TriageStatus::Unread)
                .count() as u32;
        }
        self.set_transient_status(format!("Marked job as {}", status.display_name()));
    }

    pub fn open_from_notification(&mut self, job_key: Option<&str>, view: Option<&str>) {
        if view == Some("settings") {
            self.active_view = ActiveView::Settings;
            return;
        }
        self.active_view = ActiveView::Inbox;
        self.inbox_filter = JobListFilter::All;
        self.platform_filter = None;
        self.reload_from_store();
        if let Some(key) = job_key
            && let Some(job) = self.jobs.iter().find(|j| j.job.composite_key() == key)
        {
            self.selected_job_id = Some(job.id);
        }
    }

    pub fn save_draft_profile(&mut self) {
        let profile = self.draft.to_profile();
        if let Some(engine) = &self.engine {
            if profile.id == 0 {
                match engine.store.create_filter_profile(&profile) {
                    Ok(saved) => {
                        self.selected_profile_id = Some(saved.id);
                        self.draft = ProfileDraft::from_profile(&saved);
                        self.set_transient_status(format!(
                            "Created filter profile \"{}\"",
                            saved.name
                        ));
                        self.reload_from_store();
                    }
                    Err(err) => self.set_transient_status(format!("Save failed: {err}")),
                }
            } else {
                match engine.store.update_filter_profile(&profile) {
                    Ok(()) => {
                        self.set_transient_status(format!(
                            "Updated filter profile \"{}\"",
                            profile.name
                        ));
                        self.reload_from_store();
                    }
                    Err(err) => self.set_transient_status(format!("Update failed: {err}")),
                }
            }
        } else {
            if profile.id == 0 {
                let next_id = self.profiles.iter().map(|p| p.id).max().unwrap_or(0) + 1;
                let mut saved = profile;
                saved.id = next_id;
                self.selected_profile_id = Some(next_id);
                self.draft = ProfileDraft::from_profile(&saved);
                self.profiles.push(saved);
                self.set_transient_status("Created filter profile");
            } else if let Some(slot) = self.profiles.iter_mut().find(|p| p.id == profile.id) {
                *slot = profile;
                self.set_transient_status("Updated filter profile");
            }
            self.recompute_dry_run();
        }
    }

    pub fn delete_selected_profile(&mut self) {
        let Some(id) = self.selected_profile_id else {
            return;
        };
        if let Some(engine) = &self.engine {
            let _ = engine.store.delete_filter_profile(id);
            self.selected_profile_id = None;
            self.reload_from_store();
        } else {
            self.profiles.retain(|p| p.id != id);
            self.selected_profile_id = self.profiles.first().map(|p| p.id);
            if let Some(first) = self.profiles.first() {
                self.draft = ProfileDraft::from_profile(first);
            } else {
                self.draft = ProfileDraft::from_profile(&FilterProfile::default());
            }
        }
        self.recompute_dry_run();
        self.set_transient_status("Deleted filter profile");
    }

    pub fn save_quiet_hours(&mut self) {
        let start = self.quiet_start_input.text.trim().to_string();
        let end = self.quiet_end_input.text.trim().to_string();
        if let Err(err) = validate_hhmm_pair(&start, &end) {
            self.set_transient_status(err.to_string());
            return;
        }
        self.quiet_hours.start_eet = start;
        self.quiet_hours.end_eet = end;
        if let Some(engine) = &self.engine {
            let _ = engine.store.update_quiet_hours(&self.quiet_hours);
        }
        self.set_transient_status(format!(
            "Saved Quiet Hours ({}–{} EET)",
            self.quiet_hours.start_eet, self.quiet_hours.end_eet
        ));
    }

    pub fn save_server_url(&mut self) {
        let raw = self.server_url_input.text.clone();
        let url = match validate_server_url(&raw) {
            Ok(valid) => valid,
            Err(err) => {
                self.server_url_error = Some(err.clone());
                self.set_transient_status(err);
                return;
            }
        };
        self.server_url_error = None;
        self.server_url_input = TextEdit::new(&url);
        self.synced_server_url = url.clone();
        self.synced_schedule_url = None;
        self.server_health = None;
        self.connection_state = ServerConnectionState::Connecting { url: url.clone() };
        self.set_persistent_status(format!("Connecting to {url}…"));
        if let Some(engine) = &self.engine {
            let (generation, validated_url) = match engine.set_server_url(&url) {
                Ok(pair) => pair,
                Err(err) => {
                    self.server_url_error = Some(err.clone());
                    self.connection_state = ServerConnectionState::Error {
                        url,
                        message: err.clone(),
                    };
                    self.set_transient_status(err);
                    return;
                }
            };
            if !engine.has_sse_subscriber()
                && let Some(rt) = &self.tokio_handle
            {
                let eng = engine.clone();
                rt.spawn(async move {
                    eng.connect_for_generation(generation, validated_url).await;
                });
            }
        }
    }

    pub fn retry_server_connect(&mut self) {
        self.server_url_error = None;
        let target = match &self.connection_state {
            ServerConnectionState::Error { url, .. } if !url.is_empty() => url.clone(),
            _ => self.server_url_input.text.clone(),
        };
        let url = match validate_server_url(&target) {
            Ok(valid) => valid,
            Err(err) => {
                self.server_url_error = Some(err.clone());
                self.set_transient_status(err);
                return;
            }
        };
        self.synced_schedule_url = None;
        self.server_health = None;
        self.connection_state = ServerConnectionState::Connecting { url: url.clone() };
        self.set_persistent_status(format!("Connecting to {url}…"));
        if let Some(engine) = &self.engine {
            match engine.set_server_url(&url) {
                Ok((generation, validated_url)) => {
                    if !engine.has_sse_subscriber()
                        && let Some(rt) = &self.tokio_handle
                    {
                        let eng = engine.clone();
                        rt.spawn(async move {
                            eng.connect_for_generation(generation, validated_url).await;
                        });
                    }
                }
                Err(err) => {
                    self.connection_state = ServerConnectionState::Error {
                        url,
                        message: err.clone(),
                    };
                    self.set_transient_status(err);
                }
            }
        }
    }

    pub fn save_server_schedule(&mut self) {
        let start = self.server_start_input.text.trim().to_string();
        let end = self.server_end_input.text.trim().to_string();
        if let Err(err) = validate_hhmm_pair(&start, &end) {
            self.set_transient_status(err.to_string());
            return;
        }
        self.last_synced_server_start = start.clone();
        self.last_synced_server_end = end.clone();
        if let Some(snap) = self.server_health.as_mut() {
            snap.config.window_start_eet = start.clone();
            snap.config.window_end_eet = end.clone();
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            let s = start.clone();
            let e = end.clone();
            rt.spawn(async move {
                let _ = eng.update_server_schedule(&s, &e).await;
            });
        }
        self.set_transient_status(format!("Updated server scrape window to {start}–{end} EET"));
    }

    pub fn toggle_server_pause(&mut self) {
        let next = !self
            .server_health
            .as_ref()
            .is_some_and(|h| h.config.global_paused);
        if let Some(snap) = self.server_health.as_mut() {
            snap.config.global_paused = next;
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_server_paused(next).await;
            });
        }
        self.set_transient_status(if next {
            "Paused remote server scraping"
        } else {
            "Resumed remote server scraping"
        });
    }

    pub fn toggle_local_fallback(&mut self, platform: Platform) {
        let next = self
            .local_fallbacks
            .iter()
            .find(|e| e.platform == platform)
            .map(|e| !e.enabled)
            .unwrap_or(true);
        if let Some(entry) = self
            .local_fallbacks
            .iter_mut()
            .find(|e| e.platform == platform)
        {
            entry.enabled = next;
        }
        if let (Some(engine), Some(rt)) = (&self.engine, &self.tokio_handle) {
            let eng = engine.clone();
            rt.spawn(async move {
                let _ = eng.set_platform_local_fallback(platform, next).await;
                if next {
                    let _ = eng.poll_local_fallback_once(platform).await;
                }
            });
        }
        self.set_transient_status(if next {
            format!(
                "{} switched to local residential-IP scraping",
                platform.display_name()
            )
        } else {
            format!(
                "{} restored to remote Azure server scraping",
                platform.display_name()
            )
        });
    }
}
