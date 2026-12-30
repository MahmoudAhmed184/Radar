use radar_core::{
    ApplyDecisionKind, ApplyDecisionRecord, ApplyPolicy, HealthStatus, Platform, ScoreTier,
    ThemeMode,
};
use rune::{
    Align, Anim, Color, Cursor, Direction, El, GrowthSpec, Icon, ScrollSpec, Spring, TextEdit,
    TextStyle, TrayIcon, Tx, col, edge, el, icon, row, spacer, text,
};
use rune_kit::{
    Badge, BadgeVariant, Button, ButtonSkin, ButtonVariant, ControlSize, Dialog, DialogMetrics,
    Divider, IconButton, IconButtonVariant, Kit, Placement, Popover, Progress, ScrollBar,
    SegmentedControl, SegmentedLook, SegmentedMetrics, Switch, TextArea,
};
use rune_theme_opencode::icons as ic;
use std::borrow::Cow;
use std::io::Write as _;
use std::sync::OnceLock;

/// Formats `{prefix}{id}` into a 32-byte stack buffer for zero-allocation `El::virtual_rows_key_with`.
#[inline]
pub fn emit_row_key(prefix: &str, id: i64, emit: &mut dyn FnMut(&str)) {
    let mut buf = [0u8; 32];
    let mut cur = std::io::Cursor::new(&mut buf[..]);
    if write!(cur, "{prefix}{id}").is_ok() {
        let len = cur.position() as usize;
        if let Ok(s) = std::str::from_utf8(&buf[..len]) {
            emit(s);
            return;
        }
    }
    emit(&format!("{prefix}{id}"));
}

/// Reading pane title (`16 / 24` medium-semibold, comfortable for mixed Arabic/English lines).
pub const DETAIL_TITLE: TextStyle = TextStyle::new(16.0, 560.0).lh(24.0);

/// Single 16×16 bookmark ribbon outline icon matching OpenCode's stroke style.
pub static BOOKMARK: Icon = Icon {
    name: "bookmark",
    view: 16.0,
    body: r#"<path d="M4 2.5H12V13.5L8 10.75L4 13.5V2.5Z" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

/// Single 16×16 bookmark ribbon filled icon matching OpenCode's stroke style.
pub static BOOKMARK_FILLED: Icon = Icon {
    name: "bookmark-filled",
    view: 16.0,
    body: r#"<path d="M4 2.5H12V13.5L8 10.75L4 13.5V2.5Z" fill="currentColor" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/>"#,
};

pub fn bookmark_icon(filled: bool) -> &'static Icon {
    if filled { &BOOKMARK_FILLED } else { &BOOKMARK }
}

/// Crisp 16×16 target/radar tracking icon matching OpenCode's stroke style (#18).
pub static TRACK: Icon = Icon {
    name: "track",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.25" stroke-width="1.3" stroke="currentColor" fill="none"/><circle cx="8" cy="8" r="1.75" fill="currentColor"/><path d="M8 1.25V3M8 13V14.75M1.25 8H3M13 8H14.75" stroke-width="1.25" stroke-linecap="round" stroke="currentColor"/>"#,
};

/// Crisp 16×16 active filled tracking icon (#18).
pub static TRACK_FILLED: Icon = Icon {
    name: "track-filled",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.25" stroke-width="1.4" stroke="currentColor" fill="currentColor" fill-opacity="0.22"/><circle cx="8" cy="8" r="2.2" fill="currentColor"/><path d="M8 1.25V3M8 13V14.75M1.25 8H3M13 8H14.75" stroke-width="1.3" stroke-linecap="round" stroke="currentColor"/>"#,
};

pub fn track_icon(active: bool) -> &'static Icon {
    if active { &TRACK_FILLED } else { &TRACK }
}

/// Crisp 16×16 descending-lines filter icon matching T3 Code's list filter button.
pub static FILTER_LINES: Icon = Icon {
    name: "filter-lines",
    view: 16.0,
    body: r#"<path d="M2.5 4.25H13.5M4.75 8H11.25M6.75 11.75H9.25" stroke-width="1.35" stroke-linecap="round" stroke="currentColor" fill="none"/>"#,
};

/// Crisp 16×16 downward arrow matching OpenCode's `ARROW_UP` rotated 180° (`#63`).
pub static ARROW_DOWN: Icon = Icon {
    name: "arrow-down",
    view: 16.0,
    body: r#"<g transform="rotate(180 8 8)"><path d="M8 12.5V3.5M11.5 7L8 3.5L4.5 7" stroke-linecap="round" stroke-linejoin="round" stroke="currentColor"/></g>"#,
};

/// Crisp 16×16 gauge icon for Settings -> Score check (no star or sparkle iconography).
pub static GAUGE: Icon = Icon {
    name: "gauge",
    view: 16.0,
    body: r#"<path d="M2.5 11.5a5.5 5.5 0 0 1 11 0" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/><path d="M8 11.5l2.8-3.8" stroke="currentColor" stroke-width="1.3" stroke-linecap="round"/><circle cx="8" cy="11.5" r="1.1" fill="currentColor"/>"#,
};

/// Crisp 16×16 user icon for Settings -> Profile.
pub static USER: Icon = Icon {
    name: "user",
    view: 16.0,
    body: r#"<circle cx="8" cy="5.5" r="2.3" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M3.2 13a4.8 4.8 0 0 1 9.6 0" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" fill="none"/>"#,
};

/// Crisp 16×16 concentric target icon for Settings -> Scoring.
pub static TARGET: Icon = Icon {
    name: "target",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.2" stroke="currentColor" stroke-width="1.3" fill="none"/><circle cx="8" cy="8" r="2" stroke="currentColor" stroke-width="1.3" fill="none"/>"#,
};

/// Crisp 16×16 bolt icon for Settings -> Auto-submit.
pub static BOLT: Icon = Icon {
    name: "bolt",
    view: 16.0,
    body: r#"<path d="M8.8 2L4 9h3.8L7.2 14 12 7H8.2L8.8 2z" stroke="currentColor" stroke-width="1.25" stroke-linejoin="round" fill="none"/>"#,
};

/// Crisp 16×16 clock icon for Settings -> Activity.
pub static CLOCK: Icon = Icon {
    name: "clock",
    view: 16.0,
    body: r#"<circle cx="8" cy="8" r="5.5" stroke="currentColor" stroke-width="1.3" fill="none"/><path d="M8 4.8V8l2.2 1.4" stroke="currentColor" stroke-width="1.3" stroke-linecap="round" stroke-linejoin="round" fill="none"/>"#,
};

/// Shared tab pill button with an optional trailing monospace count/quota badge,
/// used consistently across **Applications**, **Inbox**, **Tracked**, and **Analytics**.
pub fn tab_pill<S: 'static>(
    key: &'static str,
    label: &'static str,
    badge: Option<String>,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let mut btn = Button::new(label)
        .variant(if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .pressed(active)
        .on_press(on_press);
    if let Some(txt) = badge {
        btn = btn.trailing(
            Badge::new(txt)
                .variant(BadgeVariant::Subtle)
                .mono()
                .build(k),
        );
    }
    btn.build(k).key(key)
}

/// Shared proportional dimensions for primary modals (`Settings`, `Propose`, `Filter profile`),
/// matching T3 Code sizing while always clearing the window titlebar buttons (~44px top).
pub fn primary_modal_size(win_w: f32, win_h: f32) -> (f32, f32) {
    let max_w = (win_w - 48.0).max(0.0);
    let modal_w = (win_w * 0.78).clamp(912.0, 1300.0).min(max_w);
    let max_h = (win_h - 112.0).max(0.0);
    let modal_h = (win_h * 0.88).min(max_h).min(960.0);
    (modal_w, modal_h)
}

/// Resolves effective dark/light polarity from persisted `ThemeMode` and OS appearance.
pub fn resolve_dark(mode: ThemeMode, system_dark: bool) -> bool {
    match mode {
        ThemeMode::Auto => system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    }
}

/// Maps Radar's persisted `ThemeMode` to Rune's native window chrome `ColorScheme`
/// (`DWMWA_USE_IMMERSIVE_DARK_MODE` on Windows, `NSWindow.appearance` on macOS,
/// `_GTK_THEME_VARIANT` / portal styling on Linux).
pub const fn theme_mode_to_color_scheme(mode: ThemeMode) -> rune::ColorScheme {
    match mode {
        ThemeMode::Auto => rune::ColorScheme::System,
        ThemeMode::Light => rune::ColorScheme::Light,
        ThemeMode::Dark => rune::ColorScheme::Dark,
    }
}

/// Zero-motion growth specification required by `El::virtual_rows_key_with`.
pub const STILL_GROWTH: GrowthSpec = GrowthSpec {
    spring: Spring::NONE,
    edge: edge::NO_MASK,
};

/// Returns OpenCode's resolved `rune-kit` token bundle for dark or light appearance with all
/// control, overlay, disclosure, hover, and press motion unconditionally disabled, keeping
/// `Dialog` surfaces aligned with the app's own `k.c.page` background.
pub fn kit(dark: bool) -> &'static Kit {
    static DARK: OnceLock<Kit> = OnceLock::new();
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    let cell = if dark { &DARK } else { &LIGHT };
    cell.get_or_init(|| {
        let base = rune_theme_opencode::kit(dark);
        let mut k = base.clone();
        k.motion.control = Spring::NONE;
        k.motion.overlay = Spring::NONE;
        k.motion.disclosure = Spring::NONE;
        k.motion.hover = Some((Anim::INSTANT, Anim::INSTANT));
        k.motion.press = Some((Anim::INSTANT, Anim::INSTANT));
        k.metrics.dialog = Some(DialogMetrics {
            fill: Some(base.c.page),
            border_width: 0.5,
            border_color: Some(base.c.border_base),
            ..DialogMetrics::kit(base)
        });
        k
    })
}

/// Returns a statically cached `Kit` configured with native pill `SegmentedControl` metrics
/// (zero per-frame `Kit` cloning across Settings, Composer, and Templates).
pub fn pill_kit(base: &Kit, height: f32, padding_x: f32) -> &'static Kit {
    fn build(dark: bool, height: f32, padding_x: f32) -> Kit {
        let base = kit(dark);
        let mut k = base.clone();
        k.metrics.segmented = Some(SegmentedMetrics {
            height,
            padding_x,
            radius: height * 0.5,
            inset: 2.0,
            gap: 1.0,
        });
        k.metrics.segmented_look = Some(SegmentedLook {
            track_fill: base.c.layer_03,
            track_border_width: 0.5,
            track_border_color: base.c.border_muted,
            indicator_fill: if base.dark {
                base.c.layer_04
            } else {
                base.c.bg_base
            },
            indicator_border_width: 0.5,
            indicator_border_color: base.c.border_base,
            active_ink: base.c.text_base,
            inactive_ink: base.c.text_muted,
            flat: false,
        });
        k
    }
    static CACHE: [OnceLock<Kit>; 8] = [const { OnceLock::new() }; 8];
    let variant = match (height.round() as u32, padding_x.round() as u32) {
        (26, 11) => 0,
        (26, _) => 1,
        (_, 12) => 2,
        _ => 3,
    };
    let idx = usize::from(base.dark) * 4 + variant;
    CACHE[idx].get_or_init(|| build(base.dark, height, padding_x))
}

/// Returns a statically cached `Kit` configured with compact rounded-rect `SegmentedControl`
/// metrics for filter popovers and dialogs (zero per-frame `Kit` cloning).
fn popover_seg_kit(base: &Kit) -> &'static Kit {
    static DARK: OnceLock<Kit> = OnceLock::new();
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    let cell = if base.dark { &DARK } else { &LIGHT };
    cell.get_or_init(|| {
        let base = kit(base.dark);
        let mut k = base.clone();
        k.metrics.segmented = Some(SegmentedMetrics {
            height: 28.0,
            padding_x: 6.0,
            radius: base.radius.md,
            inset: 2.0,
            gap: 2.0,
        });
        k.metrics.segmented_look = Some(SegmentedLook {
            track_fill: base.c.bg_base,
            track_border_width: 0.5,
            track_border_color: base.c.border_muted,
            indicator_fill: if base.dark {
                base.c.layer_01
            } else {
                base.c.layer_03
            },
            indicator_border_width: 0.5,
            indicator_border_color: base.c.border_strong,
            active_ink: base.c.text_base,
            inactive_ink: base.c.text_muted,
            flat: false,
        });
        k
    })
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

/// Shared calm centered empty state used consistently across full-height panes (Inbox, Bookmarked, Applications).
pub fn empty_state(
    key: &'static str,
    glyph: &'static Icon,
    title: &'static str,
    description: &'static str,
    k: &Kit,
) -> El {
    col()
        .key(key)
        .w_full()
        .h_full()
        .min_w(0.0)
        .min_h(0.0)
        .center()
        .px(24.0)
        .gap(8.0)
        .child(icon(glyph, 24.0).color(k.c.icon_faint))
        .child(
            text(title)
                .font(k.ty.body_medium)
                .color(k.c.text_base)
                .align(Align::Center),
        )
        .child(
            el().max_w(380.0).child(
                text(description)
                    .font(k.ty.ui)
                    .color(k.c.text_faint)
                    .w_full()
                    .wrap()
                    .align(Align::Center),
            ),
        )
}

/// Auto-height empty state safe to place inside scrollable Settings cards without vertical overflow.
pub fn empty_state_card(
    key: &'static str,
    glyph: &'static Icon,
    title: &'static str,
    description: &'static str,
    k: &Kit,
) -> El {
    col()
        .key(key)
        .w_full()
        .min_w(0.0)
        .center()
        .px(24.0)
        .py(28.0)
        .gap(6.0)
        .child(icon(glyph, 22.0).color(k.c.icon_faint))
        .child(
            text(title)
                .font(k.ty.ui_medium)
                .color(k.c.text_base)
                .w_full()
                .align(Align::Center),
        )
        .child(
            text(description)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .w_full()
                .max_w(540.0)
                .wrap()
                .align(Align::Center),
        )
}

/// Iconic OpenCode square monogram tile.
pub fn platform_tile(platform: Platform, size: f32, k: &Kit) -> El {
    let (initial, bg, fg) = platform_meta(platform, k);
    let radius = (size * 0.24).max(3.0);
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

/// Hollow circular ring indicator for desktop-disabled platforms, visually distinct from
/// filled Idle, Healthy, Backoff, and Warning status dots.
pub fn hollow_status_ring(color: Color, size: f32) -> El {
    el().size(size, size)
        .radius(size * 0.5)
        .border(1.5, color)
        .a11y_hidden()
}

/// Renders a hollow ring for `HealthStatus::Disabled` or a filled dot for all other statuses.
pub fn platform_status_indicator(status: HealthStatus, k: &Kit, size: f32) -> El {
    let color = health_dot_color(status, k);
    if status == HealthStatus::Disabled {
        hollow_status_ring(color, size)
    } else {
        status_dot(color, size)
    }
}

/// Calm semantic success ink from OpenCode's `v2-state-fg-success` token (`#6bd586` dark / `#198b43` light),
/// avoiding the neon `#25ff18` `icon-success-active` dot color.
pub fn success_color(k: &Kit) -> Color {
    k.c.success.fg
}

pub fn warning_color(k: &Kit) -> Color {
    k.c.warning.fg
}

pub fn danger_color(k: &Kit) -> Color {
    k.c.danger.fg
}

pub fn health_dot_color(status: HealthStatus, k: &Kit) -> Color {
    match status {
        HealthStatus::Healthy => success_color(k),
        HealthStatus::Backoff => warning_color(k),
        HealthStatus::Warning => danger_color(k),
        HealthStatus::Idle | HealthStatus::Disabled => k.c.icon_faint,
    }
}

pub fn accent_blue(k: &Kit) -> Color {
    rune_theme_opencode::scale("blue", k.dark, 9)
}

pub fn accent_amber(k: &Kit) -> Color {
    rune_theme_opencode::scale("amber", k.dark, 9)
}

/// Distinct orange accent for active Track / Tracked state (#18).
pub fn accent_orange(k: &Kit) -> Color {
    rune_theme_opencode::scale("ember", k.dark, 9)
}

/// Renders a radar ring-and-dot RGBA bitmap at `size × size` pixels.
/// When `monochrome` is `true`, emits a pure-alpha template mask suitable for macOS menu bar
/// `NSImage.isTemplate` rendering; otherwise renders dark/light-panel-safe color rings with an
/// ember unread badge dot.
pub(crate) fn render_tray_rgba(size: u32, has_unread: bool, monochrome: bool) -> Vec<u8> {
    let scale = size as f32 / 44.0;
    let center = (size as f32 - 1.0) * 0.5;
    let ring_rgb = [226u8, 229, 235];
    let halo_rgb = [28u8, 30, 36];
    let core_rgb = [148u8, 163, 184];
    let ember_rgb = [252u8, 83, 58];
    let mut pixels = vec![0u8; (size * size * 4) as usize];

    for y in 0..size {
        for x in 0..size {
            let dx = (x as f32 - center) / scale;
            let dy = (y as f32 - center) / scale;
            let dist = (dx * dx + dy * dy).sqrt();

            let idx = ((y * size + x) * 4) as usize;
            if monochrome {
                let outer_ring = (1.6 - (dist - 14.0).abs()).clamp(0.0, 1.0);
                let inner_ring = (1.3 - (dist - 8.5).abs()).clamp(0.0, 1.0) * 0.9;
                let core_dot = (3.8 - dist).clamp(0.0, 1.0);
                let mut alpha = outer_ring.max(inner_ring).max(core_dot);

                if has_unread {
                    let bdx = x as f32 / scale - 34.5;
                    let bdy = y as f32 / scale - 9.5;
                    let bdist = (bdx * bdx + bdy * bdy).sqrt();
                    let halo_cut = (7.2 - bdist).clamp(0.0, 1.0);
                    if halo_cut > 0.02 {
                        alpha *= 1.0 - halo_cut;
                    }
                    let badge = (5.4 - bdist).clamp(0.0, 1.0);
                    alpha = alpha.max(badge);
                }
                pixels[idx..idx + 4].copy_from_slice(&[0, 0, 0, (alpha * 255.0).round() as u8]);
                continue;
            }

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
                let bdx = x as f32 / scale - 34.0;
                let bdy = y as f32 / scale - 10.0;
                let bdist = (bdx * bdx + bdy * bdy).sqrt();
                let badge = (6.6 - bdist).clamp(0.0, 1.0);
                if badge > 0.02 {
                    r = ember_rgb[0] as f32;
                    g = ember_rgb[1] as f32;
                    b = ember_rgb[2] as f32;
                    a = badge.max(a);
                }
            }

            pixels[idx..idx + 4].copy_from_slice(&[
                r.round() as u8,
                g.round() as u8,
                b.round() as u8,
                (a * 255.0).round() as u8,
            ]);
        }
    }
    pixels
}

/// Returns a cached multi-scale RGBA radar ring-and-dot tray icon tuned for macOS menu bars
/// (monochrome template image at `1×` 22 px + `2×` 44 px) and Linux/Windows system trays
/// (44 px + 22 px color icons with ember unread badge).
pub fn tray_icon_rgba(has_unread: bool) -> TrayIcon {
    static IDLE_44: OnceLock<Vec<u8>> = OnceLock::new();
    static IDLE_22: OnceLock<Vec<u8>> = OnceLock::new();
    static UNREAD_44: OnceLock<Vec<u8>> = OnceLock::new();
    static UNREAD_22: OnceLock<Vec<u8>> = OnceLock::new();

    let monochrome = cfg!(target_os = "macos");
    let (cell_44, cell_22) = if has_unread {
        (&UNREAD_44, &UNREAD_22)
    } else {
        (&IDLE_44, &IDLE_22)
    };
    let px_44 = cell_44.get_or_init(|| render_tray_rgba(44, has_unread, monochrome));
    let px_22 = cell_22.get_or_init(|| render_tray_rgba(22, has_unread, monochrome));

    if monochrome {
        TrayIcon::rgba(22, 22, px_22.clone())
            .with_rgba(44, 44, px_44.clone())
            .point_size(22.0, 22.0)
            .template(true)
    } else {
        TrayIcon::rgba(44, 44, px_44.clone()).with_rgba(22, 22, px_22.clone())
    }
}

/// Color tokens for the unified split button shell (`[ main | chevron ]`).
#[derive(Debug, Clone, Copy)]
pub struct SplitButtonPalette {
    pub fill: Color,
    pub hover: Color,
    pub pressed: Color,
    pub border: Color,
    pub border_width: f32,
    pub divider: Color,
    pub ink: Color,
    pub icon: Color,
}

impl SplitButtonPalette {
    pub fn success(k: &Kit, enabled: bool) -> Self {
        if !enabled {
            return Self {
                fill: k.c.layer_03,
                hover: k.c.layer_03,
                pressed: k.c.layer_03,
                border: k.c.border_muted,
                border_width: 0.5,
                divider: k.c.border_muted,
                ink: k.c.text_faint,
                icon: k.c.icon_faint,
            };
        }
        let base = success_color(k);
        let border = k.alpha(base, if k.dark { 0.45 } else { 0.38 });
        let ink = rune_theme_opencode::scale("mint", k.dark, 11);
        Self {
            fill: k.alpha(base, if k.dark { 0.22 } else { 0.14 }),
            hover: k.alpha(base, if k.dark { 0.30 } else { 0.21 }),
            pressed: k.alpha(base, if k.dark { 0.36 } else { 0.26 }),
            border,
            border_width: 0.75,
            divider: border,
            ink,
            icon: ink,
        }
    }
}

/// Applies `SplitButtonPalette` to an inner split-button segment so it sits seamlessly inside
/// the outer rounded container without double borders or inner corner radii.
pub fn apply_split_segment_skin(mut skin: ButtonSkin, palette: SplitButtonPalette) -> ButtonSkin {
    skin.fill = Color::TRANSPARENT;
    skin.hover = palette.hover;
    skin.pressed = palette.pressed;
    skin.ink = palette.ink;
    skin.icon = palette.icon;
    skin.ring = None;
    skin
}

/// Shared unified split button shell (`[ main | chevron ]`) inside one rounded container.
/// Used by **Prefill** (`SplitButtonPalette::success`).
pub fn split_button_shell(
    container_key: &'static str,
    main_el: El,
    divider_key: &'static str,
    chev_el: El,
    palette: SplitButtonPalette,
    k: &Kit,
) -> El {
    let divider = el()
        .key(divider_key)
        .w(1.0)
        .h(18.0)
        .fill(palette.divider)
        .a11y_hidden();

    row()
        .key(container_key)
        .gap(0.0)
        .center_y()
        .radius(k.radius.md)
        .fill(palette.fill)
        .border(palette.border_width, palette.border)
        .clip_x()
        .child(main_el)
        .child(divider)
        .child(chev_el)
}

/// Shared menu row used inside split-button `Popover` dropdowns (**Prefill** and **Prompt**).
pub fn split_menu_item<S: 'static>(
    key: &'static str,
    label: &'static str,
    glyph: &'static Icon,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    k.hover_surface(
        row()
            .key(key)
            .role("menuitem")
            .label(label)
            .w_full()
            .h(30.0)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(k.radius.sm)
            .cursor(rune::Cursor::Pointer)
            .on_press(on_press)
            .child(icon(glyph, 14.0).color(k.c.icon_muted))
            .child(text(label).font(k.ty.ui).color(k.c.text_base).single_line()),
        Color::TRANSPARENT,
        k.c.hover,
        false,
        true,
    )
}

/// Shared 4px slim rounded progress meter backed by native `rune_kit::Progress` (percentage
/// width + `progressbar` a11y, used by Inbox Hire rate, Applications Quota, Filters, Analytics).
pub fn meter_bar(fraction: f32, fill_color: Color, k: &Kit) -> El {
    Progress::new(Some(fraction.clamp(0.0, 1.0)))
        .height(4.0)
        .color(fill_color)
        .track_color(k.c.layer_03)
        .build(k)
        .mt(3.0)
}

/// Shared KPI cell inside a rounded bordered strip (`kpi_strip`).
pub fn kpi_cell(label: &'static str, value: String, sub_el: El, compact: bool, k: &Kit) -> El {
    let px = if compact { 8.0 } else { 12.0 };
    col()
        .grow(1.0)
        .min_w(0.0)
        .px(px)
        .py(10.0)
        .gap(3.0)
        .child(
            text(label)
                .font(k.ty.small_medium)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(
            text(value)
                .font(if compact {
                    k.ty.small_medium.mono()
                } else {
                    k.ty.ui_medium.mono()
                })
                .color(k.c.text_base)
                .single_line()
                .truncate()
                .dir(Direction::Auto),
        )
        .child(sub_el)
}

/// Shared rounded hairline KPI strip dividing equal-width `kpi_cell`s vertically.
pub fn kpi_strip(key: &'static str, cells: Vec<El>, k: &Kit) -> El {
    let mut strip = row()
        .key(key)
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(k.c.layer_01)
        .border(0.5, k.c.border_muted)
        .clip_rounded(k.radius.lg);
    for (idx, cell) in cells.into_iter().enumerate() {
        if idx > 0 {
            strip = strip.child(Divider::vertical().build(k));
        }
        strip = strip.child(cell);
    }
    strip
}

/// Shared uppercase section heading for right inspector rails.
pub fn rail_section_label(label: &'static str, k: &Kit) -> El {
    text(label)
        .font(k.ty.small_medium)
        .color(k.c.text_faint)
        .single_line()
}

/// Shared key-value row for right inspector rails.
pub fn rail_kv(label: &'static str, value_el: El, k: &Kit) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .center_y()
        .child(
            text(label)
                .font(k.ty.small)
                .color(k.c.text_faint)
                .single_line(),
        )
        .child(spacer())
        .child(value_el)
}

/// Shared text key-value row for right inspector rails with auto BiDi direction.
pub fn rail_kv_text(label: &'static str, value: String, mono: bool, k: &Kit) -> El {
    rail_kv(
        label,
        text(value)
            .font(if mono {
                k.ty.small.mono()
            } else {
                k.ty.small_medium
            })
            .color(k.c.text_base)
            .single_line()
            .truncate()
            .dir(Direction::Auto),
        k,
    )
}

/// Shared A1 Split Inspector layout: reading column + collapsible 232px right rail on desktop,
/// stacked cleanly underneath on compact viewports. Callers pass `None` for `rail_content` when
/// collapsed so offscreen inspector subtrees are never built.
pub fn split_inspector_body(
    scroll_key: String,
    rail_key: String,
    reading_col: El,
    rail_content: Option<El>,
    compact: bool,
    k: &Kit,
) -> El {
    if compact {
        let mut stack = col()
            .w_full()
            .min_w(0.0)
            .px(18.0)
            .py(18.0)
            .gap(16.0)
            .child(reading_col);
        if let Some(rail) = rail_content {
            stack = stack.child(Divider::horizontal().build(k)).child(rail);
        }
        col()
            .key(scroll_key)
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(stack)
            .scroll_bar(k)
    } else {
        let read_scroll = col()
            .key(scroll_key)
            .grow(1.0)
            .min_w(0.0)
            .h_full()
            .min_h(0.0)
            .scroll(ScrollSpec {
                stick_bottom: false,
            })
            .child(reading_col.px(24.0).py(20.0))
            .scroll_bar(k);
        let mut split = row()
            .w_full()
            .grow(1.0)
            .min_w(0.0)
            .min_h(0.0)
            .child(read_scroll);
        if let Some(rail) = rail_content {
            let rail_scroll = col()
                .key(rail_key)
                .w(232.0)
                .h_full()
                .min_w(0.0)
                .min_h(0.0)
                .fill(k.c.layer_01)
                .scroll(ScrollSpec {
                    stick_bottom: false,
                })
                .child(rail.px(16.0).py(16.0))
                .scroll_bar(k);
            split = split.child(Divider::vertical().build(k)).child(rail_scroll);
        }
        split
    }
}

/// Shared toolbar sticky-note icon button with an amber indicator dot when a note exists.
pub fn note_icon_button<S: 'static>(
    key: &'static str,
    has_note: bool,
    open: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let icon_el = if has_note {
        row()
            .gap(2.0)
            .center_y()
            .child(icon(&ic::FILE_DOCUMENT, 14.0).color(accent_amber(k)))
            .child(status_dot(accent_amber(k), 4.0))
    } else {
        row().child(icon(&ic::FILE_DOCUMENT, 15.0).color(k.c.icon_muted))
    };
    IconButton::from_el(icon_el)
        .variant(IconButtonVariant::Ghost)
        .control_size(ControlSize::Regular)
        .label("Private note")
        .help(if has_note {
            "Edit private note (N)"
        } else {
            "Add private note (N)"
        })
        .on_press(on_press)
        .build(k)
        .key(key)
        .fill(if open {
            k.c.layer_03
        } else {
            Color::TRANSPARENT
        })
        .radius(k.radius.md)
}

/// Shared T3 Code-style descending-lines filter icon button + anchored `Popover`.
/// When `active_count > 0`, displays a crisp numeric count badge beside the icon.
/// `build_menu` is invoked lazily only while `is_open` is true.
#[allow(clippy::too_many_arguments)]
pub fn filter_menu_trigger<S: 'static>(
    trigger_key: &'static str,
    popover_key: &'static str,
    label: &'static str,
    active_count: usize,
    is_open: bool,
    min_width: f32,
    k: &Kit,
    layer: &mut Vec<El>,
    on_toggle: impl Fn(&mut S) + 'static,
    on_close: impl Fn(&mut S) + Clone + 'static,
    build_menu: impl FnOnce() -> El,
) -> El {
    let is_filtered = active_count > 0;
    let btn = if is_filtered {
        let pill = row()
            .key(trigger_key)
            .role("button")
            .label(format!("{label} ({active_count} active)"))
            .h(28.0)
            .px(8.0)
            .gap(5.0)
            .center_y()
            .radius(k.radius.md)
            .cursor(Cursor::Pointer)
            .border(0.5, k.c.border_base)
            .on_press(on_toggle)
            .child(icon(&FILTER_LINES, 14.0).color(k.c.text_base))
            .child(
                el().px(4.5)
                    .py(1.5)
                    .radius(k.radius.sm)
                    .fill(if k.dark { k.c.layer_04 } else { k.c.bg_base })
                    .child(
                        text(active_count.to_string())
                            .font(TextStyle::new(10.0, 650.0).lh(12.0).mono())
                            .color(k.c.text_base)
                            .single_line(),
                    ),
            );
        k.hover_surface(pill, k.c.layer_03, k.c.hover, false, true)
    } else {
        IconButton::from_el(icon(&FILTER_LINES, 15.0).color(k.c.icon_muted))
            .variant(IconButtonVariant::Ghost)
            .control_size(ControlSize::Regular)
            .label(label)
            .help(label)
            .on_press(on_toggle)
            .build(k)
            .key(trigger_key)
            .fill(if is_open {
                k.c.layer_03
            } else {
                Color::TRANSPARENT
            })
            .radius(k.radius.md)
    };

    if is_open {
        Popover::new(popover_key)
            .open(true)
            .anchor_key(trigger_key)
            .placement(Placement::BottomEnd)
            .gutter(6.0)
            .padding(0.0)
            .min_width(min_width)
            .max_width(348.0)
            .label(label)
            .close_on_escape(true)
            .exclude_dismiss_key(trigger_key)
            .on_close(on_close)
            .child(build_menu())
            .build_overlay(k, layer);
    }

    btn
}

/// Shared filter popover frame: padded body + flush footer with active count & `Clear all`.
pub fn filter_popover_shell<S: 'static>(
    body: El,
    active_count: usize,
    clear_key: &'static str,
    k: &Kit,
    on_clear: impl Fn(&mut S) + 'static,
) -> El {
    let status_label = if active_count == 0 {
        "No filters".to_string()
    } else {
        format!("{active_count} active")
    };
    col()
        .w_full()
        .min_w(0.0)
        .child(body.w_full().min_w(0.0).padding(12.0).gap(10.0))
        .child(Divider::horizontal().build(k))
        .child(
            row()
                .w_full()
                .min_w(0.0)
                .px(12.0)
                .py(7.0)
                .gap(8.0)
                .center_y()
                .fill(k.c.bg_base)
                .child(
                    text(status_label)
                        .font(TextStyle::new(10.5, 450.0).lh(14.0).mono())
                        .color(k.c.text_faint)
                        .single_line(),
                )
                .child(spacer())
                .child(
                    Button::new("Clear all")
                        .variant(ButtonVariant::GhostMuted)
                        .control_size(ControlSize::Mini)
                        .disabled(active_count == 0)
                        .on_press(on_clear)
                        .build(k)
                        .key(clear_key),
                ),
        )
}

/// Uppercase section heading inside filter popovers with an optional quiet `multi` hint.
pub fn filter_section_label(label: &'static str, multi: bool, k: &Kit) -> El {
    row()
        .w_full()
        .min_w(0.0)
        .center_y()
        .child(rail_section_label(label, k))
        .child(spacer())
        .child(if multi {
            text("multi")
                .font(TextStyle::new(9.5, 500.0).lh(12.0).mono())
                .color(k.c.text_faint)
                .single_line()
        } else {
            el().size(0.0, 0.0).a11y_hidden()
        })
}

/// 4-up marketplace icon tile toggles shared by multi-platform filter popovers.
pub fn filter_platform_tile_grid<S: 'static>(
    selected: &[Platform],
    key_prefix: &'static str,
    k: &Kit,
    on_toggle: impl Fn(&mut S, Platform) + Clone + 'static,
) -> El {
    let active_border = k.c.border_base;
    Platform::ALL
        .into_iter()
        .fold(row().w_full().min_w(0.0).gap(6.0).center_y(), |r, plat| {
            let active = selected.contains(&plat);
            let cb = on_toggle.clone();
            let tile = col()
                .key(format!("{key_prefix}-{}", plat.as_str()))
                .role("checkbox")
                .label(plat.display_name())
                .grow(1.0)
                .min_w(0.0)
                .py(7.0)
                .px(4.0)
                .gap(4.0)
                .center()
                .radius(k.radius.md)
                .cursor(Cursor::Pointer)
                .border(
                    0.5,
                    if active {
                        active_border
                    } else {
                        k.c.border_muted
                    },
                )
                .on_press(move |st: &mut S| cb(st, plat))
                .child(platform_tile(plat, 20.0, k))
                .child(
                    row()
                        .gap(3.0)
                        .center_y()
                        .child(if active {
                            status_dot(k.c.text_base, 4.0)
                        } else {
                            el().size(0.0, 0.0).a11y_hidden()
                        })
                        .child(
                            text(plat.display_name())
                                .font(
                                    TextStyle::new(10.0, if active { 560.0 } else { 450.0 })
                                        .lh(13.0),
                                )
                                .color(if active {
                                    k.c.text_base
                                } else {
                                    k.c.text_muted
                                })
                                .single_line(),
                        ),
                );
            r.child(k.hover_surface(
                tile,
                if active { k.c.layer_03 } else { k.c.layer_01 },
                k.c.hover,
                false,
                true,
            ))
        })
}

/// Compact rounded pill toggle chip with an optional colored status dot.
pub fn filter_chip<S: 'static>(
    key: String,
    label: &'static str,
    dot_color: Option<Color>,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let active_border = k.c.border_base;
    let mut chip = row()
        .key(key)
        .role("checkbox")
        .label(label)
        .h(25.0)
        .px(8.0)
        .gap(5.0)
        .center_y()
        .radius(k.radius.sm)
        .border(
            0.5,
            if active {
                active_border
            } else {
                k.c.border_muted
            },
        )
        .cursor(Cursor::Pointer)
        .on_press(on_press);
    if let Some(c) = dot_color {
        chip = chip.child(status_dot(c, 6.0));
    }
    chip = chip.child(
        text(label)
            .font(if active {
                k.ty.small_medium
            } else {
                k.ty.small
            })
            .color(if active {
                k.c.text_base
            } else {
                k.c.text_muted
            })
            .single_line(),
    );
    k.hover_surface(
        chip,
        if active {
            k.c.layer_03
        } else {
            Color::TRANSPARENT
        },
        k.c.hover,
        false,
        true,
    )
}

/// Tactile bordered card row containing a label, optional subtitle, and `Switch`.
pub fn filter_switch_card<S: 'static>(
    key: &'static str,
    label: &'static str,
    subtitle: Option<&'static str>,
    checked: bool,
    k: &Kit,
    on_toggle: impl Fn(&mut S) + 'static,
) -> El {
    let mut text_col = col().grow(1.0).min_w(0.0).gap(1.0).child(
        text(label)
            .font(k.ty.small_medium)
            .color(k.c.text_base)
            .single_line(),
    );
    if let Some(sub) = subtitle {
        text_col = text_col.child(
            text(sub)
                .font(TextStyle::new(10.0, 420.0).lh(13.0))
                .color(k.c.text_faint)
                .single_line(),
        );
    }
    row()
        .w_full()
        .min_w(0.0)
        .px(9.0)
        .py(7.0)
        .gap(8.0)
        .center_y()
        .radius(k.radius.md)
        .fill(k.c.bg_base)
        .border(0.5, k.c.border_muted)
        .child(text_col)
        .child(
            Switch::new(checked)
                .key(key)
                .label(label)
                .hide_label()
                .on_toggle(on_toggle)
                .build(k),
        )
}

/// Full-width equal-column segmented toggle backed by native `rune_kit::SegmentedControl`.
pub fn filter_segmented<S: 'static>(
    key: &'static str,
    labels: &'static [&'static str],
    segment_keys: &'static [&'static str],
    active_idx: usize,
    k: &Kit,
    on_select: impl Fn(&mut S, usize) + Clone + 'static,
) -> El {
    let mut seg = SegmentedControl::new(labels, Some(active_idx))
        .key(key)
        .width(None)
        .on_pick(move |st: &mut S, i: usize, _: &mut Tx| on_select(st, i));
    for (i, &seg_key) in segment_keys.iter().enumerate() {
        seg = seg.segment_key(i, seg_key);
    }
    seg.build(popover_seg_kit(k))
}

/// Reusable equal-width horizontal stepper pills modeled after T3 Code's setup wizard.
/// Active step shows an accent-tinted numbered circle; completed steps show a success checkmark.
pub fn stepper_bar<S: 'static>(
    steps: &[(&'static str, &'static str)],
    active: usize,
    k: &Kit,
    on_step: impl Fn(&mut S, usize) + Clone + 'static,
) -> El {
    let active_border = k.c.border_strong;
    let active_badge_bg = if k.dark { k.c.layer_02 } else { k.c.bg_base };
    let done_badge_bg = k.alpha(success_color(k), if k.dark { 0.18 } else { 0.14 });
    steps.iter().enumerate().fold(
        row()
            .role("tablist")
            .w_full()
            .min_w(0.0)
            .gap(7.0)
            .center_y(),
        |r, (i, &(key, label))| {
            let is_active = i == active;
            let is_done = i < active;
            let cb = on_step.clone();
            let badge = el()
                .size(18.0, 18.0)
                .radius(9.0)
                .center()
                .a11y_hidden()
                .fill(if is_active {
                    active_badge_bg
                } else if is_done {
                    done_badge_bg
                } else if k.dark {
                    k.c.hover
                } else {
                    k.c.layer_02
                })
                .child(if is_done {
                    icon(&ic::CHECK, 10.0).color(success_color(k))
                } else {
                    text((i + 1).to_string())
                        .font(TextStyle::new(10.0, 620.0).lh(12.0).mono())
                        .color(if is_active {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line()
                });
            let pill = row()
                .key(key)
                .role("tab")
                .label(format!("Step {}: {label}", i + 1))
                .grow(1.0)
                .min_w(0.0)
                .h(32.0)
                .px(10.0)
                .gap(7.0)
                .center_y()
                .radius(k.radius.md)
                .cursor(Cursor::Pointer)
                .border(
                    0.5,
                    if is_active {
                        active_border
                    } else {
                        k.c.border_muted
                    },
                )
                .on_press(move |st: &mut S| cb(st, i))
                .child(badge)
                .child(
                    text(label)
                        .font(if is_active {
                            k.ty.small_medium
                        } else {
                            k.ty.small
                        })
                        .color(if is_active || is_done {
                            k.c.text_base
                        } else {
                            k.c.text_muted
                        })
                        .single_line()
                        .truncate(),
                );
            r.child(k.hover_surface(
                pill,
                if is_active {
                    if k.dark { k.c.layer_01 } else { k.c.layer_03 }
                } else {
                    k.c.bg_base
                },
                k.c.hover,
                false,
                true,
            ))
        },
    )
}

/// Shared auto-save status indicator reused by Inbox, Applications, and Notes editors.
pub fn note_save_status_el<S: 'static>(
    state: crate::ui::state::NoteSaveState,
    clean_label: &'static str,
    key_prefix: &'static str,
    retry_key: &'static str,
    k: &Kit,
    on_retry: impl Fn(&mut S) + 'static,
) -> El {
    use crate::ui::state::NoteSaveState;
    match state {
        NoteSaveState::Clean => text(clean_label)
            .font(k.ty.small)
            .color(k.c.text_faint)
            .single_line(),
        NoteSaveState::Unsaved => row()
            .key(format!("{key_prefix}-unsaved"))
            .role("status")
            .label("Unsaved")
            .gap(5.0)
            .center_y()
            .child(status_dot(warning_color(k), 6.0))
            .child(
                text("Unsaved")
                    .font(k.ty.small_medium)
                    .color(warning_color(k))
                    .single_line(),
            ),
        NoteSaveState::Saving => row()
            .key(format!("{key_prefix}-saving"))
            .role("status")
            .label("Saving…")
            .gap(5.0)
            .center_y()
            .child(status_dot(k.c.text_muted, 6.0))
            .child(
                text("Saving…")
                    .font(k.ty.small_medium)
                    .color(k.c.text_muted)
                    .single_line(),
            ),
        NoteSaveState::Saved => row()
            .key(format!("{key_prefix}-saved"))
            .role("status")
            .label("Saved")
            .gap(4.0)
            .center_y()
            .child(icon(&ic::CHECK, 11.0).color(success_color(k)))
            .child(
                text("Saved")
                    .font(k.ty.small_medium)
                    .color(success_color(k))
                    .single_line(),
            ),
        NoteSaveState::SaveFailed => row()
            .gap(6.0)
            .center_y()
            .child(
                row()
                    .key(format!("{key_prefix}-failed"))
                    .role("status")
                    .label("Save failed")
                    .gap(5.0)
                    .center_y()
                    .child(status_dot(danger_color(k), 6.0))
                    .child(
                        text("Save failed")
                            .font(k.ty.small_medium)
                            .color(danger_color(k))
                            .single_line(),
                    ),
            )
            .child(
                Button::new("Retry")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Mini)
                    .on_press(on_retry)
                    .build(k)
                    .key(retry_key),
            ),
    }
}

/// Strips simple inline `**bold**` markers without allocating when absent.
fn strip_inline_bold_markers(line: &str) -> Cow<'_, str> {
    if line.contains("**") {
        Cow::Owned(line.replace("**", ""))
    } else {
        Cow::Borrowed(line)
    }
}

/// Renders multi-line body prose with auto BiDi direction and clean paragraph spacing.
pub fn paragraph_prose(
    raw: &str,
    container_key: &'static str,
    line_key_prefix: &'static str,
    strip_bold: bool,
    k: &Kit,
) -> El {
    raw.split('\n').enumerate().fold(
        col().key(container_key).w_full().min_w(0.0).gap(6.0),
        |c, (idx, line)| {
            if line.trim().is_empty() {
                c.child(el().key(format!("{line_key_prefix}-sp-{idx}")).h(6.0))
            } else {
                let cleaned = if strip_bold {
                    strip_inline_bold_markers(line)
                } else {
                    Cow::Borrowed(line)
                };
                c.child(
                    text(cleaned.as_ref())
                        .key(format!("{line_key_prefix}-ln-{idx}"))
                        .font(k.ty.body)
                        .color(k.c.text_base)
                        .w_full()
                        .wrap()
                        .dir(Direction::Auto),
                )
            }
        },
    )
}

/// Configuration for an Inbox-matched card quick-action icon button.
pub struct CardActionSpec {
    pub key: String,
    pub glyph: &'static Icon,
    pub label: &'static str,
    pub tint: Option<Color>,
    pub bright: bool,
    pub danger: bool,
}

/// Shared compact icon button placed in list-card footers (revealed on hover or selection).
pub fn card_action_btn<S: 'static>(
    spec: CardActionSpec,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    let variant = if spec.danger {
        IconButtonVariant::GhostDanger
    } else {
        IconButtonVariant::Ghost
    };
    let color = spec.tint.unwrap_or(k.c.icon_muted);
    IconButton::from_el(icon(spec.glyph, 13.0).color(color))
        .variant(variant)
        .control_size(ControlSize::Small)
        .side(22.0)
        .label(spec.label)
        .help(spec.label)
        .on_press(on_press)
        .build(k)
        .key(spec.key)
        .opacity(if spec.bright { 1.0 } else { 0.56 })
}

/// Wraps a selectable list-row card with unified OpenCode monochrome surface, hairline border,
/// hover-group context, and press hover treatment across Inbox, Applications, and Notes.
pub fn list_card_shell(card: El, selected: bool, k: &Kit) -> El {
    let bg = if selected {
        k.c.layer_03
    } else {
        Color::TRANSPARENT
    };
    let border = if selected {
        k.c.border_muted
    } else {
        Color::TRANSPARENT
    };
    let styled = card
        .w_full()
        .min_w(0.0)
        .radius(k.radius.lg)
        .fill(bg)
        .border(0.5, border)
        .hover_group()
        .cursor(Cursor::Pointer);
    if selected {
        styled
    } else {
        k.hover_surface(styled, bg, k.c.hover, false, true)
    }
}

/// Shared list-pane search error panel with a single `Clear search` recovery action.
pub fn search_error_callout<S: 'static>(
    container_key: &'static str,
    clear_btn_key: &'static str,
    err: &str,
    k: &Kit,
    on_clear: impl Fn(&mut S) + 'static,
) -> El {
    col()
        .key(container_key)
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .padding(12.0)
        .gap(10.0)
        .child(
            text(format!("Search failed: {err}"))
                .font(k.ty.small)
                .color(k.c.text_muted)
                .w_full()
                .wrap(),
        )
        .child(
            row().w_full().gap(8.0).child(
                Button::new("Clear search")
                    .variant(ButtonVariant::Neutral)
                    .control_size(ControlSize::Small)
                    .on_press(on_clear)
                    .build(k)
                    .key(clear_btn_key),
            ),
        )
}

/// Configuration for a standard destructive confirmation `Dialog::alert`.
pub struct ConfirmDeleteSpec<'a> {
    pub dialog_key: &'static str,
    pub title: String,
    pub width: f32,
    pub cancel_key: &'static str,
    pub cancel_variant: ButtonVariant,
    pub confirm_label: &'a str,
    pub confirm_key: &'static str,
}

/// Renders a standard destructive confirmation `Dialog::alert` with consistent OpenCode footer buttons.
pub fn confirm_delete_dialog<S: 'static>(
    spec: ConfirmDeleteSpec<'_>,
    body: El,
    k: &Kit,
    layer: &mut Vec<El>,
    on_cancel: impl Fn(&mut S) + Clone + 'static,
    on_confirm: impl Fn(&mut S) + 'static,
) {
    let footer = row()
        .w_full()
        .gap(8.0)
        .child(spacer())
        .child(
            Button::new("Cancel")
                .variant(spec.cancel_variant)
                .on_press(on_cancel.clone())
                .build(k)
                .key(spec.cancel_key),
        )
        .child(
            Button::new(spec.confirm_label)
                .icon(&ic::TRASH)
                .variant(ButtonVariant::Danger)
                .on_press(on_confirm)
                .build(k)
                .key(spec.confirm_key),
        );

    Dialog::alert(spec.dialog_key, spec.title)
        .open(true)
        .width(spec.width)
        .fit()
        .body_padded(true)
        .on_close(on_cancel)
        .child(body)
        .footer(footer)
        .build(k, layer);
}

/// Keys and copy for the shared floating sticky-note popover (Inbox & Applications).
pub struct StickyNotePopoverSpec {
    pub popover_key: &'static str,
    pub anchor_key: &'static str,
    pub body_key: &'static str,
    pub input_key: &'static str,
    pub input_label: &'static str,
    pub placeholder: &'static str,
    pub clean_label: &'static str,
    pub status_prefix: &'static str,
    pub retry_key: &'static str,
    pub error_key: Option<&'static str>,
    pub view_all_key: &'static str,
}

/// Floating sticky-note popover anchored to a detail toolbar note button.
#[allow(clippy::too_many_arguments)]
pub fn sticky_note_popover<S: 'static>(
    spec: StickyNotePopoverSpec,
    editor_state: &TextEdit,
    save_state: crate::ui::state::NoteSaveState,
    save_error: Option<&str>,
    k: &Kit,
    layer: &mut Vec<El>,
    on_edit: impl Fn(&mut S) -> &mut TextEdit + 'static,
    on_changed: impl Fn(&mut S) + 'static,
    on_flush: impl Fn(&mut S) + Clone + 'static,
    on_focus_change: impl Fn(&mut S, bool) + 'static,
    on_view_all: impl Fn(&mut S) + 'static,
    on_close: impl Fn(&mut S) + Clone + 'static,
) {
    let header_status = note_save_status_el(
        save_state,
        spec.clean_label,
        spec.status_prefix,
        spec.retry_key,
        k,
        on_flush.clone(),
    );
    let flush_submit = on_flush.clone();
    let editor = TextArea::new(editor_state)
        .label(spec.input_label)
        .placeholder(spec.placeholder)
        .width(None)
        .rows(5)
        .max_height(200.0)
        .scroll_bar(true)
        .return_inserts_newline(true)
        .on_edit(on_edit)
        .on_change(move |st: &mut S, tx: &mut Tx| {
            on_changed(st);
            tx.request_poll();
        })
        .on_submit(move |st: &mut S, _| flush_submit(st))
        .on_blur(move |st: &mut S, _| on_flush(st))
        .on_focus_change(move |st: &mut S, focused, _| on_focus_change(st, focused))
        .build(k)
        .dir(Direction::Auto)
        .key(spec.input_key);

    let mut body = col()
        .key(spec.body_key)
        .w_full()
        .min_w(0.0)
        .gap(8.0)
        .child(
            row()
                .w_full()
                .center_y()
                .child(
                    text("Note")
                        .font(k.ty.ui_medium)
                        .color(k.c.text_base)
                        .single_line(),
                )
                .child(spacer())
                .child(header_status),
        )
        .child(editor);

    if save_state == crate::ui::state::NoteSaveState::SaveFailed
        && let Some(err) = save_error
    {
        let mut err_el = text(format!("Could not save note: {err}"))
            .font(k.ty.small)
            .color(danger_color(k))
            .w_full()
            .wrap();
        if let Some(ek) = spec.error_key {
            err_el = err_el.key(ek);
        }
        body = body.child(err_el);
    }

    body = body.child(
        row()
            .w_full()
            .center_y()
            .child(
                text("Auto-saves on close")
                    .font(k.ty.small)
                    .color(k.c.text_faint)
                    .single_line(),
            )
            .child(spacer())
            .child(
                Button::new("View all notes")
                    .variant(ButtonVariant::Ghost)
                    .control_size(ControlSize::Mini)
                    .on_press(on_view_all)
                    .build(k)
                    .key(spec.view_all_key),
            ),
    );

    Popover::new(spec.popover_key)
        .open(true)
        .anchor_key(spec.anchor_key)
        .placement(Placement::BottomEnd)
        .gutter(6.0)
        .padding(12.0)
        .min_width(300.0)
        .max_width(340.0)
        .label("Private note")
        .close_on_escape(true)
        .exclude_dismiss_key(spec.anchor_key)
        .on_close(on_close)
        .child(body)
        .build_overlay(k, layer);
}

/// Keys for the shared Stage 2a Score inspector section (Inbox & Applications Drafts).
pub struct ScoreSectionKeys {
    pub card: &'static str,
    pub decision_badge: &'static str,
    pub score_badge: &'static str,
    pub tier_badge: &'static str,
    pub provenance_badge: &'static str,
    pub rationale: Option<&'static str>,
    pub baseline: Option<&'static str>,
}

/// Maps a [`ScoreTier`] to a consistent semantic [`BadgeVariant`] across Inbox and inspector views.
pub const fn score_tier_badge_variant(tier: ScoreTier) -> BadgeVariant {
    match tier {
        ScoreTier::High => BadgeVariant::Success,
        ScoreTier::Mid => BadgeVariant::Warning,
        ScoreTier::Low => BadgeVariant::Subtle,
    }
}

/// Applies the compact quality-tier tooltip (header + top 2–3 contributing reasons) and accessible
/// label to a badge element (`#64`).
pub fn attach_quality_tooltip(el: El, dec: &ApplyDecisionRecord, tier: ScoreTier) -> El {
    let prov = dec.provenance().display_name();
    let header = match dec.score {
        Some(sc) => format!("{} quality · {sc}/100 · {prov}", tier.display_name()),
        None => format!("{} quality · {prov}", tier.display_name()),
    };
    let reasons = dec.tooltip_reasons();
    let a11y_label = if reasons.is_empty() {
        header.clone()
    } else {
        format!("{header} — {}", reasons.join("; "))
    };
    let mut out = el.help(header).label(a11y_label);
    for reason in reasons {
        out = out.help_row(reason);
    }
    out
}

/// Renders a compact **High**, **Mid**, or **Low** quality badge with a subtle indicator for
/// LLM-refined rows and a hover tooltip listing the top 2–3 contributing signals (`#64`).
pub fn quality_tier_badge(
    key: String,
    dec: &ApplyDecisionRecord,
    policy: &ApplyPolicy,
    k: &Kit,
) -> Option<El> {
    let tier = dec.effective_tier(policy)?;
    let mut badge = Badge::new(tier.display_name()).variant(score_tier_badge_variant(tier));
    if dec.llm_refined {
        badge = badge.icon(&ic::PROMPT);
    }
    Some(attach_quality_tooltip(badge.build(k).key(key), dec, tier))
}

/// Renders the static / Stage 2a score badge, quality tier, provenance, sub-scores, top reasons,
/// rationale, and gate/risk flags in inspector rails (`#23`, `#92`).
pub fn decision_score_section(
    keys: ScoreSectionKeys,
    dec: &ApplyDecisionRecord,
    policy: &ApplyPolicy,
    show_risk_flags: bool,
    trailing_action: Option<El>,
    k: &Kit,
) -> El {
    let dec_variant = match dec.decision {
        ApplyDecisionKind::Apply => BadgeVariant::Success,
        ApplyDecisionKind::Review => BadgeVariant::Warning,
        ApplyDecisionKind::Skip => BadgeVariant::Danger,
    };
    let tier = dec.effective_tier(policy);
    let tier_variant = tier
        .map(score_tier_badge_variant)
        .unwrap_or(BadgeVariant::Subtle);
    let prov = dec.provenance();

    let header = row()
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .center_y()
        .child(rail_section_label("SCORE", k))
        .child(spacer())
        .child(
            Badge::new(prov.display_name())
                .variant(if prov.is_llm_refined() {
                    BadgeVariant::Success
                } else {
                    BadgeVariant::Subtle
                })
                .build(k)
                .key(keys.provenance_badge),
        );

    let mut badges_row = row()
        .w_full()
        .min_w(0.0)
        .gap(5.0)
        .center_y()
        .flex_wrap()
        .child(
            Badge::new(dec.decision.display_name())
                .variant(dec_variant)
                .build(k)
                .key(keys.decision_badge),
        );
    if let Some(t) = tier {
        badges_row = badges_row.child(
            Badge::new(t.display_name())
                .variant(tier_variant)
                .build(k)
                .key(keys.tier_badge),
        );
    }
    if let Some(sc) = dec.score {
        badges_row = badges_row.child(
            Badge::new(format!("{sc}/100"))
                .variant(tier_variant)
                .build(k)
                .key(keys.score_badge),
        );
    }

    let mut card = col()
        .key(keys.card)
        .w_full()
        .min_w(0.0)
        .gap(6.0)
        .child(header)
        .child(badges_row);
    if let Some(sub) = &dec.sub_scores {
        card = card.child(
            text(format!(
                "Client {} · Fit {} · Budget {}",
                sub.client_trust, sub.fit, sub.budget
            ))
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .w_full()
            .wrap(),
        );
    }
    if dec.llm_refined
        && let Some(base) = dec.baseline_score
    {
        let base_label = match dec.score {
            Some(refined) => {
                let delta = i16::from(refined) - i16::from(base);
                let sign = if delta > 0 { "+" } else { "" };
                format!("Base {base} ({sign}{delta})")
            }
            None => match dec.baseline_score_tier {
                Some(bt) => format!("Base {base} ({})", bt.display_name()),
                None => format!("Base {base}"),
            },
        };
        let mut parts = vec![base_label];
        if let Some(mode) = dec.refinement_mode {
            let short_mode = match mode {
                radar_core::EstimateExecutionMode::GeminiDecisions => "Decisions",
                radar_core::EstimateExecutionMode::DirectApi => "Gemini API",
                radar_core::EstimateExecutionMode::WebBridge => "Bridge",
            };
            parts.push(short_mode.to_string());
        }
        let mut base_el = text(parts.join(" · "))
            .font(k.ty.small.mono())
            .color(k.c.text_faint)
            .w_full()
            .wrap();
        if let Some(bk) = keys.baseline {
            base_el = base_el.key(bk);
        }
        card = card.child(base_el);
    }
    let summary_text = dec
        .rationale
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToOwned::to_owned)
        .or_else(|| (!dec.top_reasons.is_empty()).then(|| dec.top_reasons.join(" · ")));
    if let Some(rat) = summary_text {
        let mut rat_el = text(rat)
            .font(k.ty.small)
            .color(k.c.text_base)
            .w_full()
            .wrap()
            .dir(Direction::Auto);
        if let Some(rk) = keys.rationale {
            rat_el = rat_el.key(rk);
        }
        card = card.child(rat_el);
    }
    if !dec.gate_failures.is_empty() {
        let mut gates_row = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
        for f in &dec.gate_failures {
            gates_row = gates_row.child(
                Badge::new(f.summary())
                    .variant(BadgeVariant::Danger)
                    .build(k),
            );
        }
        card = card.child(gates_row);
    } else if show_risk_flags && !dec.risk_flags.is_empty() {
        let mut flags_row = row().w_full().min_w(0.0).gap(6.0).flex_wrap();
        for f in &dec.risk_flags {
            flags_row = flags_row.child(
                Badge::new(f.clone())
                    .variant(BadgeVariant::Warning)
                    .build(k),
            );
        }
        card = card.child(flags_row);
    }
    if let Some(act) = trailing_action {
        card = card.child(act);
    }
    card
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_renders_valid_color_and_macos_monochrome_template_bitmaps() {
        for size in [22u32, 44u32] {
            let color_idle = render_tray_rgba(size, false, false);
            let color_unread = render_tray_rgba(size, true, false);
            assert_eq!(color_idle.len(), (size * size * 4) as usize);
            assert_eq!(color_unread.len(), (size * size * 4) as usize);
            assert_ne!(color_idle, color_unread);

            let mono_idle = render_tray_rgba(size, false, true);
            let mono_unread = render_tray_rgba(size, true, true);
            assert_eq!(mono_idle.len(), (size * size * 4) as usize);
            assert_eq!(mono_unread.len(), (size * size * 4) as usize);
            assert_ne!(mono_idle, mono_unread);
            // Monochrome template bitmaps carry alpha-only mask (RGB == 0 everywhere).
            assert!(
                mono_idle
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[0] == 0 && px[1] == 0 && px[2] == 0)
            );
            assert!(mono_idle.as_chunks::<4>().0.iter().any(|px| px[3] > 200));
            assert!(mono_unread.as_chunks::<4>().0.iter().any(|px| px[3] > 200));
        }

        let icon = tray_icon_rgba(true);
        assert_eq!(icon.template, cfg!(target_os = "macos"));
    }

    #[test]
    fn theme_mode_maps_to_native_color_scheme() {
        assert_eq!(
            theme_mode_to_color_scheme(ThemeMode::Auto),
            rune::ColorScheme::System
        );
        assert_eq!(
            theme_mode_to_color_scheme(ThemeMode::Light),
            rune::ColorScheme::Light
        );
        assert_eq!(
            theme_mode_to_color_scheme(ThemeMode::Dark),
            rune::ColorScheme::Dark
        );
    }
}
