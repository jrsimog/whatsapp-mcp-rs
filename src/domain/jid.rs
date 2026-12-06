use crate::error::{AppError, AppResult};

const ALLOWED_SERVERS: &[&str] = &["s.whatsapp.net", "g.us", "lid", "broadcast", "newsletter"];

/// Normalizes a user-supplied recipient (phone number or JID) into a canonical WhatsApp JID.
pub fn normalize_recipient(input: &str) -> AppResult<String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation(
            "recipient must not be empty".to_string(),
        ));
    }

    if let Some((user, server)) = trimmed.split_once('@') {
        let user = user.trim();
        let server_lower = server.trim().to_ascii_lowercase();
        if user.is_empty() {
            return Err(AppError::Validation(format!(
                "invalid JID '{trimmed}': missing user part"
            )));
        }
        if !ALLOWED_SERVERS.contains(&server_lower.as_str()) {
            return Err(AppError::Validation(format!(
                "unsupported JID server '{server_lower}'"
            )));
        }
        return Ok(format!("{user}@{server_lower}"));
    }

    let digits: String = trimmed
        .chars()
        .filter(|c| !matches!(c, '+' | ' ' | '-' | '(' | ')'))
        .collect();

    if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
        return Err(AppError::Validation(format!(
            "invalid phone number '{trimmed}'"
        )));
    }

    if !(7..=15).contains(&digits.len()) {
        return Err(AppError::Validation(format!(
            "phone number '{trimmed}' must have between 7 and 15 digits"
        )));
    }

    Ok(format!("{digits}@s.whatsapp.net"))
}

/// Extracts the bare phone/user identifier from a WhatsApp JID (stripping `@server` and `:device`).
pub fn extract_phone(jid: &str) -> String {
    let user_part = jid.split('@').next().unwrap_or(jid);
    user_part
        .split(':')
        .next()
        .unwrap_or(user_part)
        .trim()
        .to_string()
}

/// Returns true if the given JID identifies a WhatsApp group chat.
pub fn is_group_jid(jid: &str) -> bool {
    jid.trim().to_ascii_lowercase().ends_with("@g.us")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_phone_with_symbols() {
        assert_eq!(
            normalize_recipient("+1 555-000 2222").unwrap(),
            "15550002222@s.whatsapp.net"
        );
        assert_eq!(
            normalize_recipient("(1) 555-000-1111").unwrap(),
            "15550001111@s.whatsapp.net"
        );
    }

    #[test]
    fn preserves_valid_jids_and_lowercases_server() {
        assert_eq!(
            normalize_recipient("120363012345678901@G.US").unwrap(),
            "120363012345678901@g.us"
        );
        assert_eq!(
            normalize_recipient("15550002222@s.whatsapp.net").unwrap(),
            "15550002222@s.whatsapp.net"
        );
        assert_eq!(
            normalize_recipient("12345678901234@lid").unwrap(),
            "12345678901234@lid"
        );
    }

    #[test]
    fn rejects_invalid_inputs() {
        assert!(normalize_recipient("").is_err());
        assert!(normalize_recipient("   ").is_err());
        assert!(normalize_recipient("abc").is_err());
        assert!(normalize_recipient("12345").is_err());
        assert!(normalize_recipient("@s.whatsapp.net").is_err());
        assert!(normalize_recipient("12345678@unknown.org").is_err());
    }

    #[test]
    fn extracts_phone_without_device_suffix() {
        assert_eq!(
            extract_phone("15550001111:22@s.whatsapp.net"),
            "15550001111"
        );
        assert_eq!(extract_phone("15550002222@s.whatsapp.net"), "15550002222");
    }

    #[test]
    fn detects_group_jids() {
        assert!(is_group_jid("120363012345@g.us"));
        assert!(!is_group_jid("15550002222@s.whatsapp.net"));
    }
}
