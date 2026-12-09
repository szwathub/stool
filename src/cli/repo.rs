use clap::{Args, Subcommand};
use std::path::PathBuf;

#[derive(Args, Debug)]
#[command(about = "Manage repository-local Git settings")]
pub struct RepoCommand {
    /// Repository directory (defaults to the current directory)
    #[arg(long, global = true, value_name = "DIR")]
    pub path: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Subcommand, Debug)]
pub enum Commands {
    /// Select a repository identity from ~/.git-clone-init.toml or simple legacy rules
    Config {
        /// Identity ID (required without terminal input)
        #[arg(long, value_name = "ID", conflicts_with = "list")]
        identity: Option<String>,
        /// List identities without changing configuration
        #[arg(long, conflicts_with = "dry_run")]
        list: bool,
        /// Remote used only to recommend identities (default: the only remote, otherwise origin)
        #[arg(long, value_name = "NAME")]
        remote: Option<String>,
        /// Preview the selected identity without writing Git configuration
        #[arg(long)]
        dry_run: bool,
    },
    /// Inspect and configure the repository's OpenPGP signing key
    Signingkey {
        #[command(subcommand)]
        command: Option<Signingkey>,
    },
}

#[derive(Subcommand, Debug)]
pub enum Signingkey {
    /// List usable local OpenPGP signing keys
    List,
    /// Select a key and enable automatic commit signing in this repository
    Set {
        /// Full primary key or signing subkey fingerprint; prompt when omitted
        fingerprint: Option<String>,
        /// Preview without signing or writing configuration
        #[arg(long)]
        dry_run: bool,
    },
    /// Sign and verify temporary data without creating a commit
    Verify,
    /// Remove only the repository-local signing key override
    Reset {
        /// Preview without changing configuration
        #[arg(long)]
        dry_run: bool,
    },
}
