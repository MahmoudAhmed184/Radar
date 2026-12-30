use chrono::{TimeZone, Utc};
use radar_core::{
    AuthFetchStatus, BrowserFallback, PersonaFields, PersonaLanguage, Platform, ProposalStatus,
    ProposalSyncAuthStatus, SystemClock, WreqTransport,
};
use radar_desktop::bridge::AuthFetchDispatchResult;
use radar_desktop::profile_detect::detect_connected_account_defaults;
use radar_desktop::proposal_sync::{
    AuthFetchFuture, AuthFetchPort, sync_khamsat_proposals, sync_mostaql_proposals,
    sync_nafezly_proposals,
};
use radar_desktop::ui::handle_shortcut_key;
use radar_desktop::ui::state::{AppState, SettingsTab};
use radar_desktop::ui::{poll, view};
use radar_desktop::{DesktopEngine, RuneNotificationTraySink};
use radar_storage::DesktopStore;
use rune::{Env, Key, KeyEvent, Mods, Runtime};
use std::collections::HashMap;
use std::fs;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use tempfile::tempdir;

fn read_fixture(rel: &str) -> String {
    let path = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .join("fixtures")
        .join(rel);
    fs::read_to_string(path).expect("fixture exists")
}

#[derive(Clone)]
struct RecordingAuthFetchPort {
    responses: Arc<HashMap<String, AuthFetchDispatchResult>>,
    requests: Arc<Mutex<Vec<String>>>,
}

impl RecordingAuthFetchPort {
    fn new(responses: HashMap<String, AuthFetchDispatchResult>) -> Self {
        Self {
            responses: Arc::new(responses),
            requests: Arc::new(Mutex::new(Vec::new())),
        }
    }

    fn requested_urls(&self) -> Vec<String> {
        self.requests.lock().unwrap().clone()
    }
}

impl AuthFetchPort for RecordingAuthFetchPort {
    fn is_connected(&self) -> bool {
        true
    }

    fn auth_fetch<'a>(
        &'a self,
        request_id: &'a str,
        _platform: Platform,
        url: &'a str,
    ) -> AuthFetchFuture<'a> {
        self.requests.lock().unwrap().push(url.to_string());
        let res =
            self.responses
                .get(url)
                .cloned()
                .unwrap_or_else(|| AuthFetchDispatchResult::Response {
                    request_id: request_id.into(),
                    status: AuthFetchStatus::Error,
                    http_status: Some(404),
                    content_type: Some("text/plain".into()),
                    final_url: Some(url.into()),
                    body: Some("not mocked".into()),
                    login_detected: false,
                    challenge_detected: false,
                    retry_after_ms: None,
                    error: Some(format!("unmocked url: {url}")),
                });
        Box::pin(async move { res })
    }
}

fn ok_res(url: &str, ct: &str, body: String) -> AuthFetchDispatchResult {
    AuthFetchDispatchResult::Response {
        request_id: "req".into(),
        status: AuthFetchStatus::Ok,
        http_status: Some(200),
        content_type: Some(ct.into()),
        final_url: Some(url.into()),
        body: Some(body),
        login_detected: false,
        challenge_detected: false,
        retry_after_ms: None,
        error: None,
    }
}

fn auth_expired_res(url: &str) -> AuthFetchDispatchResult {
    AuthFetchDispatchResult::Response {
        request_id: "req".into(),
        status: AuthFetchStatus::LoginRequired,
        http_status: Some(302),
        content_type: None,
        final_url: Some(url.into()),
        body: None,
        login_detected: true,
        challenge_detected: false,
        retry_after_ms: None,
        error: Some("Sign in required".into()),
    }
}

fn make_rt() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap()
}

fn make_engine(store: DesktopStore) -> DesktopEngine {
    let transport = Arc::new(
        WreqTransport::chrome_default()
            .unwrap()
            .with_browser_fallback(BrowserFallback::from_env()),
    );
    let sink = Arc::new(RuneNotificationTraySink::new(Arc::new(Mutex::new(None))));
    DesktopEngine::new(store, transport, Arc::new(SystemClock), sink)
}

fn has_elem(rt: &Runtime<AppState>, key: &str) -> bool {
    rt.elements()
        .iter()
        .any(|e| !e.exiting && e.key.as_deref() == Some(key))
}

fn tap(rt: &mut Runtime<AppState>, key: &str) {
    let (x, y) = rt
        .find(key)
        .unwrap_or_else(|| panic!("missing element with key '{key}'"));
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn mostaql_sync_queries_processing_endpoint_when_homepage_omits_active_count() {
    let rt = make_rt();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();

    // Case 1: homepage has available bids (8) but omits processing count; JSON returns count=2.
    let mut map = HashMap::new();
    map.insert(
        "https://mostaql.com/dashboard/bids?page=1".into(),
        ok_res(
            "https://mostaql.com/dashboard/bids?page=1",
            "application/json",
            r#"{"count":0,"collection":[]}"#.into(),
        ),
    );
    map.insert(
        "https://mostaql.com/".into(),
        ok_res(
            "https://mostaql.com/",
            "text/html",
            read_fixture("mostaql_homepage_quota.html"),
        ),
    );
    map.insert(
        "https://mostaql.com/dashboard/bids?status=processing".into(),
        ok_res(
            "https://mostaql.com/dashboard/bids?status=processing",
            "application/json",
            r#"{"count":2,"collection":[]}"#.into(),
        ),
    );
    let port = RecordingAuthFetchPort::new(map);
    let res = rt
        .block_on(sync_mostaql_proposals(&port, &store, now))
        .expect("sync ok");
    assert_eq!(res.sync_state.available_bids, Some(8));
    assert_eq!(res.sync_state.active_projects_count, Some(2));
    assert!(
        port.requested_urls()
            .contains(&"https://mostaql.com/dashboard/bids?status=processing".to_string())
    );

    // Case 2: homepage lacks `.text-alpha` completely; HTML processing page still sets active count = 0.
    let mut map2 = HashMap::new();
    map2.insert(
        "https://mostaql.com/dashboard/bids?page=1".into(),
        ok_res(
            "https://mostaql.com/dashboard/bids?page=1",
            "application/json",
            r#"{"count":0,"collection":[]}"#.into(),
        ),
    );
    map2.insert(
        "https://mostaql.com/".into(),
        ok_res(
            "https://mostaql.com/",
            "text/html",
            "<html><body>logged in dashboard</body></html>".into(),
        ),
    );
    map2.insert(
        "https://mostaql.com/dashboard/bids?status=processing".into(),
        ok_res(
            "https://mostaql.com/dashboard/bids?status=processing",
            "text/html",
            read_fixture("mostaql/dashboard_bids_processing.html"),
        ),
    );
    let port2 = RecordingAuthFetchPort::new(map2);
    let res2 = rt
        .block_on(sync_mostaql_proposals(&port2, &store, now))
        .expect("sync ok");
    assert_eq!(res2.sync_state.active_projects_count, Some(0));
    assert!(res2.sync_state.quota_warning.is_some());
}

#[test]
fn nafezly_sync_cross_checks_deals_list_and_skips_buyer_only_my_projects() {
    let rt = make_rt();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();

    let deals_html = r#"
    <main id="main-content">
      <div class="card" data-offer-id="55501">
        <a href="https://nafezly.com/project/90010-rust-api">Build Rust API</a>
        <span class="badge">تحت التنفيذ</span>
        <span>$300</span>
        <span>مدة التنفيذ 7 أيام</span>
      </div>
      <div class="card">
        <a href="https://nafezly.com/deals/list?self=0&type=project">Buyer deal</a>
        <a href="https://nafezly.com/project/90099-buyer">Posted by me</a>
        <span class="badge">تحت التنفيذ</span>
      </div>
    </main>
    "#;

    let mut map = HashMap::new();
    map.insert(
        "https://nafezly.com/".into(),
        ok_res(
            "https://nafezly.com/",
            "text/html",
            read_fixture("nafezly/dashboard.html"),
        ),
    );
    map.insert(
        "https://nafezly.com/deals/list?self=2&type=all".into(),
        ok_res(
            "https://nafezly.com/deals/list?self=2&type=all",
            "text/html",
            deals_html.into(),
        ),
    );
    let port = RecordingAuthFetchPort::new(map);
    let res = rt
        .block_on(sync_nafezly_proposals(&port, &store, now))
        .expect("nafezly sync ok");
    let urls = port.requested_urls();
    assert!(urls.contains(&"https://nafezly.com/deals/list?self=2&type=all".to_string()));
    assert!(!urls.iter().any(|u| u.contains("/my/projects/all")));
    assert_eq!(res.ingest.inserted, 1);
    assert_eq!(res.sync_state.active_projects_count, Some(1));
    let props = store.list_proposals(true).unwrap();
    assert_eq!(props.len(), 1);
    assert_eq!(props[0].external_job_id.as_deref(), Some("90010"));
    assert_eq!(props[0].status, ProposalStatus::InProgress);
}

#[test]
fn khamsat_sync_discovers_off_radar_request_from_notifications() {
    let rt = make_rt();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();

    let req_html = read_fixture("khamsat_request_proposals.html");
    let notif_html = r#"
    <ul id="notifications">
      <li class="notif-row">
        <p class="notif-text">تمت إضافة رد على عرضك في: <a href="https://khamsat.com/requests/612776-logo-design">طلب تصميم شعار</a></p>
      </li>
    </ul>
    "#;

    let mut map = HashMap::new();
    map.insert(
        "https://khamsat.com/requests".into(),
        ok_res(
            "https://khamsat.com/requests",
            "text/html",
            req_html.clone(),
        ),
    );
    map.insert(
        "https://khamsat.com/notifications".into(),
        ok_res(
            "https://khamsat.com/notifications",
            "text/html",
            notif_html.into(),
        ),
    );
    map.insert(
        "https://khamsat.com/requests/612776-logo-design".into(),
        ok_res(
            "https://khamsat.com/requests/612776-logo-design",
            "text/html",
            req_html,
        ),
    );
    let port = RecordingAuthFetchPort::new(map);
    let res = rt
        .block_on(sync_khamsat_proposals(&port, &store, now))
        .expect("khamsat sync ok");
    assert_eq!(res.sync_state.auth_status, ProposalSyncAuthStatus::Ok);
    assert_eq!(res.ingest.inserted, 1);
    let props = store.list_proposals(true).unwrap();
    assert_eq!(props[0].platform, Platform::Khamsat);
    assert_eq!(props[0].external_job_id.as_deref(), Some("612776"));
    assert!(
        port.requested_urls()
            .contains(&"https://khamsat.com/notifications".to_string())
    );
}

#[test]
fn detect_connected_account_defaults_aggregates_all_platforms_and_tolerates_partial_expiry() {
    let rt = make_rt();
    let now = Utc.with_ymd_and_hms(2026, 12, 29, 12, 0, 0).unwrap();
    let mut map = HashMap::new();
    map.insert(
        "https://mostaql.com/".into(),
        ok_res(
            "https://mostaql.com/",
            "text/html",
            read_fixture("mostaql/dashboard.html"),
        ),
    );
    map.insert(
        "https://mostaql.com/u/sample_user".into(),
        ok_res(
            "https://mostaql.com/u/sample_user",
            "text/html",
            read_fixture("mostaql/own_profile.html"),
        ),
    );
    map.insert(
        "https://mostaql.com/u/sample_user/portfolio".into(),
        ok_res(
            "https://mostaql.com/u/sample_user/portfolio",
            "text/html",
            read_fixture("mostaql/own_portfolio.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/requests".into(),
        ok_res(
            "https://khamsat.com/requests",
            "text/html",
            read_fixture("khamsat/own_profile.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/user/sample_user".into(),
        ok_res(
            "https://khamsat.com/user/sample_user",
            "text/html",
            read_fixture("khamsat/own_profile.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/user/sample_user/services".into(),
        ok_res(
            "https://khamsat.com/user/sample_user/services",
            "text/html",
            read_fixture("khamsat/own_services.html"),
        ),
    );
    map.insert(
        "https://nafezly.com/".into(),
        ok_res(
            "https://nafezly.com/",
            "text/html",
            read_fixture("nafezly/dashboard.html"),
        ),
    );
    map.insert(
        "https://nafezly.com/u/sample_user".into(),
        ok_res(
            "https://nafezly.com/u/sample_user",
            "text/html",
            read_fixture("nafezly/own_profile.html"),
        ),
    );
    map.insert(
        "https://nafezly.com/u/sample_user/portfolio".into(),
        ok_res(
            "https://nafezly.com/u/sample_user/portfolio",
            "text/html",
            read_fixture("nafezly/own_portfolio.html"),
        ),
    );
    map.insert(
        "https://kafiil.com/project/my-bids".into(),
        auth_expired_res("https://kafiil.com/project/my-bids"),
    );

    let port = Arc::new(RecordingAuthFetchPort::new(map));
    let detected = rt.block_on(detect_connected_account_defaults(
        port,
        Platform::ALL.to_vec(),
        now,
    ));

    assert_eq!(detected.handles.len(), 3);
    assert_eq!(
        detected.handles.get(&Platform::Mostaql).map(String::as_str),
        Some("sample_user")
    );
    assert_eq!(
        detected.handles.get(&Platform::Khamsat).map(String::as_str),
        Some("sample_user")
    );
    assert_eq!(
        detected.handles.get(&Platform::Nafezly).map(String::as_str),
        Some("sample_user")
    );
    assert_eq!(detected.errors.len(), 1);
    assert_eq!(detected.errors[0].0, Platform::Kafiil);
    assert!(detected.target_skills.iter().any(|s| s == "MySQL"));
    assert!(detected.target_skills.iter().any(|s| s == "SQLite"));
    assert_eq!(
        detected.khamsat_categories,
        vec![
            "برمجة وتطوير".to_string(),
            "ذكاء اصطناعي وتعلم الآلة".to_string()
        ]
    );
    assert!(detected.bio_seed.is_some());
    assert!(detected.portfolio_seed.is_some());
}

#[test]
fn detect_ui_buttons_confirmation_flow_and_non_overwrite_guards() {
    let rt_tokio = make_rt();
    let dir = tempdir().unwrap();
    let store = DesktopStore::open(dir.path().join("desktop.db")).unwrap();
    let engine = make_engine(store.clone());

    // Pre-seed a manual skill and an edited persona experience to test non-overwrite guards.
    let mut fp = store.get_freelancer_profile().unwrap();
    fp.target_skills = vec!["Rust".to_string(), "MySQL".to_string()];
    fp.preferred_languages = vec!["ar".to_string()];
    store.save_freelancer_profile(&fp, Utc::now()).unwrap();

    let existing_default = store.list_personas().unwrap().remove(0);
    store
        .update_persona(
            &existing_default.id,
            &PersonaFields {
                name: existing_default.name.clone(),
                experience: "Manual custom experience".into(),
                portfolio: String::new(),
                tone: "Concise".into(),
                language: PersonaLanguage::Ar,
                is_default: true,
            },
        )
        .unwrap();

    let mut map = HashMap::new();
    map.insert(
        "https://mostaql.com/".into(),
        ok_res(
            "https://mostaql.com/",
            "text/html",
            read_fixture("mostaql/dashboard.html"),
        ),
    );
    map.insert(
        "https://mostaql.com/u/sample_user".into(),
        ok_res(
            "https://mostaql.com/u/sample_user",
            "text/html",
            read_fixture("mostaql/own_profile.html"),
        ),
    );
    map.insert(
        "https://mostaql.com/u/sample_user/portfolio".into(),
        ok_res(
            "https://mostaql.com/u/sample_user/portfolio",
            "text/html",
            read_fixture("mostaql/own_portfolio.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/requests".into(),
        ok_res(
            "https://khamsat.com/requests",
            "text/html",
            read_fixture("khamsat/own_profile.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/user/sample_user".into(),
        ok_res(
            "https://khamsat.com/user/sample_user",
            "text/html",
            read_fixture("khamsat/own_profile.html"),
        ),
    );
    map.insert(
        "https://khamsat.com/user/sample_user/services".into(),
        ok_res(
            "https://khamsat.com/user/sample_user/services",
            "text/html",
            read_fixture("khamsat/own_services.html"),
        ),
    );
    let port = Arc::new(RecordingAuthFetchPort::new(map));

    let mut state = AppState::empty();
    state.engine = Some(engine);
    state.tokio_handle = Some(rt_tokio.handle().clone());
    state.auth_fetch_port = Some(port);
    state.reload_scoring_from_store();
    state.reload_ai_from_store();
    state.open_settings(SettingsTab::Profile);

    assert!(SettingsTab::Profile.matches_search("detect"));
    assert!(!SettingsTab::Drafting.matches_search("detect"));
    assert!(!SettingsTab::Prefill.matches_search("detect"));

    let env = Env {
        system_dark: true,
        scale: 1.0,
    };
    let mut rt = Runtime::new(state, view, (1280.0, 820.0), env);
    rt.poll = Some(poll);
    rt.frame(0.0);

    assert!(has_elem(&rt, "detect-profile-btn"));
    rt.update(|st, _| st.request_switch_settings_tab(SettingsTab::Drafting));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "detect-profile-drafting-btn"));
    rt.update(|st, _| st.request_switch_settings_tab(SettingsTab::Prefill));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    assert!(!has_elem(&rt, "detect-profile-prefill-btn"));

    // Return to Profile, trigger detection from Connected accounts, and wait for completion.
    rt.update(|st, _| st.request_switch_settings_tab(SettingsTab::Profile));
    for _ in 0..3 {
        rt.frame(1.0 / 60.0);
    }
    // Note: `tap` advances 4 frames, so the mocked in-memory fetch may finish before `tap` returns.
    tap(&mut rt, "detect-profile-btn");
    assert!(
        rt.state.profile_detect_in_flight || rt.state.profile_detect_dialog.is_some(),
        "expected detection in flight or dialog open; toasts={:?}",
        rt.state
            .toasts
            .entries()
            .iter()
            .map(|t| t.options.message.as_str())
            .collect::<Vec<_>>()
    );
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        rt.frame(0.02);
        if rt.state.profile_detect_dialog.is_some() {
            break;
        }
    }
    let dlg = rt
        .state
        .profile_detect_dialog
        .as_ref()
        .expect("review dialog opened");
    // Manual Rust + MySQL are preserved, MySQL is NOT duplicated as a new skill.
    assert!(
        !dlg.new_skills
            .iter()
            .any(|s| s.eq_ignore_ascii_case("mysql"))
    );
    assert!(dlg.new_skills.iter().any(|s| s == "NestJS"));
    assert!(dlg.apply_skills);
    assert!(dlg.apply_khamsat_categories);
    // Existing experience MUST NOT be pre-checked for overwrite!
    assert!(dlg.existing_experience_non_empty);
    assert!(!dlg.apply_bio);
    // Empty portfolio IS pre-checked for seeding!
    assert!(!dlg.existing_portfolio_non_empty);
    assert!(dlg.apply_portfolio);

    // Escape dismisses dialog without mutating store.
    // Route through `rt.update` so Rune marks the view tree dirty and removes the dialog layer.
    let mut handled = false;
    rt.update(|st, _| {
        handled = handle_shortcut_key(
            st,
            &KeyEvent {
                key: Key::Escape,
                mods: Mods::default(),
            },
        );
    });
    assert!(handled);
    for _ in 0..4 {
        rt.frame(1.0 / 60.0);
    }
    assert!(rt.state.profile_detect_dialog.is_none());
    assert!(!has_elem(&rt, "profile-detect-dialog"));
    assert_eq!(
        store.get_freelancer_profile().unwrap().target_skills,
        vec!["Rust", "MySQL"]
    );

    // Re-open by re-triggering, then apply selected and verify non-destructive merge.
    tap(&mut rt, "detect-profile-btn");
    for _ in 0..100 {
        std::thread::sleep(std::time::Duration::from_millis(20));
        rt.frame(0.02);
        if rt.state.profile_detect_dialog.is_some() {
            break;
        }
    }
    assert!(
        rt.state.profile_detect_dialog.is_some(),
        "expected review dialog to reopen after tapping detect-profile-btn"
    );
    tap(&mut rt, "profile-detect-apply-btn");
    assert!(rt.state.profile_detect_dialog.is_none());

    let saved_fp = store.get_freelancer_profile().unwrap();
    let toasts: Vec<_> = rt
        .state
        .toasts
        .entries()
        .iter()
        .map(|t| t.options.message.as_str())
        .collect();
    assert!(
        saved_fp.target_skills.contains(&"Rust".to_string()),
        "skills={:?} toasts={toasts:?}",
        saved_fp.target_skills
    );
    assert!(
        saved_fp.target_skills.contains(&"MySQL".to_string()),
        "skills={:?} toasts={toasts:?}",
        saved_fp.target_skills
    );
    assert!(
        saved_fp.target_skills.contains(&"NestJS".to_string()),
        "skills={:?} toasts={toasts:?}",
        saved_fp.target_skills
    );
    assert_eq!(
        saved_fp.khamsat_categories,
        vec!["برمجة وتطوير", "ذكاء اصطناعي وتعلم الآلة"]
    );

    let saved_persona = store.list_personas().unwrap().remove(0);
    // Manual experience untouched!
    assert_eq!(saved_persona.experience, "Manual custom experience");
    // Empty portfolio seeded!
    assert!(saved_persona.portfolio.contains("Landing Page"));
    assert!(saved_persona.portfolio.contains("sample-qa-platform"));
}
