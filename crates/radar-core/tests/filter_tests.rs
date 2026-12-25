use chrono::Utc;
use radar_core::{
    FilterProfile, JobCategory, KeywordMode, Platform, ProjectType, ProjectTypeFilter, ScrapedJob,
    dry_run_profile, evaluate_profile, evaluate_profiles, map_job_categories, normalize_text,
    parse_budget, parse_budget_details, parse_duration_days, parse_offers_count,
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
        budget_raw: budget.map(|(lo, hi)| format!("${lo} - ${hi}")),
        category: Some("برمجة وتطوير".to_string()),
        skills: skills.iter().map(|s| s.to_string()).collect(),
        offers_count,
        project_type: None,
        renew_every: None,
        renew_raw: None,
        duration_raw: None,
        duration_days: None,
        project_status: None,
        client_metrics_json: None,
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
        categories: Vec::new(),
        allow_missing_category: false,
        project_type_filter: ProjectTypeFilter::All,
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
        categories: Vec::new(),
        allow_missing_category: false,
        project_type_filter: ProjectTypeFilter::All,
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

#[test]
fn job_category_serde_keys_and_display_labels_match_spec() {
    let expected = [
        (
            JobCategory::BusinessConsulting,
            "business_consulting",
            "Business & Consulting",
        ),
        (
            JobCategory::ProgrammingDevelopment,
            "programming_development",
            "Programming, Web & Apps",
        ),
        (
            JobCategory::AiMachineLearning,
            "ai_machine_learning",
            "AI & Machine Learning",
        ),
        (
            JobCategory::EngineeringArchitecture,
            "engineering_architecture",
            "Engineering & Architecture",
        ),
        (
            JobCategory::DesignVideoAudio,
            "design_video_audio",
            "Design, Video & Audio",
        ),
        (
            JobCategory::MarketingSales,
            "marketing_sales",
            "Marketing & Sales",
        ),
        (
            JobCategory::WritingTranslation,
            "writing_translation",
            "Writing & Translation",
        ),
        (
            JobCategory::SupportDataEntry,
            "support_data_entry",
            "Support & Data Entry",
        ),
        (
            JobCategory::TrainingEducation,
            "training_education",
            "Training & Education",
        ),
    ];
    assert_eq!(JobCategory::ALL.len(), 9);
    for (cat, key, label) in expected {
        assert_eq!(cat.as_str(), key);
        assert_eq!(cat.display_name(), label);
        assert_eq!(key.parse::<JobCategory>().unwrap(), cat);
        assert_eq!(serde_json::to_string(&cat).unwrap(), format!("\"{key}\""));
        assert_eq!(
            serde_json::from_str::<JobCategory>(&format!("\"{key}\"")).unwrap(),
            cat
        );
    }
}

#[test]
fn map_job_categories_covers_all_platforms_one_to_many_and_unmapped_values() {
    use JobCategory::*;

    let mostaql = [
        ("أعمال وخدمات استشارية", &[BusinessConsulting][..]),
        (
            "برمجة، تطوير المواقع والتطبيقات",
            &[ProgrammingDevelopment][..],
        ),
        ("ذكاء اصطناعي وتعلم الآلة", &[AiMachineLearning][..]),
        ("هندسة، عمارة وتصميم داخلي", &[EngineeringArchitecture][..]),
        ("تصميم، فيديو وصوتيات", &[DesignVideoAudio][..]),
        ("تسويق إلكتروني ومبيعات", &[MarketingSales][..]),
        ("كتابة، تحرير، ترجمة ولغات", &[WritingTranslation][..]),
        ("دعم، مساعدة وإدخال بيانات", &[SupportDataEntry][..]),
        ("تدريب وتعليم عن بعد", &[TrainingEducation][..]),
    ];
    for (raw, want) in mostaql {
        assert_eq!(
            map_job_categories(Platform::Mostaql, Some(raw)),
            want,
            "mostaql: {raw}"
        );
    }

    let khamsat = [
        ("أعمال", &[BusinessConsulting][..]),
        ("برمجة وتطوير", &[ProgrammingDevelopment][..]),
        ("ذكاء اصطناعي وتعلم الآلة", &[AiMachineLearning][..]),
        ("هندسة وعمارة", &[EngineeringArchitecture][..]),
        ("تصميم", &[DesignVideoAudio][..]),
        ("فيديو وأنيميشن", &[DesignVideoAudio][..]),
        ("صوتيات", &[DesignVideoAudio][..]),
        ("تسويق رقمي", &[MarketingSales][..]),
        ("كتابة وترجمة", &[WritingTranslation][..]),
        ("تنمية شخصية وهوايات", &[][..]),
        ("community_requests", &[][..]),
    ];
    for (raw, want) in khamsat {
        assert_eq!(
            map_job_categories(Platform::Khamsat, Some(raw)),
            want,
            "khamsat: {raw}"
        );
    }

    let nafezly = [
        ("أعمال وخدمات استشارية وإدارية", &[BusinessConsulting][..]),
        (
            "برمجة، تطوير المواقع والتطبيقات",
            &[ProgrammingDevelopment][..],
        ),
        ("تصميم وأعمال فنية وإبداعية", &[DesignVideoAudio][..]),
        ("تسويق الكتروني ومبيعات", &[MarketingSales][..]),
        ("كتابة، صناعة محتوى، ترجمة ولغات", &[WritingTranslation][..]),
        (
            "تدريب، تعليم ومساعدة عن بعد",
            &[TrainingEducation, SupportDataEntry][..],
        ),
        ("أمور أخرى", &[][..]),
    ];
    for (raw, want) in nafezly {
        assert_eq!(
            map_job_categories(Platform::Nafezly, Some(raw)),
            want,
            "nafezly: {raw}"
        );
    }

    let kafiil = [
        ("أعمال و خدمات إستشارية و إدارية", &[BusinessConsulting][..]),
        (
            "برمجة, تطوير المواقع و التطبيقات",
            &[ProgrammingDevelopment][..],
        ),
        ("تصميم, فيديو و صوتيات", &[DesignVideoAudio][..]),
        ("التسويق و المبيعات", &[MarketingSales][..]),
        (
            "كتابة, صناعة محتوي, ترجمة و لغات",
            &[WritingTranslation][..],
        ),
        (
            "تدريب, تعليم و مساعدة عن بعد",
            &[TrainingEducation, SupportDataEntry][..],
        ),
        ("أمور اخرى", &[][..]),
    ];
    for (raw, want) in kafiil {
        assert_eq!(
            map_job_categories(Platform::Kafiil, Some(raw)),
            want,
            "kafiil: {raw}"
        );
    }

    // None, blank, unmapped, and unknown values return empty slice with no substring fallback.
    for plat in Platform::ALL {
        assert_eq!(map_job_categories(plat, None), &[]);
        assert_eq!(map_job_categories(plat, Some("")), &[]);
        assert_eq!(map_job_categories(plat, Some("   \t\n  ")), &[]);
        assert_eq!(map_job_categories(plat, Some("community_requests")), &[]);
        assert_eq!(map_job_categories(plat, Some("تنمية شخصية وهوايات")), &[]);
        assert_eq!(map_job_categories(plat, Some("أمور أخرى")), &[]);
        assert_eq!(map_job_categories(plat, Some("أمور اخرى")), &[]);
        assert_eq!(map_job_categories(plat, Some("تصنيف غير معروف")), &[]);
    }
    // No loose substring matching inside an alias.
    assert_eq!(map_job_categories(Platform::Mostaql, Some("برمجة")), &[]);
    assert_eq!(
        map_job_categories(Platform::Khamsat, Some("برمجة وتطوير مواقع")),
        &[]
    );
}

#[test]
fn map_job_categories_normalizes_arabic_letters_diacritics_tatweel_and_commas() {
    use JobCategory::*;

    let variants = [
        // Alef variants (أ إ آ ٱ ا)
        (Platform::Mostaql, "اعمال وخدمات استشاريه"),
        (Platform::Mostaql, "إعمال وخدمات آستشارية"),
        (Platform::Mostaql, "ٱعمال وخدمات استشارية"),
        // Diacritics + tatweel
        (Platform::Mostaql, "أَعْمَالٌ وَخَدَمَاتٌ اسْتِـشَارِيَّةٌ"),
    ];
    for (plat, raw) in variants {
        assert_eq!(
            map_job_categories(plat, Some(raw)),
            &[BusinessConsulting],
            "variant: {raw}"
        );
    }

    // Alef maqsura / ya and teh marbuta / ha + Arabic/ASCII commas and spacing
    let comma_variants = [
        (Platform::Nafezly, "كتابه,صناعه محتوي,ترجمه ولغات"),
        (Platform::Nafezly, "كتابة ،  صناعة محتوى , ترجمة ولغات"),
        (Platform::Nafezly, "كتابة،صناعة محتوى،ترجمة ولغات"),
        (Platform::Kafiil, "كتابه، صناعه محتوى ،  ترجمه و لغات"),
    ];
    for (plat, raw) in comma_variants {
        assert_eq!(
            map_job_categories(plat, Some(raw)),
            &[WritingTranslation],
            "comma variant: {raw}"
        );
    }

    assert_eq!(
        map_job_categories(Platform::Mostaql, Some("برمجه ,  تطوير المواقع والتطبيقات")),
        &[ProgrammingDevelopment]
    );
    assert_eq!(
        map_job_categories(Platform::Mostaql, Some("ذكاء اصطناعي وتعلم الاله")),
        &[AiMachineLearning]
    );
    assert_eq!(
        map_job_categories(Platform::Mostaql, Some("تسويق الكتروني ومبيعات")),
        &[MarketingSales]
    );
}

#[test]
fn evaluate_and_dry_run_enforce_category_rules_and_decouple_tags_from_category() {
    let mut prog_job = sample_job(
        Platform::Mostaql,
        "1",
        "API Service",
        "Backend work",
        Some((300.0, 500.0)),
        &["Rust"],
        Some(2),
    );
    prog_job.category = Some("برمجة، تطوير المواقع والتطبيقات".to_string());

    let mut ai_job = sample_job(
        Platform::Khamsat,
        "2",
        "LLM Agent",
        "Prompt pipeline",
        Some((200.0, 400.0)),
        &["Python"],
        Some(1),
    );
    ai_job.category = Some("ذكاء اصطناعي وتعلم الآلة".to_string());

    let mut merged_nafezly = sample_job(
        Platform::Nafezly,
        "3",
        "Tutoring & Ops",
        "Remote assistance",
        Some((150.0, 300.0)),
        &["Excel"],
        Some(3),
    );
    merged_nafezly.category = Some("تدريب، تعليم ومساعدة عن بعد".to_string());

    let mut merged_kafiil = sample_job(
        Platform::Kafiil,
        "4",
        "Coaching & Data",
        "Remote help",
        Some((100.0, 200.0)),
        &["Sheets"],
        Some(4),
    );
    merged_kafiil.category = Some("تدريب, تعليم و مساعدة عن بعد".to_string());

    let mut uncat_job = sample_job(
        Platform::Khamsat,
        "5",
        "General Request",
        "Legacy post",
        Some((50.0, 100.0)),
        &["General"],
        Some(2),
    );
    uncat_job.category = Some("community_requests".to_string());

    let mut other_job = sample_job(
        Platform::Nafezly,
        "6",
        "Misc Task",
        "Something else",
        Some((50.0, 100.0)),
        &["Misc"],
        Some(1),
    );
    other_job.category = Some("أمور أخرى".to_string());

    let all_jobs = vec![
        prog_job.clone(),
        ai_job.clone(),
        merged_nafezly.clone(),
        merged_kafiil.clone(),
        uncat_job.clone(),
        other_job.clone(),
    ];

    // 1. Empty categories matches all jobs and ignores allow_missing_category (false or true).
    for allow_missing in [false, true] {
        let p = FilterProfile {
            categories: Vec::new(),
            allow_missing_category: allow_missing,
            ..FilterProfile::default()
        };
        let report = dry_run_profile(&p, &all_jobs, 10);
        assert_eq!(report.matched_count, all_jobs.len());
    }

    // 2. Multiple selected categories combine with OR logic; uncategorized excluded by default.
    let mut or_profile = FilterProfile {
        categories: vec![
            JobCategory::ProgrammingDevelopment,
            JobCategory::AiMachineLearning,
        ],
        allow_missing_category: false,
        ..FilterProfile::default()
    };
    let report = dry_run_profile(&or_profile, &all_jobs, 10);
    assert_eq!(report.matched_count, 2);
    assert!(!evaluate_profile(&uncat_job, &or_profile));
    assert!(!evaluate_profile(&other_job, &or_profile));

    // 3. Enabling allow_missing_category includes uncategorized jobs (community_requests + Other).
    or_profile.allow_missing_category = true;
    let report = dry_run_profile(&or_profile, &all_jobs, 10);
    assert_eq!(report.matched_count, 4);
    assert!(evaluate_profile(&uncat_job, &or_profile));
    assert!(evaluate_profile(&other_job, &or_profile));

    // 4. One-to-many merged categories on Nafezly & Kafiil match EITHER Training or Support.
    for target in [
        JobCategory::TrainingEducation,
        JobCategory::SupportDataEntry,
    ] {
        let p = FilterProfile {
            categories: vec![target],
            allow_missing_category: false,
            ..FilterProfile::default()
        };
        assert!(evaluate_profile(&merged_nafezly, &p));
        assert!(evaluate_profile(&merged_kafiil, &p));
        assert!(!evaluate_profile(&prog_job, &p));
    }

    // 5. FilterProfile.tags matches only job.skills, never job.category.
    let tag_from_cat = FilterProfile {
        tags: vec!["برمجه".into()],
        ..FilterProfile::default()
    };
    assert!(!evaluate_profile(&prog_job, &tag_from_cat));
    let tag_from_skill = FilterProfile {
        tags: vec!["rust".into()],
        ..FilterProfile::default()
    };
    assert!(evaluate_profile(&prog_job, &tag_from_skill));

    // 6. include_keywords and exclude_keywords still search job.category.
    let include_from_cat = FilterProfile {
        include_keywords: vec!["برمجه".into()],
        ..FilterProfile::default()
    };
    assert!(evaluate_profile(&prog_job, &include_from_cat));
    let exclude_from_cat = FilterProfile {
        exclude_keywords: vec!["اصطناعي".into()],
        ..FilterProfile::default()
    };
    assert!(!evaluate_profile(&ai_job, &exclude_from_cat));
    assert!(evaluate_profile(&prog_job, &exclude_from_cat));
}

#[test]
fn non_usd_budgets_preserve_raw_and_iso_currency_and_follow_allow_missing_budget() {
    let cases = [
        ("1000 ريال", "SAR"),
        ("٥٠٠ ريال سعودي", "SAR"),
        ("5000 ج.م", "EGP"),
        ("2000 EGP", "EGP"),
        ("€150 - €300", "EUR"),
        ("£400", "GBP"),
        ("1500 د.إ", "AED"),
        ("100 د.أ", "JOD"),
    ];
    for (raw, expected_iso) in cases {
        let parsed = parse_budget_details(raw);
        assert_eq!(parsed.min, None, "non-USD min must be None for {raw}");
        assert_eq!(parsed.max, None, "non-USD max must be None for {raw}");
        assert_eq!(
            parsed.currency.as_deref(),
            Some(expected_iso),
            "wrong currency for {raw}"
        );
        assert_eq!(parsed.raw.as_deref(), Some(raw), "raw lost for {raw}");
    }

    let usd = parse_budget_details("$250 - $500");
    assert_eq!(usd.min, Some(250.0));
    assert_eq!(usd.max, Some(500.0));
    assert_eq!(usd.currency.as_deref(), Some("USD"));
    assert_eq!(usd.raw.as_deref(), Some("$250 - $500"));

    // Non-USD row follows allow_missing_budget (never compared directly to USD thresholds).
    let mut sar_job = sample_job(
        Platform::Mostaql,
        "sar-1",
        "API",
        "Backend",
        None,
        &[],
        Some(1),
    );
    sar_job.currency = Some("SAR".into());
    sar_job.budget_raw = Some("1000 ريال".into());
    let mut profile = FilterProfile {
        min_budget: Some(100.0),
        allow_missing_budget: true,
        ..FilterProfile::default()
    };
    assert!(evaluate_profile(&sar_job, &profile));
    profile.allow_missing_budget = false;
    assert!(!evaluate_profile(&sar_job, &profile));
}

#[test]
fn parse_duration_days_handles_arabic_duals_digits_and_rejects_ranges_and_open_ended() {
    let valid = [
        ("يوم", 1),
        ("يوم واحد", 1),
        ("يومين", 2),
        ("يومان", 2),
        ("2 يومين", 2),
        ("1 يوم", 1),
        ("1 أيام", 1),
        ("30 يوما", 30),
        ("3 أيام", 3),
        ("١٥ يوم", 15),
        ("۱۵ يوم", 15),
        ("أسبوع", 7),
        ("أسبوعين", 14),
        ("أسبوعان", 14),
        ("2 أسبوعين", 14),
        ("2 أسابيع", 14),
        ("شهر", 30),
        ("شهرين", 60),
        ("شهران", 60),
        ("2 شهرين", 60),
        ("3 أشهر", 90),
        ("15 days", 15),
        ("1 week", 7),
        ("2 months", 60),
    ];
    for (input, days) in valid {
        assert_eq!(
            parse_duration_days(input),
            Some(days),
            "expected {days} for '{input}'"
        );
    }

    for invalid in [
        "",
        "   ",
        "1-3 أشهر",
        "5 - 10 أيام",
        "أكثر من 3 أشهر",
        "أقل من أسبوع",
        "حوالي شهر",
        "more than 3 months",
        "1 to 2 weeks",
        "0 days",
        "5 يومين",
        "غير محدد",
    ] {
        assert_eq!(
            parse_duration_days(invalid),
            None,
            "expected None for '{invalid}'"
        );
    }
}

#[test]
fn project_type_filter_matches_strictly_and_legacy_json_defaults_to_all() {
    let mut fixed = sample_job(Platform::Mostaql, "1", "Fixed", "desc", None, &[], None);
    fixed.project_type = Some(ProjectType::Fixed);
    let mut recurring = sample_job(Platform::Mostaql, "2", "Retainer", "desc", None, &[], None);
    recurring.project_type = Some(ProjectType::Recurring);
    let unknown = sample_job(Platform::Khamsat, "3", "Khamsat", "desc", None, &[], None);

    let all_p = FilterProfile::default();
    assert!(evaluate_profile(&fixed, &all_p));
    assert!(evaluate_profile(&recurring, &all_p));
    assert!(evaluate_profile(&unknown, &all_p));

    let fixed_p = FilterProfile {
        project_type_filter: ProjectTypeFilter::Fixed,
        ..FilterProfile::default()
    };
    assert!(evaluate_profile(&fixed, &fixed_p));
    assert!(!evaluate_profile(&recurring, &fixed_p));
    assert!(!evaluate_profile(&unknown, &fixed_p));

    let rec_p = FilterProfile {
        project_type_filter: ProjectTypeFilter::Recurring,
        ..FilterProfile::default()
    };
    assert!(!evaluate_profile(&fixed, &rec_p));
    assert!(evaluate_profile(&recurring, &rec_p));
    assert!(!evaluate_profile(&unknown, &rec_p));

    // Legacy JSON without `project_type_filter` deserializes cleanly to `all`.
    let legacy_json = r#"{
        "id": 9,
        "name": "Legacy",
        "enabled": true,
        "platforms": ["mostaql"],
        "include_keywords": [],
        "include_mode": "any",
        "exclude_keywords": [],
        "tags": [],
        "min_budget": null,
        "max_budget": null,
        "allow_missing_budget": true,
        "max_offers": null
    }"#;
    let parsed: FilterProfile = serde_json::from_str(legacy_json).unwrap();
    assert_eq!(parsed.project_type_filter, ProjectTypeFilter::All);
}
