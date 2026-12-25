//! Native system appearance for the compact Finder-inspired Studio surfaces.
//!
//! The theme has no stored user override. GPUI observes the OS window appearance
//! on macOS and Windows. Accessibility preferences are read from the platform
//! before rendering/transitions; an unavailable motion preference disables
//! nonessential animation. No system preference is ever changed.

use gpui::{Context, Subscription, Window, WindowAppearance};
use std::time::Duration;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ThemeAppearance {
    Light,
    Dark,
}

impl From<WindowAppearance> for ThemeAppearance {
    fn from(value: WindowAppearance) -> Self {
        match value {
            WindowAppearance::Light | WindowAppearance::VibrantLight => Self::Light,
            WindowAppearance::Dark | WindowAppearance::VibrantDark => Self::Dark,
        }
    }
}

impl ThemeAppearance {
    pub const fn palette(self) -> StudioPalette {
        match self {
            Self::Light => StudioPalette::light(),
            Self::Dark => StudioPalette::dark(),
        }
    }
}

/// Neutral, Finder-inspired Studio color tokens. Opaque fields are packed RGB
/// (0xRRGGBB). Only `nav_selected` and `shadow` retain packed CSS RGBA
/// (0xRRGGBBAA); pass those through GPUI's rgba rather than rgb.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct StudioPalette {
    pub bg: u32,
    pub surface: u32,
    pub panel: u32,
    pub line: u32,
    pub control_border: u32,
    pub focus_border: u32,
    pub focus_bg: u32,
    pub text: u32,
    pub muted: u32,
    /// Intended for low-emphasis decorative material, not essential text.
    pub low: u32,
    /// Accent foreground for icons and text. Use row_selected and its text
    /// token for filled primary actions to keep readable contrast.
    pub accent: u32,
    pub accent_bg: u32,
    pub error: u32,
    pub success: u32,
    pub warning: u32,
    pub nav_start: u32,
    pub nav_mid: u32,
    pub nav_end: u32,
    pub sidebar_mid_stop: f32,
    pub nav_selected: u32,
    pub row_selected: u32,
    pub row_selected_text: u32,
    pub paper: u32,
    pub soft: u32,
    pub pill: u32,
    pub shadow: u32,
}

impl StudioPalette {
    pub const fn light() -> Self {
        Self {
            bg: 0xf7f7f8,
            surface: 0xffffff,
            panel: 0xf4f4f5,
            line: 0xd9d9dc,
            control_border: 0x69696e,
            focus_border: 0x0054ad,
            focus_bg: 0xe6effb,
            text: 0x202022,
            muted: 0x57575b,
            low: 0x727277,
            accent: 0x0059b8,
            accent_bg: 0xe6effb,
            error: 0xa63340,
            success: 0x176d43,
            warning: 0x855000,
            nav_start: 0xededf0,
            nav_mid: 0xededf0,
            nav_end: 0xededf0,
            sidebar_mid_stop: 0.5,
            nav_selected: 0x0000000e,
            row_selected: 0x0059b8,
            row_selected_text: 0xffffff,
            paper: 0xffffff,
            soft: 0xf2f2f3,
            pill: 0xe8e8ea,
            shadow: 0x00000020,
        }
    }

    pub const fn dark() -> Self {
        Self {
            bg: 0x1f1f21,
            surface: 0x1f1f21,
            panel: 0x28282a,
            line: 0x414143,
            control_border: 0x98989d,
            focus_border: 0x77b1ff,
            focus_bg: 0x283952,
            text: 0xf4f4f5,
            muted: 0xb9b9be,
            low: 0x929297,
            accent: 0x6eaeff,
            accent_bg: 0x283952,
            error: 0xff9a9f,
            success: 0x75d7a3,
            warning: 0xffcb79,
            nav_start: 0x252527,
            nav_mid: 0x252527,
            nav_end: 0x252527,
            sidebar_mid_stop: 0.5,
            nav_selected: 0xffffff18,
            row_selected: 0x0059b8,
            row_selected_text: 0xffffff,
            paper: 0x2b2b2d,
            soft: 0x29292b,
            pill: 0x3e3e40,
            shadow: 0x00000060,
        }
    }

    /// Preserve normal reference tokens unless the actual OS explicitly
    /// requests stronger contrast. Increase boundaries and textual contrast;
    /// this is not a claim of accessibility certification of every screen.
    pub const fn increased_contrast(mut self, theme: ThemeAppearance) -> Self {
        match theme {
            ThemeAppearance::Light => {
                self.line = 0x6a6a6c;
                self.control_border = 0x4e4e50;
                self.focus_border = 0x00448e;
                self.accent = 0x00448e;
                self.muted = 0x353538;
                self.low = 0x57575a;
            }
            ThemeAppearance::Dark => {
                self.line = 0x96969a;
                self.control_border = 0xb1b1b5;
                self.focus_border = 0x9bcaff;
                self.accent = 0x9bcaff;
                self.muted = 0xe2e2e4;
                self.low = 0xc4c4c7;
            }
        }
        self
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MotionPreference {
    Standard,
    Reduced,
    Unavailable,
}

/// Contextual transitions only, not continuous decorative motion.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum MotionRole {
    Selection,
    Navigation,
    Sheet,
}

impl MotionPreference {
    /// Short native context transitions; no delay or large spatial motion
    /// when the OS requests reduced motion or the preference is unavailable.
    pub const fn duration(self, role: MotionRole) -> Duration {
        if !matches!(self, Self::Standard) {
            return Duration::ZERO;
        }
        Duration::from_millis(match role {
            MotionRole::Selection => 90,
            MotionRole::Navigation => 140,
            MotionRole::Sheet => 160,
        })
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum DisplayPreference {
    Standard,
    Increased,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum TransparencyPreference {
    Standard,
    Reduced,
    Unavailable,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct AppearancePreferences {
    pub motion: MotionPreference,
    pub contrast: DisplayPreference,
    pub transparency: TransparencyPreference,
}

impl AppearancePreferences {
    #[cfg(any(test, not(any(target_os = "macos", target_os = "windows"))))]
    pub const fn unavailable() -> Self {
        Self {
            motion: MotionPreference::Unavailable,
            contrast: DisplayPreference::Unavailable,
            transparency: TransparencyPreference::Unavailable,
        }
    }

    fn from_platform_values(
        reduce_motion: Option<bool>,
        high_contrast: Option<bool>,
        reduce_transparency: Option<bool>,
    ) -> Self {
        Self {
            motion: match reduce_motion {
                Some(true) => MotionPreference::Reduced,
                Some(false) => MotionPreference::Standard,
                None => MotionPreference::Unavailable,
            },
            contrast: match high_contrast {
                Some(true) => DisplayPreference::Increased,
                Some(false) => DisplayPreference::Standard,
                None => DisplayPreference::Unavailable,
            },
            transparency: match reduce_transparency {
                Some(true) => TransparencyPreference::Reduced,
                Some(false) => TransparencyPreference::Standard,
                None => TransparencyPreference::Unavailable,
            },
        }
    }
}

#[cfg(target_os = "macos")]
fn read_preferences() -> AppearancePreferences {
    // Safe AppKit bindings to the actual Accessibility > Display settings.
    // Called from the GPUI main-thread render/transition path.
    let workspace = objc2_app_kit::NSWorkspace::sharedWorkspace();
    AppearancePreferences::from_platform_values(
        Some(workspace.accessibilityDisplayShouldReduceMotion()),
        Some(workspace.accessibilityDisplayShouldIncreaseContrast()),
        Some(workspace.accessibilityDisplayShouldReduceTransparency()),
    )
}

#[cfg(target_os = "windows")]
fn read_preferences() -> AppearancePreferences {
    use windows::UI::ViewManagement::{AccessibilitySettings, UISettings};
    // Safe WinRT read-only accessors. An unavailable service or property
    // does not silently enable motion.
    let settings = UISettings::new().ok();
    let reduce_motion = settings
        .as_ref()
        .and_then(|settings| settings.AnimationsEnabled().ok())
        .map(|enabled| !enabled);
    let reduce_transparency = settings
        .as_ref()
        .and_then(|settings| settings.AdvancedEffectsEnabled().ok())
        .map(|enabled| !enabled);
    let high_contrast = AccessibilitySettings::new()
        .ok()
        .and_then(|settings| settings.HighContrast().ok());
    AppearancePreferences::from_platform_values(reduce_motion, high_contrast, reduce_transparency)
}

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
fn read_preferences() -> AppearancePreferences {
    AppearancePreferences::unavailable()
}

/// A current OS snapshot, never a saved application theme preference.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct SystemAppearance {
    theme: ThemeAppearance,
    preferences: AppearancePreferences,
}

impl SystemAppearance {
    pub fn from_window(window: &Window) -> Self {
        Self {
            theme: window.appearance().into(),
            preferences: read_preferences(),
        }
    }

    pub const fn theme(&self) -> ThemeAppearance {
        self.theme
    }

    pub const fn preferences(&self) -> AppearancePreferences {
        self.preferences
    }

    pub const fn palette(&self) -> StudioPalette {
        let palette = self.theme.palette();
        if matches!(self.preferences.contrast, DisplayPreference::Increased) {
            palette.increased_contrast(self.theme)
        } else {
            palette
        }
    }

    /// Refresh on GPUI appearance notifications, render and before a
    /// contextual transition. Accessibility options are queried again rather
    /// than cached indefinitely; no background timer or manual override.
    pub fn refresh(&mut self, window: &Window) -> bool {
        let next = Self::from_window(window);
        let changed = *self != next;
        *self = next;
        changed
    }
}

/// Register the GPUI native WindowAppearance observer. Keep the returned
/// subscription for the window lifetime (or detach it into the entity), and
/// call cx.notify() when the refreshed state changes.
pub fn observe<T: 'static>(
    window: &mut Window,
    cx: &Context<T>,
    callback: impl FnMut(&mut T, &mut Window, &mut Context<T>) + 'static,
) -> Subscription {
    cx.observe_window_appearance(window, callback)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_each_gpui_system_appearance() {
        assert_eq!(
            ThemeAppearance::from(WindowAppearance::Light),
            ThemeAppearance::Light
        );
        assert_eq!(
            ThemeAppearance::from(WindowAppearance::VibrantLight),
            ThemeAppearance::Light
        );
        assert_eq!(
            ThemeAppearance::from(WindowAppearance::Dark),
            ThemeAppearance::Dark
        );
        assert_eq!(
            ThemeAppearance::from(WindowAppearance::VibrantDark),
            ThemeAppearance::Dark
        );
    }

    #[test]
    fn finder_neutral_surfaces_and_blue_accents_match_both_palettes() {
        let light = StudioPalette::light();
        let dark = StudioPalette::dark();
        assert_eq!(
            (light.surface, light.text, light.accent, light.nav_selected),
            (0xffffff, 0x202022, 0x0059b8, 0x0000000e)
        );
        assert_eq!(
            (dark.surface, dark.text, dark.accent, dark.nav_selected),
            (0x1f1f21, 0xf4f4f5, 0x6eaeff, 0xffffff18)
        );
        assert_eq!((dark.panel, dark.pill), (0x28282a, 0x3e3e40));
        for (palette, sidebar) in [(light, 0xededf0), (dark, 0x252527)] {
            assert_eq!(
                (palette.nav_start, palette.nav_mid, palette.nav_end),
                (sidebar, sidebar, sidebar)
            );
            for token in [
                palette.bg,
                palette.surface,
                palette.panel,
                palette.paper,
                palette.soft,
                palette.pill,
                sidebar,
            ] {
                let channels = [(token >> 16) & 255, (token >> 8) & 255, token & 255];
                assert!(channels.iter().max().unwrap() - channels.iter().min().unwrap() <= 3);
            }
        }
    }

    #[test]
    fn accessibility_options_are_independent_and_fail_conservatively() {
        let value = AppearancePreferences::from_platform_values(Some(true), Some(true), None);
        assert_eq!(value.motion, MotionPreference::Reduced);
        assert_eq!(value.contrast, DisplayPreference::Increased);
        assert_eq!(value.transparency, TransparencyPreference::Unavailable);
        assert_eq!(
            AppearancePreferences::from_platform_values(None, None, None),
            AppearancePreferences::unavailable()
        );
        assert_eq!(
            AppearancePreferences::from_platform_values(Some(false), Some(false), Some(false))
                .motion,
            MotionPreference::Standard
        );
        for role in [
            MotionRole::Selection,
            MotionRole::Navigation,
            MotionRole::Sheet,
        ] {
            assert_eq!(MotionPreference::Reduced.duration(role), Duration::ZERO);
            assert_eq!(MotionPreference::Unavailable.duration(role), Duration::ZERO);
            assert!(MotionPreference::Standard.duration(role) <= Duration::from_millis(160));
        }
    }

    fn relative_luminance(rgb: u32) -> f64 {
        let linear = |channel: u32| {
            let value = f64::from(channel) / 255.0;
            if value <= 0.04045 {
                value / 12.92
            } else {
                ((value + 0.055) / 1.055).powf(2.4)
            }
        };
        0.2126 * linear((rgb >> 16) & 255)
            + 0.7152 * linear((rgb >> 8) & 255)
            + 0.0722 * linear(rgb & 255)
    }

    fn contrast(a: u32, b: u32) -> f64 {
        let a = relative_luminance(a);
        let b = relative_luminance(b);
        (a.max(b) + 0.05) / (a.min(b) + 0.05)
    }

    #[test]
    fn actual_control_and_focus_borders_have_three_to_one_contrast() {
        for theme in [ThemeAppearance::Light, ThemeAppearance::Dark] {
            for palette in [theme.palette(), theme.palette().increased_contrast(theme)] {
                for bg in [
                    palette.surface,
                    palette.panel,
                    palette.paper,
                    palette.soft,
                    palette.focus_bg,
                    palette.nav_start,
                    palette.nav_mid,
                    palette.nav_end,
                ] {
                    assert!(contrast(palette.control_border, bg) >= 3.0);
                    assert!(contrast(palette.focus_border, bg) >= 3.0);
                }
            }
        }
    }

    #[test]
    fn essential_text_and_filled_primary_actions_have_readable_contrast() {
        for theme in [ThemeAppearance::Light, ThemeAppearance::Dark] {
            for palette in [theme.palette(), theme.palette().increased_contrast(theme)] {
                for bg in [
                    palette.bg,
                    palette.surface,
                    palette.panel,
                    palette.paper,
                    palette.soft,
                    palette.pill,
                    palette.nav_start,
                    palette.accent_bg,
                    palette.focus_bg,
                ] {
                    for foreground in [
                        palette.text,
                        palette.muted,
                        palette.accent,
                        palette.error,
                        palette.success,
                        palette.warning,
                    ] {
                        assert!(contrast(foreground, bg) >= 4.5);
                    }
                    assert!(contrast(palette.control_border, bg) >= 3.0);
                    assert!(contrast(palette.focus_border, bg) >= 3.0);
                }
                assert!(contrast(palette.row_selected_text, palette.row_selected) >= 4.5);
            }
        }
    }

    #[test]
    fn normal_palette_is_unmodified_and_increased_contrast_is_explicit() {
        for theme in [ThemeAppearance::Light, ThemeAppearance::Dark] {
            let normal = SystemAppearance {
                theme,
                preferences: AppearancePreferences::unavailable(),
            };
            assert_eq!(normal.palette(), theme.palette());
            let high = SystemAppearance {
                theme,
                preferences: AppearancePreferences {
                    contrast: DisplayPreference::Increased,
                    ..normal.preferences
                },
            };
            assert_eq!(high.palette().surface, normal.palette().surface);
            assert_ne!(
                high.palette().control_border,
                normal.palette().control_border
            );
            assert_ne!(high.palette().muted, normal.palette().muted);
        }
    }
}
