//! CLI command dispatch and shared security policy builder.

pub mod admin_cmd;
pub mod args;
pub mod daemon_cmd;
pub mod mcp_cmd;
pub mod presence_cmd;
pub mod vault_cmd;

use std::path::Path;

use anyhow::Context;

use args::{Cli, Command};
use whatsapp_mcp_rs::domain::security::{AllowedHostsPolicy, SecurityPolicy, UntrustedFenceMode};

pub async fn dispatch(cli: Cli) -> anyhow::Result<()> {
    match cli.command {
        Command::Daemon(args) => daemon_cmd::run_daemon(*args).await,
        Command::Mcp(args) => mcp_cmd::run_mcp(*args).await,
        Command::Health {
            store_dir,
            api_url,
            api_token,
        } => admin_cmd::run_health(store_dir, api_url, api_token).await,
        Command::Stats {
            store_dir,
            api_url,
            api_token,
            window_hours,
            json,
        } => admin_cmd::run_stats(store_dir, api_url, api_token, window_hours, json).await,
        Command::Browsers => {
            admin_cmd::run_browsers();
            Ok(())
        }
        Command::SetLockCode { store_dir } => admin_cmd::run_set_lock_code(store_dir),
        Command::Unlock {
            store_dir,
            api_url,
            api_token,
            ttl_seconds,
        } => admin_cmd::run_unlock(store_dir, api_url, api_token, ttl_seconds).await,
        Command::Lock {
            store_dir,
            api_url,
            api_token,
        } => admin_cmd::run_lock(store_dir, api_url, api_token).await,
        Command::Doctor {
            store_dir,
            api_url,
            api_token,
        } => admin_cmd::run_doctor(store_dir, api_url, api_token).await,
        Command::Vault { action } => vault_cmd::run_vault(action),
        Command::Presence {
            target,
            wait_seconds,
            store_dir,
            api_url,
            api_token,
        } => presence_cmd::run_presence(target, wait_seconds, store_dir, api_url, api_token).await,
    }
}

pub fn resolve_read_only_api_token(
    primary: Option<String>,
    legacy_env: Option<String>,
) -> Option<String> {
    primary
        .filter(|s| !s.trim().is_empty())
        .or_else(|| legacy_env.filter(|s| !s.trim().is_empty()))
}

pub(super) struct SecurityBuildInput<'a> {
    pub read_only: bool,
    pub allow_recipients: Option<&'a str>,
    pub allow_chats: Option<&'a str>,
    pub send_dirs: Option<&'a str>,
    pub store_dir: &'a Path,
    pub confirm_send: bool,
    pub scrub_inbound: bool,
    pub untrusted_fence: &'a str,
    pub allowed_hosts: AllowedHostsPolicy,
    pub max_sends_per_minute: Option<u32>,
    pub max_sends_per_day: Option<u32>,
    pub kill_switch: bool,
    pub send_jitter_ms: Option<u64>,
    pub max_media_mb: Option<u64>,
    pub read_only_api_token: Option<&'a str>,
    pub dedup_window_secs: Option<u64>,
}

pub(super) fn build_security_policy(
    input: SecurityBuildInput<'_>,
) -> anyhow::Result<SecurityPolicy> {
    let fence_mode = if !input.scrub_inbound {
        UntrustedFenceMode::Off
    } else {
        UntrustedFenceMode::parse(input.untrusted_fence).context("invalid --untrusted-fence")?
    };
    let policy = SecurityPolicy::new(input.read_only, input.allow_recipients)
        .context("invalid --allow-recipients")?
        .with_allowed_chats(input.allow_chats)
        .context("invalid --allow-chats")?
        .with_store_dir(Some(input.store_dir))
        .with_send_dirs(input.send_dirs)
        .context("invalid --send-dirs")?
        .with_confirm_send(input.confirm_send)
        .with_fence_mode(fence_mode)
        .with_allowed_hosts(input.allowed_hosts)
        .with_max_sends_per_minute(input.max_sends_per_minute)
        .with_max_sends_per_day(input.max_sends_per_day)
        .with_send_jitter_ms(input.send_jitter_ms)
        .with_kill_switch(input.kill_switch)
        .with_max_media_mb(input.max_media_mb)
        .with_read_only_api_token(input.read_only_api_token)
        .with_dedup_window_secs(input.dedup_window_secs);
    Ok(policy)
}
