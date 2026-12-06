use qrcode::render::{svg, unicode::Dense1x2};
use qrcode::{EcLevel, QrCode};

use crate::error::{AppError, AppResult};

/// ANSI sequence to clear the visible screen, scrollback buffer, and move cursor to home.
pub const CLEAR_TERMINAL_AND_SCROLLBACK: &str = "\x1b[2J\x1b[3J\x1b[H";

/// Unscannable QR-framed block mosaic forming "OK" shown after successful pairing.
const OK_QR_ART: &str = "\
  █▀▀▀▀▀█               █▀▀▀▀▀█
  █ ███ █               █ ███ █
  █ ▀▀▀ █               █ ▀▀▀ █
  ▀▀▀▀▀▀▀  ▄▀▀▀▄  █  ▄▀ ▀▀▀▀▀▀▀
           █   █  █▄▀
  █▀▀▀▀▀█  █   █  █ ▀▄  █▀▀▀▀▀█
  █ ███ █  ▀▄▄▄▀  █  ▀▄ █  ▄  █
  █ ▀▀▀ █               █▄▄▄▄▄█
  ▀▀▀▀▀▀▀";

/// Renders a crisp, constrained-size SVG QR code suitable for the browser popup window.
pub fn render_svg_qr(payload: &str, size_px: u32) -> AppResult<String> {
    if payload.trim().is_empty() {
        return Err(AppError::Validation(
            "QR payload must not be empty".to_string(),
        ));
    }

    let size_px = size_px.clamp(120, 420);
    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L)
        .map_err(|e| AppError::Protocol(format!("failed encoding SVG QR payload: {e}")))?;

    let svg_doc = code
        .render::<svg::Color>()
        .min_dimensions(size_px, size_px)
        .max_dimensions(size_px, size_px)
        .quiet_zone(true)
        .dark_color(svg::Color("#0f172a"))
        .light_color(svg::Color("#ffffff"))
        .build();

    Ok(svg_doc)
}

/// Renders the tightest readable half-block (`Dense1x2`) QR code string for terminal fallback
/// by replacing the default 4-module quiet zone with a 1-module white margin.
pub fn render_compact_qr(payload: &str) -> AppResult<String> {
    if payload.trim().is_empty() {
        return Err(AppError::Validation(
            "QR payload must not be empty".to_string(),
        ));
    }

    let code = QrCode::with_error_correction_level(payload.as_bytes(), EcLevel::L)
        .map_err(|e| AppError::Protocol(format!("failed encoding QR payload: {e}")))?;

    let raw = code
        .render::<Dense1x2>()
        .dark_color(Dense1x2::Dark)
        .light_color(Dense1x2::Light)
        .quiet_zone(false)
        .build();

    let lines: Vec<&str> = raw.lines().collect();
    let width = lines.first().map(|l| l.chars().count()).unwrap_or(0);
    let top_bot = " ".repeat(width + 2);
    let mut out = Vec::with_capacity(lines.len() + 2);
    out.push(top_bot.clone());
    for line in lines {
        out.push(format!(" {line} "));
    }
    out.push(top_bot);
    Ok(out.join("\n"))
}

/// Wraps each QR line in black-on-white ANSI colors when displaying inside an interactive TTY.
pub fn style_qr_for_tty(qr: &str) -> String {
    qr.lines()
        .map(|line| format!("  \x1b[30;107m{line}\x1b[0m"))
        .collect::<Vec<_>>()
        .join("\n")
}

/// Returns the compact, non-scannable QR mosaic forming "OK".
pub fn render_ok_qr_art() -> &'static str {
    OK_QR_ART
}

/// Formats the confirmation banner that replaces the pairing QR once WhatsApp connects.
pub fn format_connected_banner(jid: Option<&str>) -> String {
    let status_line = match jid {
        Some(j) if !j.trim().is_empty() => {
            format!("[OK] WhatsApp conectado correctamente ({j}). QR limpiado.")
        }
        _ => "[OK] WhatsApp conectado correctamente. QR limpiado.".to_string(),
    };

    format!("{OK_QR_ART}\n\n{status_line}")
}

/// Styles the connected OK QR banner in green ANSI when writing to an interactive TTY.
pub fn style_ok_banner_for_tty(banner: &str) -> String {
    format!("\x1b[32m{banner}\x1b[0m")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_compact_half_block_qr_for_whatsapp_payload() {
        let payload = "2@aBcDeFgHiJkLmNoPqRsTuVwXyZ0123456789+/==,AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=,BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBB=,CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC=,1";
        let qr = render_compact_qr(payload).unwrap();
        let line_count = qr.lines().count();

        assert!(
            line_count <= 34,
            "expected compact QR <= 34 lines, got {line_count}"
        );
        assert!(qr.contains('▀') || qr.contains('▄') || qr.contains('█'));
    }

    #[test]
    fn renders_svg_qr_constrained_to_target_size() {
        let svg = render_svg_qr("https://wa.me/settings/linked_devices", 180).unwrap();
        assert!(svg.contains("<svg"));
        assert!(svg.contains("</svg>"));
        assert!(svg.contains("#0f172a"));
    }

    #[test]
    fn rejects_empty_qr_payload() {
        assert!(render_compact_qr("   ").is_err());
        assert!(render_svg_qr("", 180).is_err());
    }

    #[test]
    fn renders_compact_ok_qr_mosaic_and_banner() {
        let art = render_ok_qr_art();
        assert!(art.lines().count() <= 12);
        assert!(art.contains("█▀▀▀▀▀█"));
        assert!(art.contains("█ ███ █"));

        let banner = format_connected_banner(Some("15550001111@s.whatsapp.net"));
        assert!(banner.contains("[OK]"));
        assert!(banner.contains("15550001111@s.whatsapp.net"));
        assert!(banner.contains(art));
    }
}
