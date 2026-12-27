//! MCP toolset membership lists and router pruning logic.

use std::collections::HashSet;

use rmcp::handler::server::router::tool::ToolRouter;

use super::WhatsAppMcpServer;
use crate::config::{Toolset, ToolsetsFilter};

pub(super) const CORE_TOOLS: &[&str] = &[
    "discover_tools",
    "get_health",
    "get_usage_stats",
    "search_contacts",
    "list_messages",
    "list_chats",
    "get_chat",
    "get_direct_chat_by_contact",
    "get_contact_chats",
    "get_last_interaction",
    "get_message_context",
    "list_groups",
    "unlock_locked_chats",
    "lock_locked_chats",
    "list_calls",
    "list_statuses",
    "get_poll_results",
    "list_unanswered_chats",
    "get_chat_analytics",
];

pub(super) const MESSAGING_TOOLS: &[&str] = &[
    "send_message",
    "send_location",
    "send_contact",
    "react_message",
    "send_poll",
    "vote_poll",
    "create_event",
    "respond_event",
    "mark_read",
    "confirm_send",
];

pub(super) const MEDIA_TOOLS: &[&str] = &[
    "send_file",
    "send_audio_message",
    "send_sticker",
    "download_media",
    "post_status",
    "revoke_status",
];

pub(super) const ADMIN_TOOLS: &[&str] = &[
    "edit_message",
    "delete_message",
    "forward_message",
    "fetch_history",
    "export_chat",
    "reject_call",
    "archive_chat",
    "pin_chat",
    "mute_chat",
    "lock_chat",
    "star_message",
    "mark_chat_as_read",
    "delete_message_for_me",
    "clear_chat",
    "delete_chat",
    "relink_session",
    "check_update",
    "apply_update",
];

pub(super) const GROUPS_TOOLS: &[&str] = &[
    "get_group_info",
    "create_group",
    "update_group_subject",
    "update_group_description",
    "manage_group_participants",
    "get_group_invite_link",
    "get_group_membership_requests",
    "leave_group",
    "update_group_settings",
    "handle_group_membership_requests",
    "join_group_by_invite",
    "list_communities",
    "manage_community",
    "create_call_link",
];

pub(super) const CONTACTS_TOOLS: &[&str] = &[
    "save_contact",
    "remove_contact",
    "check_numbers",
    "check_presence",
    "list_blocked_contacts",
    "set_contact_blocked",
    "get_profile_picture",
    "update_profile",
    "list_newsletters",
    "manage_newsletter",
    "get_newsletter_messages",
];

pub(super) const BUSINESS_TOOLS: &[&str] = &[
    "get_business_catalog",
    "get_business_collections",
    "get_business_order",
    "list_labels",
    "manage_label",
    "set_chat_labels",
];

pub(super) const AUTOMATION_TOOLS: &[&str] = &[
    "schedule_message",
    "list_scheduled_messages",
    "cancel_scheduled_message",
    "set_outbound_kill_switch",
];

pub(super) const LEAN_TOOLS: &[&str] = &[
    "discover_tools",
    "get_health",
    "list_chats",
    "list_messages",
    "get_message_context",
    "search_contacts",
    "send_message",
    "react_message",
    "mark_read",
    "download_media",
    "send_file",
    "send_audio_message",
    "unlock_locked_chats",
    "lock_locked_chats",
];

pub(super) const MUTATING_TOOLS: &[&str] = &[
    "send_message",
    "send_location",
    "send_contact",
    "send_file",
    "send_audio_message",
    "send_sticker",
    "react_message",
    "edit_message",
    "delete_message",
    "forward_message",
    "mark_read",
    "fetch_history",
    "unlock_locked_chats",
    "lock_locked_chats",
    "reject_call",
    "send_poll",
    "vote_poll",
    "create_event",
    "respond_event",
    "post_status",
    "revoke_status",
    "archive_chat",
    "pin_chat",
    "mute_chat",
    "lock_chat",
    "star_message",
    "mark_chat_as_read",
    "delete_message_for_me",
    "clear_chat",
    "delete_chat",
    "create_group",
    "update_group_subject",
    "update_group_description",
    "manage_group_participants",
    "leave_group",
    "update_group_settings",
    "handle_group_membership_requests",
    "join_group_by_invite",
    "manage_community",
    "create_call_link",
    "save_contact",
    "remove_contact",
    "set_contact_blocked",
    "update_profile",
    "manage_newsletter",
    "manage_label",
    "set_chat_labels",
    "schedule_message",
    "cancel_scheduled_message",
    "set_outbound_kill_switch",
    "confirm_send",
    "relink_session",
    "apply_update",
];

/// Prunes `router` according to `toolsets`, extending `LEAN_TOOLS` when combined with opt-in sets.
pub(super) fn prune_router_for_toolsets(
    router: &mut ToolRouter<WhatsAppMcpServer>,
    toolsets: &ToolsetsFilter,
) {
    if toolsets.is_lean() {
        let mut keep: HashSet<&str> = LEAN_TOOLS.iter().copied().collect();
        let optional_groups = [
            (Toolset::Admin, ADMIN_TOOLS),
            (Toolset::Groups, GROUPS_TOOLS),
            (Toolset::Contacts, CONTACTS_TOOLS),
            (Toolset::Business, BUSINESS_TOOLS),
            (Toolset::Automation, AUTOMATION_TOOLS),
        ];
        for (group, names) in optional_groups {
            if toolsets.includes(group) {
                keep.extend(names.iter().copied());
            }
        }
        let all_names: Vec<String> = router
            .list_all()
            .into_iter()
            .map(|t| t.name.to_string())
            .collect();
        for name in all_names {
            if !keep.contains(name.as_str()) {
                router.remove_route(&name);
            }
        }
        return;
    }

    let groups = [
        (Toolset::Core, CORE_TOOLS),
        (Toolset::Messaging, MESSAGING_TOOLS),
        (Toolset::Media, MEDIA_TOOLS),
        (Toolset::Admin, ADMIN_TOOLS),
        (Toolset::Groups, GROUPS_TOOLS),
        (Toolset::Contacts, CONTACTS_TOOLS),
        (Toolset::Business, BUSINESS_TOOLS),
        (Toolset::Automation, AUTOMATION_TOOLS),
    ];
    for (group, names) in groups {
        if !toolsets.includes(group) {
            for name in names {
                router.remove_route(name);
            }
        }
    }
}
