//! Device identity formatting, OS labeling, WA Web version parsing, and platform mapping.

use serde::{Deserialize, Serialize};
use whatsapp_rust::waproto::whatsapp::device_props::PlatformType;

use crate::error::{AppError, AppResult};

/// Default base device label shown in WhatsApp -> Linked Devices.
pub const DEFAULT_DEVICE_NAME: &str = "whatsapp-mcp-rs";

/// Maximum characters taken from the auto-detected host name for `[tag]`.
pub const AUTO_HOST_TAG_MAX_LEN: usize = 4;

/// Maximum characters allowed for an explicit `--device-tag` override.
pub const CUSTOM_DEVICE_TAG_MAX_LEN: usize = 12;

/// Sanitizes a hostname or custom tag into a compact lowercase token.
pub fn format_device_tag(raw: &str, max_len: usize) -> Option<String> {
    let short = raw.trim().split('.').next().unwrap_or("");
    let tag: String = short
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .take(max_len)
        .map(|c| c.to_ascii_lowercase())
        .collect();
    if tag.is_empty() { None } else { Some(tag) }
}

/// Human-readable OS display label matching WhatsApp Linked Devices conventions.
pub fn current_os_display_name() -> &'static str {
    match std::env::consts::OS {
        "linux" => "Linux",
        "macos" => "macOS",
        "windows" => "Windows",
        "freebsd" => "FreeBSD",
        other => other,
    }
}

/// Resolves the device label shown in WhatsApp -> Linked Devices using the current OS.
///
/// - Default (neither `--device-name` nor `--device-tag`): `whatsapp-mcp-rs (<OS>) [<4-char-host>]`
///   (for example `whatsapp-mcp-rs (Linux) [work]` or `whatsapp-mcp-rs (macOS) [lab]`).
/// - `--device-tag <tag>`: appends `[<tag>]`; pass `""` or `"none"` to omit the bracket tag.
/// - `--device-name <name>` without `--device-tag`: uses `<name>` verbatim.
/// - `--device-name <name>` with `--device-tag <tag>`: formats `<name> [<tag>]`.
pub fn resolve_device_name(
    custom_name: Option<&str>,
    custom_tag: Option<&str>,
    detected_hostname: Option<&str>,
) -> String {
    resolve_device_name_with_os(
        custom_name,
        custom_tag,
        detected_hostname,
        Some(current_os_display_name()),
    )
}

/// Pure testable variant of [`resolve_device_name`] accepting an explicit OS display label.
pub fn resolve_device_name_with_os(
    custom_name: Option<&str>,
    custom_tag: Option<&str>,
    detected_hostname: Option<&str>,
    os_name: Option<&str>,
) -> String {
    let explicit_name = custom_name.map(str::trim).filter(|s| !s.is_empty());
    let base = match explicit_name {
        Some(name) => name.to_string(),
        None => match os_name.map(str::trim).filter(|s| !s.is_empty()) {
            Some(os) => format!("{DEFAULT_DEVICE_NAME} ({os})"),
            None => DEFAULT_DEVICE_NAME.to_string(),
        },
    };

    if let Some(raw_tag) = custom_tag {
        let trimmed = raw_tag.trim();
        if trimmed.is_empty() || trimmed.eq_ignore_ascii_case("none") {
            return base;
        }
        return match format_device_tag(trimmed, CUSTOM_DEVICE_TAG_MAX_LEN) {
            Some(tag) => format!("{base} [{tag}]"),
            None => base,
        };
    }

    if explicit_name.is_some() {
        return base;
    }

    match detected_hostname.and_then(|h| format_device_tag(h, AUTO_HOST_TAG_MAX_LEN)) {
        Some(tag) => format!("{base} [{tag}]"),
        None => base,
    }
}

/// Best-effort local hostname detection without extra external crates.
pub fn detect_system_hostname() -> Option<String> {
    if let Ok(content) = std::fs::read_to_string("/etc/hostname") {
        let trimmed = content.trim();
        if !trimmed.is_empty() {
            return Some(trimmed.to_string());
        }
    }
    for var in ["HOSTNAME", "COMPUTERNAME"] {
        if let Ok(val) = std::env::var(var) {
            let trimmed = val.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    std::process::Command::new("hostname")
        .output()
        .ok()
        .filter(|out| out.status.success())
        .and_then(|out| String::from_utf8(out.stdout).ok())
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// Parsed WhatsApp Web client version tuple `(major, minor, patch)`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct WaVersion(pub u32, pub u32, pub u32);

impl WaVersion {
    /// Parses a dotted WA Web version string such as `"2.3000.1027868167"`.
    pub fn parse(raw: &str) -> AppResult<Self> {
        let trimmed = raw.trim();
        let parts: Vec<&str> = trimmed.split('.').collect();
        if parts.len() != 3 {
            return Err(AppError::Validation(format!(
                "invalid WA version '{trimmed}': expected MAJOR.MINOR.PATCH"
            )));
        }

        let major = parts[0]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid major version in '{trimmed}'")))?;
        let minor = parts[1]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid minor version in '{trimmed}'")))?;
        let patch = parts[2]
            .parse::<u32>()
            .map_err(|_| AppError::Validation(format!("invalid patch version in '{trimmed}'")))?;

        Ok(Self(major, minor, patch))
    }

    pub fn as_tuple(self) -> (u32, u32, u32) {
        (self.0, self.1, self.2)
    }
}

/// Device platform icon displayed under WhatsApp -> Linked Devices.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DevicePlatform {
    #[default]
    Desktop,
    Chrome,
    Firefox,
    Safari,
    Edge,
    Opera,
    Catalina,
}

impl DevicePlatform {
    pub fn parse(raw: &str) -> AppResult<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "desktop" => Ok(Self::Desktop),
            "chrome" => Ok(Self::Chrome),
            "firefox" => Ok(Self::Firefox),
            "safari" => Ok(Self::Safari),
            "edge" => Ok(Self::Edge),
            "opera" => Ok(Self::Opera),
            "catalina" | "macos" => Ok(Self::Catalina),
            other => Err(AppError::Validation(format!(
                "unsupported device platform '{other}': expected one of desktop, chrome, firefox, safari, edge, opera, catalina"
            ))),
        }
    }

    pub fn to_wa_platform_type(self) -> PlatformType {
        match self {
            Self::Desktop => PlatformType::DESKTOP,
            Self::Chrome => PlatformType::CHROME,
            Self::Firefox => PlatformType::FIREFOX,
            Self::Safari => PlatformType::SAFARI,
            Self::Edge => PlatformType::EDGE,
            Self::Opera => PlatformType::OPERA,
            Self::Catalina => PlatformType::CATALINA,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_and_invalid_wa_versions() {
        let v = WaVersion::parse("2.3000.1027868167").unwrap();
        assert_eq!(v.as_tuple(), (2, 3000, 1027868167));

        assert!(WaVersion::parse("2.3000").is_err());
        assert!(WaVersion::parse("2.abc.1").is_err());
        assert!(WaVersion::parse("").is_err());
    }

    #[test]
    fn parses_supported_device_platforms() {
        assert_eq!(
            DevicePlatform::parse("Desktop").unwrap(),
            DevicePlatform::Desktop
        );
        assert_eq!(
            DevicePlatform::parse("CHROME").unwrap(),
            DevicePlatform::Chrome
        );
        assert_eq!(
            DevicePlatform::parse("macos").unwrap(),
            DevicePlatform::Catalina
        );
        assert_eq!(
            DevicePlatform::Desktop.to_wa_platform_type(),
            PlatformType::DESKTOP
        );
        assert!(DevicePlatform::parse("toaster").is_err());
    }

    #[test]
    fn resolves_device_name_with_auto_host_tag_and_overrides() {
        assert_eq!(
            format_device_tag("LAB", AUTO_HOST_TAG_MAX_LEN).as_deref(),
            Some("lab")
        );
        assert_eq!(
            format_device_tag("workstation.example.local", AUTO_HOST_TAG_MAX_LEN).as_deref(),
            Some("work")
        );
        assert_eq!(format_device_tag("---", AUTO_HOST_TAG_MAX_LEN), None);

        assert_eq!(
            resolve_device_name_with_os(None, None, Some("LAB"), Some("macOS")),
            "whatsapp-mcp-rs (macOS) [lab]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux) [work]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, None, Some("Windows")),
            "whatsapp-mcp-rs (Windows)"
        );
        assert_eq!(
            resolve_device_name_with_os(None, None, None, None),
            "whatsapp-mcp-rs"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some("dev"), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux) [dev]"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some("none"), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux)"
        );
        assert_eq!(
            resolve_device_name_with_os(None, Some(""), Some("workstation"), Some("Linux")),
            "whatsapp-mcp-rs (Linux)"
        );
        assert_eq!(
            resolve_device_name_with_os(
                Some("CustomBot"),
                None,
                Some("workstation"),
                Some("Linux")
            ),
            "CustomBot"
        );
        assert_eq!(
            resolve_device_name_with_os(
                Some("CustomBot"),
                Some("home"),
                Some("workstation"),
                Some("Linux")
            ),
            "CustomBot [home]"
        );
    }
}
