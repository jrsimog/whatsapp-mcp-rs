//! Entrypoint for the native Rust `whatsapp-mcp-rs` daemon and MCP CLI.

mod cli;

use clap::Parser;
use tracing_subscriber::EnvFilter;

use cli::args::Cli;

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    init_tracing();
    let cli = Cli::parse();
    cli::dispatch(cli).await
}

fn init_tracing() {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("whatsapp_mcp_rs=info,whatsapp_rust::retry=info,warn"));
    tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(std::io::stderr)
        .with_ansi(false)
        .init();
}

#[cfg(test)]
mod tests {
    use clap::CommandFactory;

    use super::cli::args::Cli;
    use super::cli::resolve_read_only_api_token;

    #[test]
    fn cli_binds_canonical_read_only_api_token_and_vault_encrypt_env_vars() {
        let cmd = Cli::command();
        let daemon = cmd
            .find_subcommand("daemon")
            .expect("daemon subcommand must exist");
        let ro_arg = daemon
            .get_arguments()
            .find(|a| a.get_id() == "read_only_api_token")
            .expect("read_only_api_token argument must exist");
        assert_eq!(
            ro_arg.get_env().and_then(|v| v.to_str()),
            Some("WA_MCP_READ_ONLY_API_TOKEN")
        );

        let vault = cmd
            .find_subcommand("vault")
            .expect("vault subcommand must exist");
        let export = vault
            .find_subcommand("export")
            .expect("vault export subcommand must exist");
        let enc_arg = export
            .get_arguments()
            .find(|a| a.get_id() == "encrypt")
            .expect("encrypt argument must exist");
        assert_eq!(
            enc_arg.get_env().and_then(|v| v.to_str()),
            Some("WA_VAULT_ENCRYPT")
        );
    }

    #[test]
    fn resolve_read_only_api_token_prefers_canonical_and_falls_back_to_legacy() {
        assert_eq!(
            resolve_read_only_api_token(
                Some("primary-ro-token".to_string()),
                Some("legacy".to_string())
            ),
            Some("primary-ro-token".to_string())
        );
        assert_eq!(
            resolve_read_only_api_token(None, Some("legacy-ro-token".to_string())),
            Some("legacy-ro-token".to_string())
        );
        assert_eq!(
            resolve_read_only_api_token(Some("   ".to_string()), Some("   ".to_string())),
            None
        );
    }
}
