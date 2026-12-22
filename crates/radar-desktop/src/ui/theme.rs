use radar_core::{HealthStatus, Platform, TriageStatus};
use rune::tok;
use rune::{Color, TextStyle, TrayIcon, hex};

pub const MICRO: TextStyle = TextStyle::new(11.0, 500.0);
pub const HEADING: TextStyle = TextStyle::new(16.0, 600.0);

/// Semantic color tokens layered on top of `rune::tok::Theme`.
#[derive(Clone, Copy)]
pub struct Palette {
    pub theme: tok::Theme,
    pub dark: bool,
    pub sidebar_bg: Color,
    pub surface_alt: Color,
    pub selected_bg: Color,
    pub border_subtle: Color,
    pub accent: Color,
    pub accent_soft: Color,
    pub success: Color,
    pub success_soft: Color,
    pub warning: Color,
    pub warning_soft: Color,
    pub danger: Color,
    pub danger_soft: Color,
    pub muted_soft: Color,
    pub on_accent: Color,
}

impl Palette {
    pub fn for_mode(dark: bool) -> Self {
        let theme = tok::theme(dark);
        if dark {
            Self {
                theme,
                dark,
                sidebar_bg: hex("#15181f").unwrap(),
                surface_alt: hex("#1f242e").unwrap(),
                selected_bg: hex("#23324a").unwrap(),
                border_subtle: hex("#2a3140").unwrap(),
                accent: hex("#3b82f6").unwrap(),
                accent_soft: hex("#1e2f4a").unwrap(),
                success: hex("#34d399").unwrap(),
                success_soft: hex("#14332a").unwrap(),
                warning: hex("#fbbf24").unwrap(),
                warning_soft: hex("#382b12").unwrap(),
                danger: hex("#f87171").unwrap(),
                danger_soft: hex("#3c1b1d").unwrap(),
                muted_soft: hex("#252a34").unwrap(),
                on_accent: hex("#ffffff").unwrap(),
            }
        } else {
            Self {
                theme,
                dark,
                sidebar_bg: hex("#f3f4f6").unwrap(),
                surface_alt: hex("#f9fafb").unwrap(),
                selected_bg: hex("#dbeafe").unwrap(),
                border_subtle: hex("#e5e7eb").unwrap(),
                accent: hex("#2563eb").unwrap(),
                accent_soft: hex("#eff6ff").unwrap(),
                success: hex("#059669").unwrap(),
                success_soft: hex("#ecfdf5").unwrap(),
                warning: hex("#d97706").unwrap(),
                warning_soft: hex("#fffbeb").unwrap(),
                danger: hex("#dc2626").unwrap(),
                danger_soft: hex("#fef2f2").unwrap(),
                muted_soft: hex("#e5e7eb").unwrap(),
                on_accent: hex("#ffffff").unwrap(),
            }
        }
    }

    pub fn platform_colors(self, platform: Platform) -> (Color, Color) {
        match (platform, self.dark) {
            (Platform::Mostaql, true) => (hex("#60a5fa").unwrap(), hex("#172554").unwrap()),
            (Platform::Mostaql, false) => (hex("#1d4ed8").unwrap(), hex("#dbeafe").unwrap()),
            (Platform::Khamsat, true) => (hex("#34d399").unwrap(), hex("#064e3b").unwrap()),
            (Platform::Khamsat, false) => (hex("#047857").unwrap(), hex("#d1fae5").unwrap()),
            (Platform::Nafezly, true) => (hex("#a78bfa").unwrap(), hex("#2e1065").unwrap()),
            (Platform::Nafezly, false) => (hex("#6d28d9").unwrap(), hex("#ede9fe").unwrap()),
            (Platform::Kafiil, true) => (hex("#fbbf24").unwrap(), hex("#451a03").unwrap()),
            (Platform::Kafiil, false) => (hex("#b45309").unwrap(), hex("#fef3c7").unwrap()),
        }
    }

    pub fn health_colors(self, status: HealthStatus) -> (Color, Color) {
        match status {
            HealthStatus::Healthy => (self.success, self.success_soft),
            HealthStatus::Backoff => (self.warning, self.warning_soft),
            HealthStatus::Warning => (self.danger, self.danger_soft),
            HealthStatus::Idle | HealthStatus::Disabled => {
                (self.theme.text_secondary, self.muted_soft)
            }
        }
    }

    pub fn triage_colors(self, status: TriageStatus) -> (Color, Color) {
        match status {
            TriageStatus::Unread => (self.accent, self.accent_soft),
            TriageStatus::Saved => (self.warning, self.warning_soft),
            TriageStatus::Applied => (self.success, self.success_soft),
            TriageStatus::Dismissed => (self.theme.text_secondary, self.muted_soft),
        }
    }
}

/// Generates a 44×44 RGBA radar ring-and-dot tray icon.
/// Shows an accent notification dot in the top-right when `has_unread` is true.
pub fn tray_icon_rgba(has_unread: bool) -> TrayIcon {
    const SIZE: u32 = 44;
    let center = (SIZE as f32 - 1.0) * 0.5;
    let base_rgb = [235u8, 240, 248];
    let dot_rgb = [59u8, 130, 246];
    let badge_rgb = [239u8, 68, 68];
    let mut pixels = vec![0u8; (SIZE * SIZE * 4) as usize];

    for y in 0..SIZE {
        for x in 0..SIZE {
            let dx = x as f32 - center;
            let dy = y as f32 - center;
            let dist = (dx * dx + dy * dy).sqrt();
            let outer_ring = (1.6 - (dist - 14.0).abs()).clamp(0.0, 1.0);
            let inner_ring = (1.3 - (dist - 8.5).abs()).clamp(0.0, 1.0);
            let core_dot = (4.0 - dist).clamp(0.0, 1.0);

            let mut r = base_rgb[0] as f32;
            let mut g = base_rgb[1] as f32;
            let mut b = base_rgb[2] as f32;
            let mut a = outer_ring.max(inner_ring * 0.85);

            if core_dot > a {
                r = dot_rgb[0] as f32;
                g = dot_rgb[1] as f32;
                b = dot_rgb[2] as f32;
                a = core_dot;
            }

            if has_unread {
                let bdx = x as f32 - 34.0;
                let bdy = y as f32 - 10.0;
                let bdist = (bdx * bdx + bdy * bdy).sqrt();
                let badge = (6.8 - bdist).clamp(0.0, 1.0);
                if badge > 0.05 {
                    r = badge_rgb[0] as f32;
                    g = badge_rgb[1] as f32;
                    b = badge_rgb[2] as f32;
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
