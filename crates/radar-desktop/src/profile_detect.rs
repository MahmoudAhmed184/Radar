use crate::proposal_sync::{AuthFetchPort, fetch_ok_body};
use chrono::{DateTime, Utc};
use radar_core::{
    DetectedAccountDefaults, DetectedPlatformProfile, Platform, is_allowed_auth_fetch,
    merge_detected_account_defaults, parse_kafiil_logged_in_username, parse_kafiil_own_portfolios,
    parse_kafiil_own_profile, parse_khamsat_logged_in_username, parse_khamsat_own_profile,
    parse_khamsat_own_services, parse_mostaql_logged_in_username, parse_mostaql_own_portfolio,
    parse_mostaql_own_profile, parse_nafezly_logged_in_username, parse_nafezly_own_portfolio,
    parse_nafezly_own_profile,
};
use tokio::task::JoinSet;

fn platform_order_index(platform: Platform) -> usize {
    match platform {
        Platform::Mostaql => 0,
        Platform::Khamsat => 1,
        Platform::Nafezly => 2,
        Platform::Kafiil => 3,
    }
}

async fn fetch_if_allowed(
    port: &dyn AuthFetchPort,
    req_id: &str,
    platform: Platform,
    url: &str,
) -> Result<String, (bool, String)> {
    if !is_allowed_auth_fetch(platform, url, "GET") {
        return Err((
            false,
            format!("URL is not allowed for {}: {url}", platform.display_name()),
        ));
    }
    fetch_ok_body(port, req_id, platform, url).await
}

async fn detect_single_platform(
    port: &dyn AuthFetchPort,
    platform: Platform,
    ts: i64,
) -> Result<DetectedPlatformProfile, String> {
    let tag = platform.as_str();
    let entry_url = match platform {
        Platform::Mostaql => "https://mostaql.com/",
        Platform::Khamsat => "https://khamsat.com/requests",
        Platform::Nafezly => "https://nafezly.com/",
        Platform::Kafiil => "https://kafiil.com/project/my-bids",
    };

    let entry_html = fetch_if_allowed(
        port,
        &format!("detect-{tag}-{ts}-entry"),
        platform,
        entry_url,
    )
    .await
    .map_err(|(_, reason)| reason)?;

    let handle = match platform {
        Platform::Mostaql => parse_mostaql_logged_in_username(&entry_html),
        Platform::Khamsat => parse_khamsat_logged_in_username(&entry_html),
        Platform::Nafezly => parse_nafezly_logged_in_username(&entry_html),
        Platform::Kafiil => parse_kafiil_logged_in_username(&entry_html),
    }
    .ok_or_else(|| {
        format!(
            "Could not detect signed-in {} handle — sign in in your browser.",
            platform.display_name()
        )
    })?;

    let profile_url = match platform {
        Platform::Mostaql => format!("https://mostaql.com/u/{handle}"),
        Platform::Khamsat => format!("https://khamsat.com/user/{handle}"),
        Platform::Nafezly => format!("https://nafezly.com/u/{handle}"),
        Platform::Kafiil => format!("https://kafiil.com/u/{handle}"),
    };
    let profile_html = fetch_if_allowed(
        port,
        &format!("detect-{tag}-{ts}-profile"),
        platform,
        &profile_url,
    )
    .await
    .map_err(|(_, reason)| reason)?;

    let mut profile = match platform {
        Platform::Mostaql => parse_mostaql_own_profile(&profile_html, &handle),
        Platform::Khamsat => parse_khamsat_own_profile(&profile_html, &handle),
        Platform::Nafezly => parse_nafezly_own_profile(&profile_html, &handle),
        Platform::Kafiil => parse_kafiil_own_profile(&profile_html, &handle),
    };

    // Secondary portfolio/services fetch is best-effort so profile data is never lost if unavailable.
    let secondary_url = match platform {
        Platform::Mostaql => format!("https://mostaql.com/u/{handle}/portfolio"),
        Platform::Khamsat => format!("https://khamsat.com/user/{handle}/services"),
        Platform::Nafezly => format!("https://nafezly.com/u/{handle}/portfolio"),
        Platform::Kafiil => format!("https://kafiil.com/u/{handle}/portfolios"),
    };
    if let Ok(sec_html) = fetch_if_allowed(
        port,
        &format!("detect-{tag}-{ts}-secondary"),
        platform,
        &secondary_url,
    )
    .await
    {
        match platform {
            Platform::Mostaql => {
                profile.portfolio_items = parse_mostaql_own_portfolio(&sec_html);
            }
            Platform::Khamsat => {
                let (cats, items) = parse_khamsat_own_services(&sec_html);
                profile.khamsat_categories = cats;
                profile.portfolio_items = items;
            }
            Platform::Nafezly => {
                let (spec, items) = parse_nafezly_own_portfolio(&sec_html);
                if profile.specialization.is_none() {
                    profile.specialization = spec;
                }
                profile.portfolio_items = items;
            }
            Platform::Kafiil => {
                profile.portfolio_items = parse_kafiil_own_portfolios(&sec_html);
            }
        }
    }

    Ok(profile)
}

/// Fetches authenticated own-profile pages across connected marketplaces in parallel (per host)
/// via `#14`'s `auth_fetch` bridge and merges candidate skills, languages, Khamsat categories,
/// and persona seed text (`#90`).
pub async fn detect_connected_account_defaults(
    port: std::sync::Arc<dyn AuthFetchPort>,
    platforms: Vec<Platform>,
    now: DateTime<Utc>,
) -> DetectedAccountDefaults {
    let ts = now.timestamp_millis();
    let mut join_set = JoinSet::new();
    for platform in platforms {
        let port_c = std::sync::Arc::clone(&port);
        join_set.spawn(async move {
            let res = detect_single_platform(port_c.as_ref(), platform, ts).await;
            (platform, res)
        });
    }

    let mut profiles = Vec::new();
    let mut errors = Vec::new();
    while let Some(joined) = join_set.join_next().await {
        match joined {
            Ok((_, Ok(profile))) => profiles.push(profile),
            Ok((platform, Err(err))) => errors.push((platform, err)),
            Err(join_err) => errors.push((
                Platform::Mostaql,
                format!("Profile detection task failed: {join_err}"),
            )),
        }
    }

    profiles.sort_by_key(|p| platform_order_index(p.platform));
    errors.sort_by_key(|(p, _)| platform_order_index(*p));
    merge_detected_account_defaults(profiles, errors)
}
