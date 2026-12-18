//! Spiral Browser — Theme Engine
//!
//! Theme engine for the Spiral Browser.
//!
//! [`ThemeMode::System`] resolves against the operating
//! system's appearance preference: [`ThemeEngine::new`]
//! probes it with [`detect_system_preference`] at
//! construction, and a windowed shell can push updates
//! through [`ThemeEngine::set_system_preference`] when
//! the OS reports a change (or inject its own probe via
//! [`ThemeEngine::with_system_preference`]). When no
//! probe answers, the preference falls back to light —
//! the historical stub returned dark tokens for
//! `System`, which was never reachable through
//! [`ThemeEngine::new`] and never consumed.

use serde::{Deserialize, Serialize};
use spiral_core::{AccentColor, BrowserConfig};

/// Theme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
    System,
}

/// The operating system's light/dark appearance
/// preference, as reported by [`detect_system_preference`]
/// or injected by the shell.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SystemPreference {
    Light,
    Dark,
}

/// Probe the operating system's appearance preference.
///
/// Platform probes, best-effort and never panicking:
///
/// - macOS: `defaults read -g AppleInterfaceStyle`
///   (`Dark` when dark mode is on; the key is absent —
///   and the command fails with empty output — in light
///   mode).
/// - Linux: `gsettings get org.gnome.desktop.interface
///   color-scheme` (contains `dark` in dark mode).
/// - Windows: the `AppsUseLightTheme` registry value
///   under the current user's Personalize key (`0x0` is
///   dark).
///
/// Anything unrecognised or unavailable falls back to
/// [`SystemPreference::Light`]: headless and CI
/// environments have no appearance to report, and
/// tests should inject a preference explicitly rather
/// than depend on the host.
#[must_use]
pub fn detect_system_preference() -> SystemPreference {
    probe_system_preference().unwrap_or(SystemPreference::Light)
}

#[cfg(target_os = "macos")]
fn probe_system_preference() -> Option<SystemPreference> {
    let text = run_probe("/usr/bin/defaults", &["read", "-g", "AppleInterfaceStyle"])?;
    Some(if text.trim() == "Dark" {
        SystemPreference::Dark
    } else {
        SystemPreference::Light
    })
}

#[cfg(target_os = "linux")]
fn probe_system_preference() -> Option<SystemPreference> {
    let text = run_probe(
        "gsettings",
        &["get", "org.gnome.desktop.interface", "color-scheme"],
    )?;
    Some(if text.to_ascii_lowercase().contains("dark") {
        SystemPreference::Dark
    } else {
        SystemPreference::Light
    })
}

#[cfg(target_os = "windows")]
fn probe_system_preference() -> Option<SystemPreference> {
    let text = run_probe(
        "reg",
        &[
            "query",
            r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "/v",
            "AppsUseLightTheme",
        ],
    )?;
    // Output carries the value as a hex token: 0x0 is
    // dark, 0x1 is light.
    let token = text
        .split_whitespace()
        .find(|t| t.starts_with("0x"))
        .and_then(|t| u32::from_str_radix(&t[2..], 16).ok())?;
    match token {
        0 => Some(SystemPreference::Dark),
        1 => Some(SystemPreference::Light),
        _ => None,
    }
}

#[cfg(not(any(target_os = "macos", target_os = "linux", target_os = "windows")))]
fn probe_system_preference() -> Option<SystemPreference> {
    None
}

/// Run a probe command and return its stdout as text.
/// `None` when the command cannot run at all; a
/// non-zero exit still yields its (possibly empty)
/// stdout, which macOS light mode relies on.
fn run_probe(program: &str, args: &[&str]) -> Option<String> {
    let output = std::process::Command::new(program)
        .args(args)
        .output()
        .ok()?;
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

/// Theme tokens.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ThemeTokens {
    /// Background primary color.
    pub bg_primary: String,
    /// Background secondary color.
    pub bg_secondary: String,
    /// Text primary color.
    pub text_primary: String,
    /// Text secondary color.
    pub text_secondary: String,
    /// Accent color.
    pub accent: String,
    /// Border color.
    pub border: String,
    /// Shadow color.
    pub shadow: String,
}

/// Theme engine.
pub struct ThemeEngine {
    /// Current theme mode.
    mode: ThemeMode,
    /// Current accent color.
    accent: AccentColor,
    /// Last probed or injected system preference,
    /// consulted while `mode` is `System`.
    system_preference: SystemPreference,
}

impl ThemeEngine {
    /// Create a new theme engine, probing the system
    /// preference for [`ThemeMode::System`] resolution.
    pub fn new(config: &BrowserConfig) -> Self {
        Self::with_system_preference(config, detect_system_preference())
    }

    /// Create a theme engine with an explicitly
    /// injected system preference — for shells that
    /// probe the OS themselves and for tests that must
    /// not depend on the host's appearance.
    pub fn with_system_preference(config: &BrowserConfig, preference: SystemPreference) -> Self {
        Self {
            mode: if config.dark_mode {
                ThemeMode::Dark
            } else {
                ThemeMode::Light
            },
            accent: config.accent_color,
            system_preference: preference,
        }
    }

    /// The system preference currently in effect.
    #[must_use]
    pub fn system_preference(&self) -> SystemPreference {
        self.system_preference
    }

    /// Update the system preference (e.g. when the OS
    /// reports an appearance change).
    pub fn set_system_preference(&mut self, preference: SystemPreference) {
        self.system_preference = preference;
    }

    /// The concrete mode after resolving `System`
    /// against the current system preference.
    #[must_use]
    pub fn resolved_mode(&self) -> ThemeMode {
        match self.mode {
            ThemeMode::System => match self.system_preference {
                SystemPreference::Dark => ThemeMode::Dark,
                SystemPreference::Light => ThemeMode::Light,
            },
            mode => mode,
        }
    }

    /// Get theme tokens for the current theme.
    pub fn tokens(&self) -> ThemeTokens {
        match self.resolved_mode() {
            ThemeMode::Dark => self.dark_tokens(),
            ThemeMode::Light => self.light_tokens(),
            // `resolved_mode` never returns `System`;
            // resolve defensively to the preference.
            ThemeMode::System => match self.system_preference {
                SystemPreference::Dark => self.dark_tokens(),
                SystemPreference::Light => self.light_tokens(),
            },
        }
    }

    /// Get dark theme tokens.
    fn dark_tokens(&self) -> ThemeTokens {
        let accent = self.accent_color_hex();
        ThemeTokens {
            bg_primary: "#1a1b26".to_string(),
            bg_secondary: "#24283b".to_string(),
            text_primary: "#c0caf5".to_string(),
            text_secondary: "#a9b1d6".to_string(),
            accent,
            border: "#3b4261".to_string(),
            shadow: "#000000".to_string(),
        }
    }

    /// Get light theme tokens.
    fn light_tokens(&self) -> ThemeTokens {
        let accent = self.accent_color_hex();
        ThemeTokens {
            bg_primary: "#ffffff".to_string(),
            bg_secondary: "#f5f5f5".to_string(),
            text_primary: "#1a1b26".to_string(),
            text_secondary: "#4c566a".to_string(),
            accent,
            border: "#e0e0e0".to_string(),
            shadow: "#000000".to_string(),
        }
    }

    /// Get accent color hex value.
    fn accent_color_hex(&self) -> String {
        match self.accent {
            AccentColor::Indigo => "#6366f1".to_string(),
            AccentColor::Violet => "#8b5cf6".to_string(),
            AccentColor::Emerald => "#10b981".to_string(),
            AccentColor::Sky => "#0ea5e9".to_string(),
            AccentColor::Amber => "#f59e0b".to_string(),
            AccentColor::Rose => "#f43f5e".to_string(),
        }
    }

    /// Set theme mode.
    pub fn set_mode(&mut self, mode: ThemeMode) {
        self.mode = mode;
    }

    /// Set accent color.
    pub fn set_accent(&mut self, accent: AccentColor) {
        self.accent = accent;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use spiral_core::BrowserConfig;

    #[test]
    fn test_theme_engine_default() {
        let config = BrowserConfig::default();
        let engine = ThemeEngine::new(&config);
        assert_eq!(engine.mode, ThemeMode::Dark);
    }

    #[test]
    fn test_dark_tokens() {
        let config = BrowserConfig::default();
        let engine = ThemeEngine::new(&config);
        let tokens = engine.tokens();
        assert_eq!(tokens.bg_primary, "#1a1b26");
    }

    #[test]
    fn test_light_tokens() {
        let config = BrowserConfig {
            dark_mode: false,
            ..Default::default()
        };
        let engine = ThemeEngine::new(&config);
        let tokens = engine.tokens();
        assert_eq!(tokens.bg_primary, "#ffffff");
    }

    #[test]
    fn test_accent_color() {
        let config = BrowserConfig {
            accent_color: AccentColor::Violet,
            ..Default::default()
        };
        let engine = ThemeEngine::new(&config);
        let tokens = engine.tokens();
        assert_eq!(tokens.accent, "#8b5cf6");
    }

    #[test]
    fn system_mode_follows_injected_dark_preference() {
        let config = BrowserConfig::default();
        let mut engine = ThemeEngine::with_system_preference(&config, SystemPreference::Dark);
        engine.set_mode(ThemeMode::System);
        assert_eq!(engine.resolved_mode(), ThemeMode::Dark);
        assert_eq!(engine.tokens().bg_primary, "#1a1b26");
    }

    #[test]
    fn system_mode_follows_injected_light_preference() {
        let config = BrowserConfig::default();
        let mut engine = ThemeEngine::with_system_preference(&config, SystemPreference::Light);
        engine.set_mode(ThemeMode::System);
        assert_eq!(engine.resolved_mode(), ThemeMode::Light);
        assert_eq!(engine.tokens().bg_primary, "#ffffff");
    }

    #[test]
    fn system_preference_update_flips_system_tokens() {
        let config = BrowserConfig::default();
        let mut engine = ThemeEngine::with_system_preference(&config, SystemPreference::Light);
        engine.set_mode(ThemeMode::System);
        assert_eq!(engine.system_preference(), SystemPreference::Light);
        engine.set_system_preference(SystemPreference::Dark);
        assert_eq!(engine.system_preference(), SystemPreference::Dark);
        assert_eq!(engine.tokens().bg_primary, "#1a1b26");
        // Explicit modes ignore the preference.
        engine.set_mode(ThemeMode::Light);
        assert_eq!(engine.resolved_mode(), ThemeMode::Light);
        assert_eq!(engine.tokens().bg_primary, "#ffffff");
    }

    #[test]
    fn detect_system_preference_returns_a_preference() {
        // Host-dependent by nature: only the contract
        // (a total, non-panicking probe) is pinned here;
        // the resolution logic is pinned by injection.
        match detect_system_preference() {
            SystemPreference::Light | SystemPreference::Dark => {}
        }
    }
}
