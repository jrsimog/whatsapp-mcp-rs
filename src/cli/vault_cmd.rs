//! Portable vault export and merge CLI subcommands.

use anyhow::Context;

use super::args::VaultCommand;
use whatsapp_mcp_rs::domain::vault::{export_vault_with_options, merge_vault};
use whatsapp_mcp_rs::storage::sqlite::SqliteMessageStore;

pub fn run_vault(action: VaultCommand) -> anyhow::Result<()> {
    match action {
        VaultCommand::Export {
            store_dir,
            output,
            passphrase,
            encrypt,
        } => {
            let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
                .context("failed opening SQLite message store")?;
            let report = export_vault_with_options(&store, &output, passphrase.as_deref(), encrypt)
                .context("vault export failed")?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
        VaultCommand::Merge {
            store_dir,
            input,
            passphrase,
        } => {
            let store = SqliteMessageStore::open(&store_dir.join("messages.db"))
                .context("failed opening SQLite message store")?;
            let report =
                merge_vault(&store, &input, passphrase.as_deref()).context("vault merge failed")?;
            println!("{}", serde_json::to_string_pretty(&report)?);
            Ok(())
        }
    }
}
