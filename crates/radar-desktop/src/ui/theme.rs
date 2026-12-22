use radar_core::{HealthStatus, Platform, TriageStatus};
use rune::{Color, El, GridTrack, TextStyle, TrayIcon, el, row, text};
use rune_kit::{BadgeVariant, Kit};

/// OpenCode page heading (`15 / 22` semibold, matching `examples/cursed-settings`).
pub const PAGE_TITLE: TextStyle = TextStyle::new(15.0, 620.0).lh(22.0).tracking(-0.08);
/// OpenCode detail pane title (`16 / 23` semibold).
pub const DETAIL_TITLE: TextStyle = TextStyle::new(16.0, 600.0).lh(23.0).tracking(-0.10);
/// OpenCode card/column section title (`13 / 16` medium).
pub const SECTION_TITLE: TextStyle = TextStyle::new(13.0, 530.0).lh(16.0);
/// Compact monospace metadata (`11 / 16` IBM Plex Mono).
pub const MONO_XS: TextStyle = TextStyle::new(11.0, 450.0).mono().lh(16.0);

/// Returns OpenCode's resolved `rune-kit` token bundle for dark or light appearance.
pub fn kit(dark: bool) -> &'static Kit {
    rune_theme_opencode::kit(dark)
}

/// Platform monogram initial and OpenCode scale colors (`(initial, bg, fg)`).
pub fn platform_meta(platform: Platform, k: &Kit) -> (&'static str, Color, Color) {
    let (initial, scale_name) = match platform {
        Platform::Mostaql => ("M", "cobalt"),
        Platform::Khamsat => ("K", "mint"),
        Platform::Nafezly => ("N", "lilac"),
        Platform::Kafiil => ("F", "ember"),
    };
    let bg = rune_theme_opencode::scale(scale_name, k.dark, 9);
    let fg = if bg.luminance() > 0.45 {
        k.c.black
    } else {
        k.c.white
    };
    (initial, bg, fg)
}

/// Iconic OpenCode square monogram tile (as seen in `demo/opencode/home.png`).
pub fn platform_tile(platform: Platform, size: f32, k: &Kit) -> El {
    let (initial, bg, fg) = platform_meta(platform, k);
    let radius = (size * 0.22).max(3.0);
    el().size(size, size)
        .radius(radius)
        .fill(bg)
        .center()
        .a11y_hidden()
        .child(
            text(initial)
                .font(TextStyle::new(size * 0.56, 650.0).lh(size))
                .color(fg),
        )
}

/// Tiny circular status indicator dot.
pub fn status_dot(color: Color, size: f32) -> El {
    el().size(size, size)
        .radius(size * 0.5)
        .fill(color)
        .a11y_hidden()
}

pub fn health_badge_variant(status: HealthStatus) -> BadgeVariant {
    match status {
        HealthStatus::Healthy => BadgeVariant::Success,
        HealthStatus::Backoff => BadgeVariant::Warning,
        HealthStatus::Warning => BadgeVariant::Danger,
        HealthStatus::Idle | HealthStatus::Disabled => BadgeVariant::Neutral,
    }
}

pub fn health_dot_color(status: HealthStatus, k: &Kit) -> Color {
    match status {
        HealthStatus::Healthy => k.c.success.icon,
        HealthStatus::Backoff => k.c.warning.icon,
        HealthStatus::Warning => k.c.danger.icon,
        HealthStatus::Idle | HealthStatus::Disabled => k.c.icon_faint,
    }
}

pub fn triage_badge_variant(status: TriageStatus) -> BadgeVariant {
    match status {
        TriageStatus::Unread => BadgeVariant::Subtle,
        TriageStatus::Saved => BadgeVariant::Warning,
        TriageStatus::Applied => BadgeVariant::Success,
        TriageStatus::Dismissed => BadgeVariant::Neutral,
    }
}

const SECTION_HEAD_HEIGHT: f32 = 24.0;

/// OpenCode settings section: fixed-height header above a rounded `layer_01` grid card with hairline dividers.
pub fn section_card(
    k: &Kit,
    hair: f32,
    key: &str,
    title: &str,
    trailing: Option<El>,
    rows: Vec<El>,
) -> El {
    let mut row_tracks: Vec<GridTrack> = Vec::with_capacity(rows.len() * 2);
    let mut card_children: Vec<El> = Vec::with_capacity(rows.len() * 2);
    let count = rows.len();
    for (idx, item) in rows.into_iter().enumerate() {
        row_tracks.push(if idx == 0 {
            GridTrack::fr(1.0)
        } else {
            GridTrack::auto()
        });
        card_children.push(item);
        if idx + 1 < count {
            row_tracks.push(GridTrack::fixed(hair));
            card_children.push(
                el().key(format!("{key}-sep-{idx}"))
                    .h(hair)
                    .w_full()
                    .fill(k.c.border_base)
                    .a11y_hidden(),
            );
        }
    }

    let mut head = row()
        .key(format!("{key}-head"))
        .w_full()
        .h(SECTION_HEAD_HEIGHT)
        .center_y()
        .justify_between()
        .gap(8.0)
        .child(
            text(title)
                .font(SECTION_TITLE)
                .color(k.c.text_base)
                .single_line(),
        );
    if let Some(right) = trailing {
        head = head.child(right);
    }

    let mut card = el()
        .key(format!("{key}-card"))
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .px(16.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0)])
        .grid_rows(&row_tracks)
        .items_stretch();
    for child in card_children {
        card = card.child(child);
    }

    el().key(key)
        .w_full()
        .min_w(0.0)
        .grid_columns(&[GridTrack::new(0.0, 1.0)])
        .grid_rows(&[GridTrack::fixed(SECTION_HEAD_HEIGHT), GridTrack::fr(1.0)])
        .gaps(8.0, 0.0)
        .items_stretch()
        .child(head)
        .child(card)
}

/// Generates a 44×44 RGBA radar ring-and-dot tray icon tuned for both dark and light KDE panels.
/// Outer neutral metal rings carry a subtle dark halo so they stay legible on light panels too;
/// unread matched alerts add an OpenCode ember (`#fc533a`) notification dot.
pub fn tray_icon_rgba(has_unread: bool) -> TrayIcon {
    const SIZE: u32 = 44;
    let center = (SIZE as f32 - 1.0) * 0.5;
    let ring_rgb = [226u8, 229, 235];
    let halo_rgb = [28u8, 30, 36];
    let core_rgb = [148u8, 163, 184];
    let ember_rgb = [252u8, 83, 58];
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();

            let outer_halo = (2.5 - (dist - 14.0).abs()).clamp(0.0, 1.0) * 0.55;
            let inner_halo = (2.1 - (dist - 8.5).abs()).clamp(0.0, 1.0) * 0.45;
            let outer_ring = (1.5 - (dist - 14.0).abs()).clamp(0.0, 1.0);
            let inner_ring = (1.2 - (dist - 8.5).abs()).clamp(0.0, 1.0) * 0.9;
            let core_halo = (4.8 - dist).clamp(0.0, 1.0) * 0.55;
            let core_dot = (3.8 - dist).clamp(0.0, 1.0);

            let mut r = halo_rgb[0] as f32;
            let mut g = halo_rgb[1] as f32;
            let mut b = halo_rgb[2] as f32;
            let mut a = outer_halo.max(inner_halo).max(core_halo);

            let ring_a = outer_ring.max(inner_ring);
            if ring_a > 0.01 {
                let out_a = ring_a + a * (1.0 - ring_a);
                if out_a > 0.0 {
                    r = (ring_rgb[0] as f32 * ring_a + r * a * (1.0 - ring_a)) / out_a;
                    g = (ring_rgb[1] as f32 * ring_a + g * a * (1.0 - ring_a)) / out_a;
                    b = (ring_rgb[2] as f32 * ring_a + b * a * (1.0 - ring_a)) / out_a;
                    a = out_a;
                }
            }

            if core_dot > 0.01 {
                let out_a = core_dot + a * (1.0 - core_dot);
                let fill = if has_unread { core_rgb } else { ring_rgb };
                r = (fill[0] as f32 * core_dot + r * a * (1.0 - core_dot)) / out_a;
                g = (fill[1] as f32 * core_dot + g * a * (1.0 - core_dot)) / out_a;
                b = (fill[2] as f32 * core_dot + b * a * (1.0 - core_dot)) / out_a;
                a = out_a;
            }

            if has_unread {
                let bdx = x as f32 - 34.0;
                let bdy = y as f32 - 10.0;
                let bdist = (bdx * bdx + bdy * bdy).sqrt();
                let badge = (6.6 - bdist).clamp(0.0, 1.0);
                if badge > 0.02 {
                    r = ember_rgb[0] as f32;
                    g = ember_rgb[1] as f32;
                    b = ember_rgb[2] as f32;
                    a = badge.max(a);
                }
            }

            let idx = ((y * SIZE + x) * 4) as usize;
            pixels[idx..idx + 4].copy_from_slice(&[
                r.round() as u8,
                g.round() as u8,
                b.round() as u8,
                (a * 255.0).round() as u8,
            ]);
        }
    }

    TrayIcon::rgba(SIZE, SIZE, pixels)
}
