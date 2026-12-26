use radar_core::{HealthStatus, Platform, ThemeMode};
use rune::{Align, Color, El, Icon, TextStyle, TrayIcon, col, el, icon, row, text};
use rune_kit::{
    Button, ButtonSkin, ButtonVariant, ControlSize, DialogMetrics, Kit, SegmentedLook,
    SegmentedMetrics,
};
use std::sync::OnceLock;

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

/// Shared tab pill button used across **Applications**, **Inbox**, and **Notes**.
pub fn tab_pill<S: 'static>(
    key: &'static str,
    label: &'static str,
    active: bool,
    k: &Kit,
    on_press: impl Fn(&mut S) + 'static,
) -> El {
    Button::new(label)
        .variant(if active {
            ButtonVariant::Neutral
        } else {
            ButtonVariant::GhostMuted
        })
        .control_size(ControlSize::Small)
        .pressed(active)
        .on_press(on_press)
        .build(k)
        .key(key)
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

/// Returns OpenCode's resolved `rune-kit` token bundle for dark or light appearance,
/// keeping `Dialog` surfaces aligned with the app's own `k.c.page` background.
pub fn kit(dark: bool) -> &'static Kit {
    static DARK: OnceLock<Kit> = OnceLock::new();
    static LIGHT: OnceLock<Kit> = OnceLock::new();
    let cell = if dark { &DARK } else { &LIGHT };
    cell.get_or_init(|| {
        let base = rune_theme_opencode::kit(dark);
        let mut k = base.clone();
        k.metrics.dialog = Some(DialogMetrics {
            fill: Some(base.c.page),
            border_width: 0.5,
            border_color: Some(base.c.border_base),
            ..DialogMetrics::kit(base)
        });
        k
    })
}

/// Returns a cloned `Kit` configured with native pill `SegmentedControl` metrics.
pub fn pill_kit(base: &Kit, height: f32, padding_x: f32) -> Kit {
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

/// Generates a 44×44 RGBA radar ring-and-dot tray icon tuned for both dark and light KDE panels.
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
    pub fn neutral(k: &Kit) -> Self {
        Self {
            fill: k.c.layer_02,
            hover: k.c.hover,
            pressed: k.c.layer_03,
            border: k.c.border_muted,
            border_width: 0.75,
            divider: k.c.border_muted,
            ink: k.c.text_base,
            icon: k.c.icon_base,
        }
    }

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
