//! Export formatting helpers for automation tools.

use rmcp::ErrorData as McpError;

use crate::domain::models::MessageRecord;

pub(super) fn canonical_export_format(raw: Option<&str>) -> Result<String, McpError> {
    let fmt = raw
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("markdown")
        .to_ascii_lowercase();
    match fmt.as_str() {
        "markdown" | "md" => Ok("markdown".to_string()),
        "jsonl" => Ok("jsonl".to_string()),
        "txt" | "text" => Ok("txt".to_string()),
        other => Err(McpError::invalid_params(
            format!("unsupported export format '{other}': expected markdown, jsonl, or txt"),
            None,
        )),
    }
}

pub(super) fn render_export_transcript(
    canonical_fmt: &str,
    chat_jid: &str,
    chat_name: Option<&str>,
    msgs: &[MessageRecord],
) -> String {
    let mut out_buf = String::with_capacity(msgs.len().saturating_mul(96));
    match canonical_fmt {
        "jsonl" => {
            for m in msgs {
                if let Ok(line) = serde_json::to_string(m) {
                    out_buf.push_str(&line);
                    out_buf.push('\n');
                }
            }
        }
        "txt" => {
            for m in msgs {
                let author = if m.is_from_me {
                    "Me"
                } else {
                    m.sender_name.as_deref().unwrap_or(&m.sender)
                };
                out_buf.push_str(&format!(
                    "[{}] {}: {}\n",
                    m.timestamp.to_rfc3339(),
                    author,
                    m.content
                ));
            }
        }
        _ => {
            let header = chat_name.unwrap_or(chat_jid);
            out_buf.push_str(&format!("# WhatsApp Transcript: {header}\n\n"));
            for m in msgs {
                let author = if m.is_from_me {
                    "Me"
                } else {
                    m.sender_name.as_deref().unwrap_or(&m.sender)
                };
                out_buf.push_str(&format!(
                    "- **{}** (`{}`): {}\n",
                    author,
                    m.timestamp.format("%Y-%m-%d %H:%M:%S UTC"),
                    m.content
                ));
            }
        }
    }
    out_buf
}
