//! Location, contact card, and two-step `confirm_send` MCP tools.

#[path = "tools_messaging/confirm.rs"]
mod confirm;

use std::time::Instant;

use rmcp::{
    ErrorData as McpError, handler::server::wrapper::Parameters, model::CallToolResult, tool,
    tool_router,
};

use super::args::{ConfirmSendArgs, SendContactArgs, SendLocationArgs};
use super::{WhatsAppMcpServer, json_ok, to_mcp_err};
use crate::domain::jid::normalize_recipient;
use crate::domain::security::PendingSendAction;

#[tool_router(router = messaging_ext_router, vis = "pub(super)")]
impl WhatsAppMcpServer {
    #[tool(
        description = "Send a geographic location pin (latitude, longitude, optional place name and address) via WhatsApp.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_location(
        &self,
        Parameters(args): Parameters<SendLocationArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            if !args.latitude.is_finite() || !(-90.0..=90.0).contains(&args.latitude) {
                return Err(McpError::invalid_params(
                    "latitude must be between -90 and 90",
                    None,
                ));
            }
            if !args.longitude.is_finite() || !(-180.0..=180.0).contains(&args.longitude) {
                return Err(McpError::invalid_params(
                    "longitude must be between -180 and 180",
                    None,
                ));
            }

            if self.security.confirm_send {
                let label = args.name.as_deref().unwrap_or("location");
                let preview = format!(
                    "location: {label} ({:.6}, {:.6})",
                    args.latitude, args.longitude
                );
                let draft = self
                    .stage_draft(
                        "send_location",
                        &norm,
                        &preview,
                        PendingSendAction::SendLocation {
                            recipient: args.recipient,
                            latitude: args.latitude,
                            longitude: args.longitude,
                            name: args.name,
                            address: args.address,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let loc_payload = format!(
                "{:.6},{:.6}|{}|{}",
                args.latitude,
                args.longitude,
                args.name.as_deref().unwrap_or(""),
                args.address.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_location", &args.recipient, &loc_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(
                    &args.recipient,
                    self.gateway.send_location(
                        &args.recipient,
                        args.latitude,
                        args.longitude,
                        args.name.as_deref(),
                        args.address.as_deref(),
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_location", start, Some(&target), true, res)
    }

    #[tool(
        description = "Share a WhatsApp contact card (vCard 3.0) with display name, phone number, and optional organization.",
        annotations(
            read_only_hint = false,
            destructive_hint = false,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn send_contact(
        &self,
        Parameters(args): Parameters<SendContactArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let target = args.recipient.clone();
        let res = async {
            self.check_write(&args.recipient)?;
            self.check_chat_visible(&args.recipient).await?;
            let norm = normalize_recipient(&args.recipient).map_err(to_mcp_err)?;
            if args.display_name.trim().is_empty() {
                return Err(McpError::invalid_params(
                    "display_name must not be empty",
                    None,
                ));
            }

            if self.security.confirm_send {
                let preview = format!("contact: {} ({})", args.display_name, args.phone_number);
                let draft = self
                    .stage_draft(
                        "send_contact",
                        &norm,
                        &preview,
                        PendingSendAction::SendContact {
                            recipient: args.recipient,
                            display_name: args.display_name,
                            phone_number: args.phone_number,
                            organization: args.organization,
                        },
                    )
                    .await;
                return json_ok(&draft);
            }

            let contact_payload = format!(
                "{}|{}|{}",
                args.display_name,
                args.phone_number,
                args.organization.as_deref().unwrap_or("")
            );
            let in_flight = self
                .security
                .begin_outbound_mutation("send_contact", &args.recipient, &contact_payload)
                .map_err(to_mcp_err)?;
            let out = self
                .dispatch_outbound(
                    &args.recipient,
                    self.gateway.send_contact(
                        &args.recipient,
                        &args.display_name,
                        &args.phone_number,
                        args.organization.as_deref(),
                    ),
                )
                .await?;
            in_flight.mark_committed();
            json_ok(&out)
        }
        .await;
        self.record_outcome("send_contact", start, Some(&target), true, res)
    }

    #[tool(
        description = "Confirm and execute a previously staged outbound action using its single-use confirm_token (when --confirm-send is enabled).",
        annotations(
            read_only_hint = false,
            destructive_hint = true,
            idempotent_hint = false,
            open_world_hint = true
        )
    )]
    pub async fn confirm_send(
        &self,
        Parameters(args): Parameters<ConfirmSendArgs>,
    ) -> Result<CallToolResult, McpError> {
        let start = Instant::now();
        let mut target_label = None;
        let res = async {
            let action = self
                .pending_sends
                .take(&args.confirm_token)
                .map_err(to_mcp_err)?;
            let (target, out) = self.execute_pending_send(action).await?;
            target_label = target;
            Ok(out)
        }
        .await;
        self.record_outcome("confirm_send", start, target_label.as_deref(), true, res)
    }
}
