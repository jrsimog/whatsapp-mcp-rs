//! Incoming, missed, and terminated VoIP call event handlers with FIFO registry tracking.

use std::sync::{Arc, RwLock};

use chrono::{DateTime, Utc};
use tracing::warn;
use whatsapp_rust::prelude::Client;
use whatsapp_rust::prelude::Jid;
use whatsapp_rust::wacore::types::call::{
    CallAction, CallEndedElsewhere, IncomingCall, MissedCall,
};

use super::{ProtocolEventContext, is_webhook_allowed, ts_to_datetime};
use crate::adapters::whatsapp_native::ActiveCallRegistry;
use crate::domain::models::CallRecord;

fn cache_active_call(slot: &RwLock<ActiveCallRegistry>, call_id: &str, peer: Jid, creator: Jid) {
    match slot.write() {
        Ok(mut guard) => guard.insert(call_id, peer, creator),
        Err(poisoned) => poisoned.into_inner().insert(call_id, peer, creator),
    }
}

fn clear_active_call(slot: &RwLock<ActiveCallRegistry>, call_id: &str) {
    match slot.write() {
        Ok(mut guard) => {
            guard.remove(call_id);
        }
        Err(poisoned) => {
            poisoned.into_inner().remove(call_id);
        }
    }
}

pub(super) async fn handle_incoming_call(
    call: &IncomingCall,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
) {
    ctx.health.record_event("incoming_call");
    let ts = call
        .timestamp
        .map(|t| ts_to_datetime(t.as_secs()))
        .unwrap_or_else(Utc::now);
    match &call.action {
        CallAction::Offer {
            call_id,
            call_creator,
            is_video,
            group_jid,
            ..
        } => {
            handle_call_offer(
                call,
                client,
                ctx,
                call_id,
                call_creator,
                *is_video,
                group_jid.as_ref(),
                ts,
            )
            .await;
        }
        CallAction::OfferNotice {
            call_id,
            call_creator,
            is_video,
            is_group,
        } => {
            handle_call_offer_notice(
                call,
                client,
                ctx,
                call_id,
                call_creator,
                *is_video,
                *is_group,
                ts,
            )
            .await;
        }
        CallAction::Terminate {
            call_id,
            call_creator,
            reason,
            ..
        } => handle_call_terminate(call, ctx, call_id, call_creator, reason.as_deref(), ts),
        _ => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn handle_call_offer(
    call: &IncomingCall,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
    call_id: &str,
    call_creator: &Jid,
    is_video: bool,
    group_jid: Option<&Jid>,
    ts: DateTime<Utc>,
) {
    cache_active_call(
        &ctx.active_calls,
        call_id,
        call.from.clone(),
        call_creator.clone(),
    );
    let creator_str = call_creator.to_string();
    let status = maybe_auto_reject(call, client, ctx, call_id, &creator_str, "incoming call").await;
    let group_str = group_jid.map(ToString::to_string);
    if let Err(err) = ctx.store.upsert_call(&CallRecord {
        call_id: call_id.to_string(),
        caller_jid: creator_str.clone(),
        caller_name: call.notify.clone(),
        group_jid: group_str.clone(),
        is_video,
        is_group: group_jid.is_some(),
        status: status.to_string(),
        timestamp: ts,
    }) {
        warn!(%err, call_id, "failed persisting incoming call");
    }
    let from_str = call.from.to_string();
    emit_call_webhook(
        ctx,
        call_id,
        &creator_str,
        &from_str,
        group_str.as_deref(),
        is_video,
        group_jid.is_some(),
        status,
    );
}

#[allow(clippy::too_many_arguments)]
async fn handle_call_offer_notice(
    call: &IncomingCall,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
    call_id: &str,
    call_creator: &Jid,
    is_video: bool,
    is_group: bool,
    ts: DateTime<Utc>,
) {
    cache_active_call(
        &ctx.active_calls,
        call_id,
        call.from.clone(),
        call_creator.clone(),
    );
    let creator_str = call_creator.to_string();
    let status = maybe_auto_reject(call, client, ctx, call_id, &creator_str, "call notice").await;
    if let Err(err) = ctx.store.upsert_call(&CallRecord {
        call_id: call_id.to_string(),
        caller_jid: creator_str.clone(),
        caller_name: call.notify.clone(),
        group_jid: None,
        is_video,
        is_group,
        status: status.to_string(),
        timestamp: ts,
    }) {
        warn!(%err, call_id, "failed persisting call notice");
    }
    let from_str = call.from.to_string();
    emit_call_webhook(
        ctx,
        call_id,
        &creator_str,
        &from_str,
        None,
        is_video,
        is_group,
        status,
    );
}

pub(in crate::adapters::whatsapp_native) fn should_auto_reject_call(
    ctx: &ProtocolEventContext,
    caller_jid: &str,
) -> bool {
    if !ctx.auto_reject_calls {
        return false;
    }
    let Some(ref policy) = ctx.security_policy else {
        return false;
    };
    if policy.read_only || policy.is_kill_switch_enabled() {
        return false;
    }
    if !ctx.chat_lock.is_unlocked() && ctx.store.is_chat_locked(caller_jid).unwrap_or(true) {
        return false;
    }
    let candidates = ctx.store.resolve_jid_equivalents(caller_jid);
    policy
        .check_write_candidates(Some(caller_jid), &candidates)
        .is_ok()
}

async fn maybe_auto_reject(
    call: &IncomingCall,
    client: &Arc<Client>,
    ctx: &ProtocolEventContext,
    call_id: &str,
    caller_jid: &str,
    label: &str,
) -> &'static str {
    if !should_auto_reject_call(ctx, caller_jid) {
        return "incoming";
    }
    match client.voip().reject(call).await {
        Ok(()) => {
            clear_active_call(&ctx.active_calls, call_id);
            "auto_rejected"
        }
        Err(err) => {
            warn!(%err, %call_id, label, "auto-reject failed");
            "incoming"
        }
    }
}

fn handle_call_terminate(
    call: &IncomingCall,
    ctx: &ProtocolEventContext,
    call_id: &str,
    call_creator: &Jid,
    reason: Option<&str>,
    ts: DateTime<Utc>,
) {
    clear_active_call(&ctx.active_calls, call_id);
    let status = match reason {
        Some("accepted_elsewhere") => "accepted_elsewhere",
        Some("rejected_elsewhere") => "rejected_elsewhere",
        Some("timeout") | Some("group_call_ended") | None => "missed",
        Some(_) => "ended",
    };
    if let Err(err) = ctx.store.upsert_call(&CallRecord {
        call_id: call_id.to_string(),
        caller_jid: call_creator.to_string(),
        caller_name: call.notify.clone(),
        group_jid: None,
        is_video: false,
        is_group: false,
        status: status.to_string(),
        timestamp: ts,
    }) {
        warn!(%err, call_id, "failed persisting terminated call");
    }
}

pub(super) fn handle_missed_call(missed: &MissedCall, ctx: &ProtocolEventContext) {
    ctx.health.record_event("missed_call");
    clear_active_call(&ctx.active_calls, &missed.call_id);
    if let Err(err) = ctx.store.upsert_call(&CallRecord {
        call_id: missed.call_id.clone(),
        caller_jid: missed.from.to_string(),
        caller_name: None,
        group_jid: None,
        is_video: false,
        is_group: false,
        status: "missed".to_string(),
        timestamp: ts_to_datetime(missed.timestamp.as_secs()),
    }) {
        warn!(%err, call_id = %missed.call_id, "failed persisting missed call");
    }
}

pub(super) fn handle_call_ended_elsewhere(ended: &CallEndedElsewhere, ctx: &ProtocolEventContext) {
    ctx.health.record_event("call_ended_elsewhere");
    clear_active_call(&ctx.active_calls, &ended.call_id);
    if let Err(err) = ctx.store.upsert_call(&CallRecord {
        call_id: ended.call_id.clone(),
        caller_jid: ended.from.to_string(),
        caller_name: None,
        group_jid: None,
        is_video: false,
        is_group: false,
        status: format!("{:?}", ended.outcome).to_ascii_lowercase(),
        timestamp: ts_to_datetime(ended.timestamp.as_secs()),
    }) {
        warn!(%err, call_id = %ended.call_id, "failed persisting call ended elsewhere");
    }
}

#[allow(clippy::too_many_arguments)]
fn emit_call_webhook(
    ctx: &ProtocolEventContext,
    call_id: &str,
    creator_jid: &str,
    from_jid: &str,
    group_jid: Option<&str>,
    is_video: bool,
    is_group: bool,
    status: &str,
) {
    let Some(ref wh) = ctx.webhooks else {
        return;
    };
    let (primary, extra_lock, allow_extra): (&str, Vec<&str>, Vec<&str>) = match group_jid {
        Some(gid) => (gid, vec![creator_jid, from_jid], Vec::new()),
        None => (creator_jid, vec![from_jid], vec![from_jid]),
    };
    if !is_webhook_allowed(ctx, primary, &extra_lock, &allow_extra) {
        return;
    }
    wh.emit(
        "call",
        serde_json::json!({
            "call_id": call_id,
            "caller_jid": creator_jid,
            "is_video": is_video,
            "is_group": is_group,
            "status": status,
        }),
    );
}
