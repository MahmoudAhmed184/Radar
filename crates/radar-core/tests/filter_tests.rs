use chrono::Utc;
use radar_core::{
    FilterProfile, KeywordMode, Platform, ScrapedJob, dry_run_profile, evaluate_profile,
    evaluate_profiles, normalize_text, parse_budget, parse_offers_count,
};

fn sample_job(
    platform: Platform,
    external_id: &str,
    title: &str,
    description: &str,
    budget: Option<(f64, f64)>,
    skills: &[&str],
    offers_count: Option<u32>,
) -> ScrapedJob {
    ScrapedJob {
        platform,
        external_id: external_id.to_string(),
        title: title.to_string(),
        description: description.to_string(),
        url: format!("https://{}.com/p/{external_id}", platform.as_str()),
        budget_min: budget.map(|b| b.0),
        budget_max: budget.map(|b| b.1),
        currency: budget.map(|_| "USD".to_string()),
        category: Some("برمجة وتطوير".to_string()),
        skills: skills.iter().map(|s| s.to_string()).collect(),
        offers_count,
        posted_at: None,
        posted_raw: None,
        scraped_at: Utc::now(),
    }
}

#[test]
fn arabic_and_english_text_normalization_unifies_variants() {
    assert_eq!(
        normalize_text("  إِضَافَةُ   مُتَصَفِّحٍ لِمُتَابَعَةِ   المشروع  "),
        "اضافه متصفح لمتابعه المشروع"
    );
    assert_eq!(
        normalize_text("أحمد  إبراهيم   آدم   على   مستشفى"),
        "احمد ابراهيم ادم علي مستشفي"
    );
    assert_eq!(normalize_text("مسؤولُ هيئةِ"), "مسوول هييه");
    assert_eq!(
        normalize_text("Rust   AND\tTypeScript\n١٢٣"),
        "rust and typescript 123"
    );
}

#[test]
fn budget_and_offers_parsers_handle_arabic_and_western_formats() {
    assert_eq!(
        parse_budget("$25 - $50"),
        (Some(25.0), Some(50.0), Some("USD".into()))
    );
    assert_eq!(
        parse_budget("$50.00"),
        (Some(50.0), Some(50.0), Some("USD".into()))
    );
    assert_eq!(
        parse_budget("10 - 25 $"),
        (Some(10.0), Some(25.0), Some("USD".into()))
    );
    assert_eq!(
        parse_budget("٢٥٠ - ٥٠٠ دولار"),
        (Some(250.0), Some(500.0), Some("USD".into()))
    );
    assert_eq!(parse_budget("غير محدد"), (None, None, None));

    assert_eq!(parse_offers_count("93 عروض"), Some(93));
    assert_eq!(parse_offers_count("70 تعليقًا"), Some(70));
    assert_eq!(parse_offers_count("عرض واحد"), Some(1));
    assert_eq!(parse_offers_count("عرضان"), Some(2));
    assert_eq!(parse_offers_count("أضف أول عرض"), Some(0));
    assert_eq!(parse_offers_count("٣ عروض"), Some(3));
}

#[test]
fn filter_profile_supports_any_all_excludes_arabic_variants_and_tags() {
    let job = sample_job(
        Platform::Mostaql,
        "1",
        "إضافة كروم لتطوير واجهة Rust",
        "مطلوب مبرمج محترف لبناء إضافة متصفح باستخدام TypeScript و Rust.",
        Some((300.0, 600.0)),
        &["Rust", "TypeScript"],
        Some(5),
    );

    let mut profile = FilterProfile {
        id: 10,
        name: "Rust / TS".into(),
        enabled: true,
        platforms: vec![Platform::Mostaql, Platform::Nafezly],
        // Uses normalized-variant spelling ("اضافه" vs "إضافة") and different casing ("rust").
        include_keywords: vec!["اضافه".into(), "rust".into()],
        include_mode: KeywordMode::All,
        exclude_keywords: vec!["wordpress".into()],
        tags: vec!["typescript".into()],
        min_budget: Some(250.0),
        max_budget: Some(1000.0),
        allow_missing_budget: false,
        max_offers: Some(10),
    };
    assert!(evaluate_profile(&job, &profile));

    // Exclude keyword disqualifies.
    profile.exclude_keywords = vec!["مبرمج".into()];
    assert!(!evaluate_profile(&job, &profile));
    profile.exclude_keywords.clear();

    // ALL mode fails when one keyword is missing; ANY mode succeeds.
    profile.include_keywords = vec!["rust".into(), "flutter".into()];
    profile.include_mode = KeywordMode::All;
    assert!(!evaluate_profile(&job, &profile));
    profile.include_mode = KeywordMode::Any;
    assert!(evaluate_profile(&job, &profile));

    // Max offers gate.
    profile.max_offers = Some(4);
    assert!(!evaluate_profile(&job, &profile));
}

#[test]
fn budget_filter_respects_allow_missing_budget_for_khamsat() {
    let khamsat_job = sample_job(
        Platform::Khamsat,
        "777",
        "مطلوب مراجعة SQL لقاعدة بيانات",
        "تحسين استعلامات Postgres.",
        None,
        &[],
        Some(4),
    );

    let mut profile = FilterProfile {
        id: 2,
        name: "SQL Budget".into(),
        enabled: true,
        platforms: vec![Platform::Khamsat],
        include_keywords: vec!["sql".into()],
        include_mode: KeywordMode::Any,
        exclude_keywords: vec![],
        tags: vec![],
        min_budget: Some(100.0),
        max_budget: None,
        allow_missing_budget: true,
        max_offers: None,
    };

    assert!(evaluate_profile(&khamsat_job, &profile));
    profile.allow_missing_budget = false;
    assert!(!evaluate_profile(&khamsat_job, &profile));
}

#[test]
fn multi_profile_or_composition_and_dry_run_ignore_disabled_draft() {
    let j1 = sample_job(
        Platform::Mostaql,
        "1",
        "Rust CLI",
        "backend tool",
        Some((200.0, 400.0)),
        &["Rust"],
        Some(2),
    );
    let j2 = sample_job(
        Platform::Nafezly,
        "2",
        "Logo Design",
        "vector branding",
        Some((50.0, 100.0)),
        &["Design"],
        Some(12),
    );
    let j3 = sample_job(
        Platform::Kafiil,
        "3",
        "React Dashboard",
        "frontend analytics",
        Some((400.0, 800.0)),
        &["React"],
        Some(3),
    );

    let p_rust = FilterProfile {
        id: 1,
        name: "Rust".into(),
        enabled: true,
        include_keywords: vec!["rust".into()],
        ..FilterProfile::default()
    };
    let p_disabled_react = FilterProfile {
        id: 2,
        name: "React Draft".into(),
        enabled: false,
        include_keywords: vec!["react".into()],
        ..FilterProfile::default()
    };

    assert_eq!(
        evaluate_profiles(&j1, &[p_rust.clone(), p_disabled_react.clone()]),
        vec![1]
    );
    assert!(evaluate_profiles(&j2, &[p_rust.clone(), p_disabled_react.clone()]).is_empty());
    // Disabled profile does not match live evaluation...
    assert!(evaluate_profiles(&j3, &[p_rust, p_disabled_react.clone()]).is_empty());

    // ...yet dry-run evaluates the draft profile cleanly without altering state.
    let report = dry_run_profile(&p_disabled_react, &[j1, j2, j3], 5);
    assert_eq!(report.total_evaluated, 3);
    assert_eq!(report.matched_count, 1);
    assert_eq!(report.samples[0].external_id, "3");
}
