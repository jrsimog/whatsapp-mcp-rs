//! Pure bilingual (EN/ES) MCP tool catalog and ranking engine for `discover_tools`.

use std::collections::HashSet;

use serde::Serialize;

/// Metadata describing one WhatsApp MCP tool in the full catalog.
#[derive(Debug, Clone, Copy)]
pub struct ToolCatalogEntry {
    pub name: &'static str,
    pub toolset: &'static str,
    pub mutating: bool,
    pub summary: &'static str,
    pub keywords: &'static [&'static str],
}

/// Ranked tool discovery match returned to MCP clients.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct DiscoveredTool {
    pub name: String,
    pub toolset: String,
    pub mutating: bool,
    pub enabled: bool,
    pub score: u32,
    pub summary: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub enable_hint: Option<String>,
}

/// Response returned by `discover_tools`.
#[derive(Debug, Clone, Serialize)]
pub struct DiscoverToolsResponse {
    pub query: String,
    pub total_catalog_tools: usize,
    pub active_tools_count: usize,
    pub matches: Vec<DiscoveredTool>,
}

/// Complete static catalog of all 87 MCP tools with bilingual search keywords.
pub const TOOL_CATALOG: &[ToolCatalogEntry] = &[
    ToolCatalogEntry {
        name: "discover_tools",
        toolset: "core",
        mutating: false,
        summary: "Search all 87 WhatsApp MCP tools by intent and check which toolsets are enabled.",
        keywords: &[
            "discover",
            "find tool",
            "buscar herramienta",
            "catalog",
            "catalogo",
            "help",
            "ayuda",
            "toolset",
            "capabilities",
            "capacidades",
        ],
    },
    ToolCatalogEntry {
        name: "get_health",
        toolset: "core",
        mutating: false,
        summary: "Get WhatsApp connection health, protocol version, reconnect stats, and staged update status.",
        keywords: &[
            "health",
            "status",
            "estado",
            "conexion",
            "connection",
            "connected",
            "conectado",
            "diagnostics",
            "diagnostico",
            "version",
            "session",
            "sesion",
        ],
    },
    ToolCatalogEntry {
        name: "get_usage_stats",
        toolset: "core",
        mutating: false,
        summary: "Inspect daemon RAM/CPU/disk usage, tool latencies, and token volume.",
        keywords: &[
            "usage",
            "stats",
            "estadisticas",
            "metrics",
            "metricas",
            "ram",
            "cpu",
            "memory",
            "memoria",
            "latency",
            "latencia",
            "tokens",
            "rendimiento",
            "performance",
        ],
    },
    ToolCatalogEntry {
        name: "search_contacts",
        toolset: "core",
        mutating: false,
        summary: "Search WhatsApp contacts by name or phone number.",
        keywords: &[
            "contact",
            "contacto",
            "contactos",
            "contacts",
            "phone",
            "telefono",
            "numero",
            "buscar contacto",
            "find person",
            "agenda",
            "lookup",
        ],
    },
    ToolCatalogEntry {
        name: "list_messages",
        toolset: "core",
        mutating: false,
        summary: "Search or list WhatsApp messages and attachment filenames using FTS5 prefixes/phrases/OR, BM25 relevance, contact/chat name, media type, or snippets.",
        keywords: &[
            "message",
            "messages",
            "mensaje",
            "mensajes",
            "search",
            "search messages",
            "buscar",
            "buscar mensajes",
            "fts",
            "bm25",
            "filename",
            "archivo",
            "pdf",
            "history",
            "historial",
            "read",
            "leer",
            "chat log",
            "conversacion",
            "find text",
        ],
    },
    ToolCatalogEntry {
        name: "list_chats",
        toolset: "core",
        mutating: false,
        summary: "List recent, unread, archived, or locked WhatsApp chats.",
        keywords: &[
            "chats",
            "conversaciones",
            "unread",
            "no leidos",
            "sin leer",
            "recent",
            "recientes",
            "inbox",
            "bandeja",
            "archived",
            "archivados",
            "threads",
        ],
    },
    ToolCatalogEntry {
        name: "get_chat",
        toolset: "core",
        mutating: false,
        summary: "Get detailed metadata for a single WhatsApp chat by JID.",
        keywords: &[
            "chat info",
            "chat details",
            "detalles del chat",
            "jid",
            "metadata",
            "single chat",
        ],
    },
    ToolCatalogEntry {
        name: "get_direct_chat_by_contact",
        toolset: "core",
        mutating: false,
        summary: "Find the direct 1:1 WhatsApp chat for a phone number.",
        keywords: &[
            "direct chat",
            "dm",
            "chat directo",
            "1:1",
            "by phone",
            "por telefono",
            "privado",
        ],
    },
    ToolCatalogEntry {
        name: "get_contact_chats",
        toolset: "core",
        mutating: false,
        summary: "List all chats and shared groups involving a specific contact.",
        keywords: &[
            "contact chats",
            "shared groups",
            "grupos en comun",
            "chats de contacto",
            "all chats",
        ],
    },
    ToolCatalogEntry {
        name: "get_last_interaction",
        toolset: "core",
        mutating: false,
        summary: "Get the most recent message exchanged with a contact.",
        keywords: &[
            "last interaction",
            "last message",
            "ultimo mensaje",
            "ultima interaccion",
            "latest",
            "reciente",
        ],
    },
    ToolCatalogEntry {
        name: "get_message_context",
        toolset: "core",
        mutating: false,
        summary: "Fetch surrounding messages before and after a specific message ID.",
        keywords: &[
            "context",
            "contexto",
            "surrounding",
            "before",
            "after",
            "antes",
            "despues",
            "thread context",
            "alrededor",
        ],
    },
    ToolCatalogEntry {
        name: "list_groups",
        toolset: "core",
        mutating: false,
        summary: "List joined WhatsApp groups.",
        keywords: &[
            "groups",
            "grupos",
            "list groups",
            "listar grupos",
            "joined groups",
            "mis grupos",
        ],
    },
    ToolCatalogEntry {
        name: "unlock_locked_chats",
        toolset: "core",
        mutating: false,
        summary: "Request a secure out-of-band unlock session for private/locked chats.",
        keywords: &[
            "unlock",
            "desbloquear",
            "locked chats",
            "chats bloqueados",
            "secret",
            "privado",
            "restringidos",
            "pin",
        ],
    },
    ToolCatalogEntry {
        name: "lock_locked_chats",
        toolset: "core",
        mutating: false,
        summary: "Immediately re-lock all private/locked chats.",
        keywords: &[
            "relock",
            "re-lock",
            "bloquear de nuevo",
            "cerrar chats bloqueados",
            "lock private",
        ],
    },
    ToolCatalogEntry {
        name: "list_calls",
        toolset: "core",
        mutating: false,
        summary: "List recent WhatsApp voice and video call records.",
        keywords: &[
            "calls",
            "llamadas",
            "missed call",
            "llamada perdida",
            "voice call",
            "video call",
            "videollamada",
        ],
    },
    ToolCatalogEntry {
        name: "list_statuses",
        toolset: "core",
        mutating: false,
        summary: "List recent WhatsApp Status updates / stories from contacts.",
        keywords: &[
            "status",
            "statuses",
            "estados",
            "stories",
            "historias",
            "ver estados",
        ],
    },
    ToolCatalogEntry {
        name: "get_poll_results",
        toolset: "core",
        mutating: false,
        summary: "Read vote counts and voters for a WhatsApp poll.",
        keywords: &[
            "poll results",
            "resultados encuesta",
            "votos",
            "votes",
            "encuesta",
            "tallies",
        ],
    },
    ToolCatalogEntry {
        name: "send_message",
        toolset: "messaging",
        mutating: true,
        summary: "Send a WhatsApp text message with optional quoted reply, @mentions, and typing indicator.",
        keywords: &[
            "send",
            "enviar",
            "escribir",
            "text",
            "texto",
            "reply",
            "responder",
            "mention",
            "mencionar",
            "whatsapp",
            "message",
            "mensaje",
            "escribirle",
        ],
    },
    ToolCatalogEntry {
        name: "send_location",
        toolset: "messaging",
        mutating: true,
        summary: "Send a GPS map pin location to a WhatsApp chat.",
        keywords: &[
            "location",
            "ubicacion",
            "gps",
            "map",
            "mapa",
            "pin",
            "coordinates",
            "coordenadas",
            "direccion",
            "address",
        ],
    },
    ToolCatalogEntry {
        name: "send_contact",
        toolset: "messaging",
        mutating: true,
        summary: "Share a vCard contact card with a WhatsApp chat.",
        keywords: &[
            "send contact",
            "share contact",
            "enviar contacto",
            "compartir contacto",
            "vcard",
            "tarjeta de contacto",
        ],
    },
    ToolCatalogEntry {
        name: "react_message",
        toolset: "messaging",
        mutating: true,
        summary: "Add or remove an emoji reaction on a specific WhatsApp message.",
        keywords: &[
            "react",
            "reaction",
            "reaccion",
            "reaccionar",
            "emoji",
            "thumbs up",
            "heart",
            "like",
        ],
    },
    ToolCatalogEntry {
        name: "send_poll",
        toolset: "messaging",
        mutating: true,
        summary: "Create and send an interactive WhatsApp poll.",
        keywords: &[
            "send poll",
            "create poll",
            "crear encuesta",
            "enviar encuesta",
            "votacion",
            "survey",
        ],
    },
    ToolCatalogEntry {
        name: "vote_poll",
        toolset: "messaging",
        mutating: true,
        summary: "Cast a vote on an existing WhatsApp poll.",
        keywords: &[
            "vote",
            "votar",
            "poll vote",
            "elegir opcion",
            "votar encuesta",
        ],
    },
    ToolCatalogEntry {
        name: "create_event",
        toolset: "messaging",
        mutating: true,
        summary: "Create and send a WhatsApp calendar event.",
        keywords: &[
            "create event",
            "crear evento",
            "calendar",
            "calendario",
            "meeting",
            "reunion",
            "agendar",
            "schedule",
        ],
    },
    ToolCatalogEntry {
        name: "respond_event",
        toolset: "messaging",
        mutating: true,
        summary: "RSVP (going / not going / maybe) to a WhatsApp event.",
        keywords: &[
            "rsvp",
            "respond event",
            "responder evento",
            "asistir",
            "confirmar asistencia",
            "going",
            "maybe",
        ],
    },
    ToolCatalogEntry {
        name: "mark_read",
        toolset: "messaging",
        mutating: true,
        summary: "Mark specific messages as read (send read receipts).",
        keywords: &[
            "mark read",
            "marcar leido",
            "visto",
            "read receipt",
            "doble check",
            "blue ticks",
        ],
    },
    ToolCatalogEntry {
        name: "confirm_send",
        toolset: "messaging",
        mutating: true,
        summary: "Confirm and execute a staged outbound draft when --confirm-send is enabled.",
        keywords: &[
            "confirm send",
            "confirmar envio",
            "approve draft",
            "aprobar borrador",
            "two-step",
        ],
    },
    ToolCatalogEntry {
        name: "send_file",
        toolset: "media",
        mutating: true,
        summary: "Upload and send an image, PDF, document, or video file with optional caption/reply.",
        keywords: &[
            "send file",
            "enviar archivo",
            "pdf",
            "image",
            "imagen",
            "photo",
            "foto",
            "video",
            "document",
            "documento",
            "adjuntar",
            "attach",
            "media",
        ],
    },
    ToolCatalogEntry {
        name: "send_audio_message",
        toolset: "media",
        mutating: true,
        summary: "Send an audio file as a WhatsApp voice note (PTT Ogg Opus).",
        keywords: &[
            "voice note",
            "nota de voz",
            "audio",
            "send audio",
            "enviar audio",
            "ptt",
            "opus",
            "grabacion",
        ],
    },
    ToolCatalogEntry {
        name: "download_media",
        toolset: "media",
        mutating: false,
        summary: "Download and inspect WhatsApp media (images, PDFs, videos, voice notes with transcription).",
        keywords: &[
            "download",
            "descargar",
            "transcribe",
            "transcribir",
            "leer pdf",
            "ver foto",
            "ver imagen",
            "inspect media",
            "adjunto",
            "attachment",
            "audio transcript",
        ],
    },
    ToolCatalogEntry {
        name: "post_status",
        toolset: "media",
        mutating: true,
        summary: "Publish a text or media WhatsApp Status update (story).",
        keywords: &[
            "post status",
            "publicar estado",
            "subir historia",
            "story",
            "publish status",
        ],
    },
    ToolCatalogEntry {
        name: "revoke_status",
        toolset: "media",
        mutating: true,
        summary: "Delete/revoke a previously published WhatsApp Status update.",
        keywords: &[
            "revoke status",
            "borrar estado",
            "eliminar estado",
            "delete story",
        ],
    },
    ToolCatalogEntry {
        name: "edit_message",
        toolset: "admin",
        mutating: true,
        summary: "Edit a previously sent WhatsApp text message.",
        keywords: &[
            "edit",
            "editar",
            "corregir",
            "modify message",
            "fix typo",
            "modificar mensaje",
        ],
    },
    ToolCatalogEntry {
        name: "delete_message",
        toolset: "admin",
        mutating: true,
        summary: "Revoke/delete a WhatsApp message for everyone.",
        keywords: &[
            "delete message",
            "borrar mensaje",
            "eliminar mensaje",
            "revoke",
            "anular",
            "for everyone",
            "para todos",
        ],
    },
    ToolCatalogEntry {
        name: "forward_message",
        toolset: "admin",
        mutating: true,
        summary: "Forward an existing message or media to another WhatsApp chat.",
        keywords: &["forward", "reenviar", "pasar mensaje", "relay"],
    },
    ToolCatalogEntry {
        name: "fetch_history",
        toolset: "admin",
        mutating: false,
        summary: "Request older WhatsApp chat history on-demand from the primary phone.",
        keywords: &[
            "fetch history",
            "older messages",
            "mensajes antiguos",
            "cargar historial",
            "backfill",
            "sync history",
        ],
    },
    ToolCatalogEntry {
        name: "archive_chat",
        toolset: "admin",
        mutating: true,
        summary: "Archive or unarchive a WhatsApp chat.",
        keywords: &["archive", "unarchive", "archivar", "desarchivar"],
    },
    ToolCatalogEntry {
        name: "pin_chat",
        toolset: "admin",
        mutating: true,
        summary: "Pin or unpin a WhatsApp chat at the top of the list.",
        keywords: &["pin", "unpin", "fijar", "desfijar", "anclar"],
    },
    ToolCatalogEntry {
        name: "mute_chat",
        toolset: "admin",
        mutating: true,
        summary: "Mute or unmute notifications for a WhatsApp chat.",
        keywords: &[
            "mute",
            "unmute",
            "silenciar",
            "desilenciar",
            "notifications",
            "notificaciones",
        ],
    },
    ToolCatalogEntry {
        name: "lock_chat",
        toolset: "admin",
        mutating: true,
        summary: "Mark or unmark a chat as locked/restricted.",
        keywords: &[
            "lock chat",
            "bloquear chat",
            "restringir chat",
            "ocultar chat",
            "hide chat",
        ],
    },
    ToolCatalogEntry {
        name: "star_message",
        toolset: "admin",
        mutating: true,
        summary: "Star or unstar an important WhatsApp message.",
        keywords: &[
            "star", "unstar", "destacar", "favorito", "bookmark", "estrella",
        ],
    },
    ToolCatalogEntry {
        name: "mark_chat_as_read",
        toolset: "admin",
        mutating: true,
        summary: "Mark an entire WhatsApp chat as read or unread.",
        keywords: &[
            "mark chat",
            "marcar chat",
            "unread",
            "no leido",
            "leido todo",
        ],
    },
    ToolCatalogEntry {
        name: "delete_message_for_me",
        toolset: "admin",
        mutating: true,
        summary: "Delete a message locally for yourself only.",
        keywords: &["delete for me", "borrar para mi", "eliminar local"],
    },
    ToolCatalogEntry {
        name: "clear_chat",
        toolset: "admin",
        mutating: true,
        summary: "Clear messages from a chat while keeping the conversation entry.",
        keywords: &["clear chat", "vaciar chat", "limpiar conversacion"],
    },
    ToolCatalogEntry {
        name: "delete_chat",
        toolset: "admin",
        mutating: true,
        summary: "Delete an entire chat conversation.",
        keywords: &["delete chat", "eliminar chat", "borrar conversacion"],
    },
    ToolCatalogEntry {
        name: "relink_session",
        toolset: "admin",
        mutating: true,
        summary: "Reset stale WhatsApp Signal session and start fresh QR/code pairing while preserving messages.db.",
        keywords: &[
            "relink",
            "vincular",
            "qr",
            "re-link",
            "reset session",
            "waiting for this message",
            "esperando este mensaje",
            "reparear",
            "logged out",
            "desvinculado",
        ],
    },
    ToolCatalogEntry {
        name: "check_update",
        toolset: "admin",
        mutating: false,
        summary: "Check GitHub Releases in the background and stage a verified update without restarting.",
        keywords: &[
            "check update",
            "buscar actualizacion",
            "new version",
            "nueva version",
            "upgrade",
            "update",
            "actualizar",
        ],
    },
    ToolCatalogEntry {
        name: "apply_update",
        toolset: "admin",
        mutating: true,
        summary: "Apply a staged verified update and restart the daemon only when explicitly confirmed.",
        keywords: &[
            "apply update",
            "aplicar actualizacion",
            "restart",
            "reiniciar",
            "install update",
            "instalar actualizacion",
        ],
    },
    ToolCatalogEntry {
        name: "get_group_info",
        toolset: "groups",
        mutating: false,
        summary: "Get group metadata, description, admins, and participants.",
        keywords: &[
            "group info",
            "info grupo",
            "participantes",
            "participants",
            "members",
            "miembros",
            "admins",
            "administradores",
        ],
    },
    ToolCatalogEntry {
        name: "create_group",
        toolset: "groups",
        mutating: true,
        summary: "Create a new WhatsApp group with initial participants.",
        keywords: &["create group", "crear grupo", "nuevo grupo", "new group"],
    },
    ToolCatalogEntry {
        name: "update_group_subject",
        toolset: "groups",
        mutating: true,
        summary: "Rename a WhatsApp group's subject/title.",
        keywords: &[
            "rename group",
            "cambiar nombre grupo",
            "group subject",
            "titulo grupo",
        ],
    },
    ToolCatalogEntry {
        name: "update_group_description",
        toolset: "groups",
        mutating: true,
        summary: "Update a WhatsApp group's description.",
        keywords: &[
            "group description",
            "descripcion grupo",
            "cambiar descripcion",
        ],
    },
    ToolCatalogEntry {
        name: "manage_group_participants",
        toolset: "groups",
        mutating: true,
        summary: "Add, remove, promote, or demote participants in a WhatsApp group.",
        keywords: &[
            "add member",
            "remove member",
            "promote",
            "demote",
            "agregar participante",
            "sacar del grupo",
            "hacer admin",
            "quitar admin",
            "kick",
        ],
    },
    ToolCatalogEntry {
        name: "get_group_invite_link",
        toolset: "groups",
        mutating: false,
        summary: "Get or reset a WhatsApp group's invite link URL.",
        keywords: &[
            "invite link",
            "enlace invitacion",
            "link del grupo",
            "invitar",
        ],
    },
    ToolCatalogEntry {
        name: "get_group_membership_requests",
        toolset: "groups",
        mutating: false,
        summary: "List pending join requests for a WhatsApp group.",
        keywords: &[
            "membership requests",
            "solicitudes",
            "join requests",
            "aprobar entrada",
        ],
    },
    ToolCatalogEntry {
        name: "leave_group",
        toolset: "groups",
        mutating: true,
        summary: "Leave/exit a WhatsApp group.",
        keywords: &[
            "leave group",
            "salir del grupo",
            "abandonar grupo",
            "exit group",
        ],
    },
    ToolCatalogEntry {
        name: "save_contact",
        toolset: "contacts",
        mutating: true,
        summary: "Save or update a contact in your WhatsApp address book.",
        keywords: &[
            "save contact",
            "guardar contacto",
            "agregar contacto",
            "add contact",
        ],
    },
    ToolCatalogEntry {
        name: "remove_contact",
        toolset: "contacts",
        mutating: true,
        summary: "Remove a contact from your WhatsApp address book.",
        keywords: &[
            "remove contact",
            "eliminar contacto",
            "borrar contacto",
            "delete contact",
        ],
    },
    ToolCatalogEntry {
        name: "check_numbers",
        toolset: "contacts",
        mutating: false,
        summary: "Check whether phone numbers are registered on WhatsApp.",
        keywords: &[
            "check numbers",
            "verificar numero",
            "tiene whatsapp",
            "registered",
            "exists",
            "is on whatsapp",
            "comprobar telefono",
        ],
    },
    ToolCatalogEntry {
        name: "list_blocked_contacts",
        toolset: "contacts",
        mutating: false,
        summary: "List contacts currently blocked on WhatsApp.",
        keywords: &[
            "blocked contacts",
            "contactos bloqueados",
            "blocklist",
            "lista negra",
        ],
    },
    ToolCatalogEntry {
        name: "set_contact_blocked",
        toolset: "contacts",
        mutating: true,
        summary: "Block or unblock a WhatsApp contact.",
        keywords: &[
            "block contact",
            "unblock",
            "bloquear contacto",
            "desbloquear contacto",
            "spam",
        ],
    },
    ToolCatalogEntry {
        name: "get_profile_picture",
        toolset: "contacts",
        mutating: false,
        summary: "Fetch a contact or group profile picture URL.",
        keywords: &[
            "profile picture",
            "avatar",
            "foto de perfil",
            "photo",
            "pfp",
        ],
    },
    ToolCatalogEntry {
        name: "update_profile",
        toolset: "contacts",
        mutating: true,
        summary: "Update your own WhatsApp display name or bio/about text.",
        keywords: &[
            "update profile",
            "mi perfil",
            "cambiar nombre",
            "about",
            "bio",
            "push name",
        ],
    },
    ToolCatalogEntry {
        name: "list_newsletters",
        toolset: "contacts",
        mutating: false,
        summary: "List subscribed WhatsApp Channels / Newsletters.",
        keywords: &["newsletters", "channels", "canales", "suscripciones"],
    },
    ToolCatalogEntry {
        name: "manage_newsletter",
        toolset: "contacts",
        mutating: true,
        summary: "Follow, unfollow, mute, or unmute a WhatsApp Channel / Newsletter.",
        keywords: &[
            "manage newsletter",
            "seguir canal",
            "dejar de seguir",
            "follow channel",
            "unfollow",
        ],
    },
    ToolCatalogEntry {
        name: "get_business_catalog",
        toolset: "business",
        mutating: false,
        summary: "Fetch products from a WhatsApp Business catalog.",
        keywords: &[
            "catalog",
            "catalogo",
            "products",
            "productos",
            "store",
            "tienda",
            "business",
            "precios",
            "prices",
        ],
    },
    ToolCatalogEntry {
        name: "get_business_collections",
        toolset: "business",
        mutating: false,
        summary: "Fetch product collections from a WhatsApp Business account.",
        keywords: &[
            "collections",
            "colecciones",
            "categorias",
            "categories",
            "business collections",
        ],
    },
    ToolCatalogEntry {
        name: "get_business_order",
        toolset: "business",
        mutating: false,
        summary: "Inspect details of a WhatsApp Business order by order ID and token.",
        keywords: &[
            "order",
            "pedido",
            "orden",
            "compra",
            "purchase",
            "business order",
        ],
    },
    ToolCatalogEntry {
        name: "list_unanswered_chats",
        toolset: "core",
        mutating: false,
        summary: "List active WhatsApp threads awaiting your reply, ranked by longest wait time.",
        keywords: &[
            "unanswered",
            "awaiting reply",
            "pending reply",
            "sin responder",
            "pendientes de respuesta",
            "esperando respuesta",
            "triage",
            "followup",
        ],
    },
    ToolCatalogEntry {
        name: "get_chat_analytics",
        toolset: "core",
        mutating: false,
        summary: "Compute local SQLite analytics for a chat: volume, reply latency, peak hours, and media breakdown.",
        keywords: &[
            "chat analytics",
            "analitica de chat",
            "estadisticas conversacion",
            "reply time",
            "tiempo de respuesta",
            "peak hours",
            "top participants",
            "activity metrics",
        ],
    },
    ToolCatalogEntry {
        name: "export_chat",
        toolset: "admin",
        mutating: false,
        summary: "Export chronological messages from a WhatsApp chat in markdown, jsonl, or txt format.",
        keywords: &[
            "export chat",
            "exportar chat",
            "exportar conversacion",
            "transcript",
            "markdown",
            "jsonl",
            "backup chat",
        ],
    },
    ToolCatalogEntry {
        name: "send_sticker",
        toolset: "media",
        mutating: true,
        summary: "Send a static, animated, or audio WebP (.webp) sticker to a WhatsApp chat.",
        keywords: &[
            "sticker",
            "send sticker",
            "enviar sticker",
            "audio sticker",
            "sticker con audio",
            "sticker con sonido",
            "webp",
            "animated sticker",
            "pegatina",
        ],
    },
    ToolCatalogEntry {
        name: "reject_call",
        toolset: "admin",
        mutating: true,
        summary: "Reject an incoming WhatsApp voice or video call over pure-Rust VoIP signaling.",
        keywords: &[
            "reject call",
            "decline call",
            "hang up",
            "rechazar llamada",
            "cortar llamada",
            "colgar llamada",
        ],
    },
    ToolCatalogEntry {
        name: "create_call_link",
        toolset: "groups",
        mutating: true,
        summary: "Create a reusable official WhatsApp voice or video call link.",
        keywords: &[
            "call link",
            "create call link",
            "enlace de llamada",
            "link de videollamada",
            "voice link",
            "video link",
        ],
    },
    ToolCatalogEntry {
        name: "update_group_settings",
        toolset: "groups",
        mutating: true,
        summary: "Update group governance settings: announce_only, locked_info, ephemeral_seconds, or membership_approval.",
        keywords: &[
            "group settings",
            "configuracion grupo",
            "solo administradores",
            "announce only",
            "ephemeral",
            "mensajes temporales",
            "disappearing messages",
            "membership approval",
        ],
    },
    ToolCatalogEntry {
        name: "handle_group_membership_requests",
        toolset: "groups",
        mutating: true,
        summary: "Approve or reject pending WhatsApp group membership requests.",
        keywords: &[
            "approve request",
            "reject request",
            "aprobar solicitud",
            "rechazar solicitud",
            "approve member",
            "aceptar ingreso grupo",
        ],
    },
    ToolCatalogEntry {
        name: "join_group_by_invite",
        toolset: "groups",
        mutating: true,
        summary: "Preview or join a WhatsApp group using an invite code or chat.whatsapp.com link.",
        keywords: &[
            "join group",
            "unirse a grupo",
            "entrar al grupo",
            "invite code",
            "codigo de invitacion",
            "preview invite",
        ],
    },
    ToolCatalogEntry {
        name: "list_communities",
        toolset: "groups",
        mutating: false,
        summary: "List participating WhatsApp Communities and their linked subgroups.",
        keywords: &[
            "communities",
            "comunidades",
            "list communities",
            "listar comunidades",
            "subgroups",
            "subgrupos",
        ],
    },
    ToolCatalogEntry {
        name: "manage_community",
        toolset: "groups",
        mutating: true,
        summary: "Create or manage a WhatsApp Community and its linked subgroups.",
        keywords: &[
            "create community",
            "crear comunidad",
            "manage community",
            "create subgroup",
            "crear subgrupo",
            "link subgroup",
            "vincular subgrupo",
        ],
    },
    ToolCatalogEntry {
        name: "get_newsletter_messages",
        toolset: "contacts",
        mutating: false,
        summary: "Read recent posts from a WhatsApp Channel / Newsletter.",
        keywords: &[
            "newsletter messages",
            "channel posts",
            "mensajes del canal",
            "publicaciones canal",
            "leer canal",
            "read newsletter",
        ],
    },
    ToolCatalogEntry {
        name: "list_labels",
        toolset: "business",
        mutating: false,
        summary: "List WhatsApp Business chat labels and their assigned conversations.",
        keywords: &[
            "list labels",
            "listar etiquetas",
            "etiquetas",
            "business labels",
            "ver etiquetas",
            "tags",
        ],
    },
    ToolCatalogEntry {
        name: "manage_label",
        toolset: "business",
        mutating: true,
        summary: "Create, update, or delete a WhatsApp Business label definition.",
        keywords: &[
            "create label",
            "crear etiqueta",
            "delete label",
            "borrar etiqueta",
            "editar etiqueta",
            "manage label",
        ],
    },
    ToolCatalogEntry {
        name: "set_chat_labels",
        toolset: "business",
        mutating: true,
        summary: "Add or remove WhatsApp Business labels on a specific chat.",
        keywords: &[
            "set chat labels",
            "tag chat",
            "etiquetar chat",
            "asignar etiqueta",
            "quitar etiqueta",
            "add label to chat",
        ],
    },
    ToolCatalogEntry {
        name: "schedule_message",
        toolset: "automation",
        mutating: true,
        summary: "Schedule a persistent outbound WhatsApp text message in SQLite for future delivery.",
        keywords: &[
            "schedule message",
            "programar mensaje",
            "enviar mas tarde",
            "send later",
            "delayed message",
            "programar envio",
        ],
    },
    ToolCatalogEntry {
        name: "list_scheduled_messages",
        toolset: "automation",
        mutating: false,
        summary: "List scheduled outbound WhatsApp messages stored in the local SQLite outbox.",
        keywords: &[
            "scheduled messages",
            "mensajes programados",
            "ver cola programada",
            "list outbox",
            "envios pendientes",
        ],
    },
    ToolCatalogEntry {
        name: "cancel_scheduled_message",
        toolset: "automation",
        mutating: true,
        summary: "Cancel a pending scheduled WhatsApp message by its outbox ID.",
        keywords: &[
            "cancel scheduled",
            "cancelar mensaje programado",
            "anular envio programado",
            "cancel outbox",
        ],
    },
    ToolCatalogEntry {
        name: "set_outbound_kill_switch",
        toolset: "automation",
        mutating: true,
        summary: "Engage or clear the runtime outbound send kill-switch pausing all WhatsApp writes.",
        keywords: &[
            "kill switch",
            "pause sends",
            "emergency stop",
            "pausar envios",
            "interruptor de corte",
            "bloquear salidas",
        ],
    },
];

/// Normalizes a string to lowercase ASCII tokens, folding common Spanish/Latin diacritics.
pub fn normalize_for_search(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for ch in raw.chars() {
        let folded = match ch {
            'á' | 'à' | 'ä' | 'â' | 'Á' | 'À' | 'Ä' | 'Â' => 'a',
            'é' | 'è' | 'ë' | 'ê' | 'É' | 'È' | 'Ë' | 'Ê' => 'e',
            'í' | 'ì' | 'ï' | 'î' | 'Í' | 'Ì' | 'Ï' | 'Î' => 'i',
            'ó' | 'ò' | 'ö' | 'ô' | 'Ó' | 'Ò' | 'Ö' | 'Ô' => 'o',
            'ú' | 'ù' | 'ü' | 'û' | 'Ú' | 'Ù' | 'Ü' | 'Û' => 'u',
            'ñ' | 'Ñ' => 'n',
            c if c.is_ascii_alphanumeric() => c.to_ascii_lowercase(),
            '_' | '-' => ' ',
            _ => ' ',
        };
        out.push(folded);
    }
    out
}

fn tokenize(raw: &str) -> Vec<String> {
    const STOPWORDS: &[&str] = &[
        "a", "an", "and", "are", "as", "at", "be", "by", "de", "del", "do", "el", "en", "for",
        "from", "how", "i", "in", "is", "it", "la", "las", "le", "lo", "los", "me", "my", "of",
        "on", "or", "para", "por", "que", "se", "the", "to", "un", "una", "with", "con", "mi",
        "mis", "want", "quiero", "puedo", "need", "necesito", "please", "whatsapp",
    ];
    normalize_for_search(raw)
        .split_whitespace()
        .filter(|tok| tok.len() >= 2 && !STOPWORDS.contains(tok))
        .map(str::to_string)
        .collect()
}

/// Ranks tools in [`TOOL_CATALOG`] matching `query`, preserving active/disabled visibility.
pub fn discover_matching_tools(
    query: &str,
    toolset_filter: Option<&str>,
    active_names: &HashSet<String>,
    include_disabled: bool,
    limit: usize,
) -> DiscoverToolsResponse {
    let norm_query = normalize_for_search(query);
    let query_tokens = tokenize(query);
    let ts_filter = toolset_filter
        .map(|s| s.trim().to_ascii_lowercase())
        .filter(|s| !s.is_empty());
    let limit = limit.clamp(1, TOOL_CATALOG.len());

    let mut scored: Vec<(u32, usize, DiscoveredTool)> = Vec::new();

    for (idx, entry) in TOOL_CATALOG.iter().enumerate() {
        if let Some(ref ts) = ts_filter
            && entry.toolset != ts
        {
            continue;
        }
        let enabled = active_names.contains(entry.name);
        if !include_disabled && !enabled {
            continue;
        }

        let norm_name = normalize_for_search(entry.name);
        let norm_summary = normalize_for_search(entry.summary);
        let norm_keywords: Vec<String> = entry
            .keywords
            .iter()
            .map(|k| normalize_for_search(k))
            .collect();

        let mut score: u32 = 0;

        if norm_query.trim().is_empty() {
            score = 10;
        } else {
            if norm_query.trim() == norm_name || query.trim().eq_ignore_ascii_case(entry.name) {
                score += 200;
            } else if norm_query.contains(&norm_name) {
                score += 120;
            }

            // Phrase match on keywords (strong signal for multi-word intents like "voice note" or "check numbers")
            for kw in &norm_keywords {
                if kw.contains(' ') && norm_query.contains(kw.as_str()) {
                    score += 85;
                } else if !kw.is_empty() && query_tokens.iter().any(|t| t == kw.as_str()) {
                    score += 45;
                }
            }

            // Token-level matches across name, keywords, and summary
            let name_tokens: Vec<&str> = norm_name.split_whitespace().collect();
            let summary_tokens: Vec<&str> = norm_summary.split_whitespace().collect();
            for tok in &query_tokens {
                if name_tokens.iter().any(|nt| nt == tok) {
                    score += 38;
                } else if name_tokens.iter().any(|nt| {
                    nt.starts_with(tok.as_str()) || (tok.len() >= 4 && tok.starts_with(nt))
                }) {
                    score += 20;
                }

                if norm_keywords.iter().any(|kw| {
                    kw.split_whitespace()
                        .any(|kwt| kwt == tok || (tok.len() >= 4 && kwt.starts_with(tok.as_str())))
                }) {
                    score += 22;
                }

                if summary_tokens.iter().any(|st| st == tok) {
                    score += 12;
                } else if tok.len() >= 4
                    && summary_tokens.iter().any(|st| st.starts_with(tok.as_str()))
                {
                    score += 6;
                }
            }
        }

        if score == 0 {
            continue;
        }

        let enable_hint = if enabled {
            None
        } else {
            Some(format!(
                "Restart MCP server with `--toolsets default,{}` or `--toolsets all` to enable `{}`.",
                entry.toolset, entry.name
            ))
        };

        scored.push((
            score,
            idx,
            DiscoveredTool {
                name: entry.name.to_string(),
                toolset: entry.toolset.to_string(),
                mutating: entry.mutating,
                enabled,
                score,
                summary: entry.summary.to_string(),
                enable_hint,
            },
        ));
    }

    scored.sort_by(|a, b| b.0.cmp(&a.0).then_with(|| a.1.cmp(&b.1)));
    let matches = scored
        .into_iter()
        .take(limit)
        .map(|(_, _, item)| item)
        .collect();

    DiscoverToolsResponse {
        query: query.to_string(),
        total_catalog_tools: TOOL_CATALOG.len(),
        active_tools_count: active_names.len(),
        matches,
    }
}
