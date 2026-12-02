//! Command-line surface: `naivault-headless [PATH]... [OPTIONS]` serves every
//! vault given on one port; anything the caller omits is asked for
//! interactively, in this order: vault path, client ACL, port, pairing.
//! `check`, `ls`, `export` and `upgrade` are one-shot vault tools.

use clap::Parser;

/// Supported default access levels for remote clients. `write` currently only
/// widens reads plus the future mutation routes; the protocol reports it as
/// `read/write` intent.
#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Acl {
    None,
    Read,
    Write,
}

impl Acl {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Read => "read",
            Self::Write => "write",
        }
    }
}

#[derive(Debug, clap::Parser)]
#[command(
    name = "naivault-headless",
    about = "Serve NaiVault .nvlhd vaults over LAN without the desktop app.",
    after_help = "Every vault given is served on one port. Clients connect with the desktop app's \
\"Connect to remote vault\", or any protocol v4 client, and pick a vault there. \
Password vaults log clients in with the vault password; open vaults can require a pairing code \
(--pairing), shown on the dashboard and in the logs."
)]
#[command(args_conflicts_with_subcommands = true)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Option<Tool>,

    /// Paths to the .nvlhd vault files to serve.
    pub vault_paths: Vec<String>,

    /// Upgrade any legacy .naivl given into a .nvlhd next to it (the .naivl
    /// is left in place), then serve the .nvlhd.
    #[arg(long)]
    pub upgrade: bool,

    /// Default access for connected clients: none, read, or write.
    #[arg(long, value_enum)]
    pub acl: Option<Acl>,

    /// TCP port: a number, or `auto` to let the OS pick a free one.
    #[arg(long)]
    pub port: Option<String>,

    /// Master password of a password-protected vault. Repeat it for several
    /// vaults: each one unlocks with whichever given password opens it.
    #[arg(long = "password")]
    pub passwords: Vec<String>,

    /// Open vaults: require a pairing code from new devices (stored in the vault).
    #[arg(long, conflicts_with = "no_pairing")]
    pub pairing: bool,

    /// Open vaults: let any device connect without a pairing code (stored in the vault).
    #[arg(long)]
    pub no_pairing: bool,

    /// Serve on 127.0.0.1 only; disables LAN discovery.
    #[arg(long)]
    pub loopback: bool,

    /// Print plain logs instead of the interactive dashboard.
    #[arg(long)]
    pub no_tui: bool,
}

/// One-shot tools. Each opens one vault (read-only unless it must write),
/// trying it without a password first, then each `--password`.
#[derive(Debug, clap::Subcommand)]
pub enum Tool {
    /// Check a vault: its index, that no data overlaps, and with --deep
    /// every stored image. Exits 1 when problems remain.
    Check {
        vault: String,
        /// Also read every stream, authenticating each page and its digest.
        #[arg(long)]
        deep: bool,
        /// Rebuild the free-space lists (what recovery after a crash does) first.
        #[arg(long)]
        repair: bool,
        #[arg(long = "password")]
        passwords: Vec<String>,
    },
    /// List a vault's images, newest first, or its categories.
    Ls {
        vault: String,
        /// List categories with their image counts instead of images.
        #[arg(long)]
        categories: bool,
        /// Only images in this category (by title).
        #[arg(long)]
        category: Option<String>,
        /// Only images with a tag or category containing this text.
        #[arg(long)]
        search: Option<String>,
        /// At most this many images (0 for all).
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long = "password")]
        passwords: Vec<String>,
    },
    /// Write the vault as folders: one per category (an image in several
    /// categories is written to each) and Uncategorized.
    Export {
        vault: String,
        /// Folder to write into; created if missing.
        dir: String,
        /// Leave the NovelAI metadata out of the exported PNGs.
        #[arg(long)]
        strip_metadata: bool,
        #[arg(long = "password")]
        passwords: Vec<String>,
    },
    /// Convert a legacy .naivl into a .nvlhd (the .naivl is kept).
    Upgrade {
        vault: String,
        /// Where to write the .nvlhd (default: next to the .naivl).
        #[arg(long)]
        target: Option<String>,
        #[arg(long = "password")]
        passwords: Vec<String>,
    },
}

/// What the command line asks for.
#[derive(Debug)]
pub enum Invocation {
    Serve(Options),
    Tool(Tool),
}

#[derive(Debug)]
pub struct Options {
    pub vault_paths: Vec<String>,
    pub acl: Acl,
    pub port: Option<u16>,
    pub passwords: Vec<String>,
    /// For open vaults; `None` keeps the setting stored in each vault.
    pub pairing: Option<bool>,
    pub loopback: bool,
    pub no_tui: bool,
    pub upgrade: bool,
}

pub fn parse() -> Result<Invocation, String> {
    let mut cli = Cli::try_parse().map_err(|error| error.render().to_string())?;
    match cli.command.take() {
        Some(tool) => Ok(Invocation::Tool(tool)),
        None => resolve(cli).map(Invocation::Serve),
    }
}

fn resolve(cli: Cli) -> Result<Options, String> {
    let can_prompt = !cli.no_tui;

    let vault_paths = match cli.vault_paths {
        paths if !paths.is_empty() => paths,
        _ if can_prompt => vec![crate::prompt::ask_vault_path()?],
        _ => {
            return Err("missing VAULT_PATHS (pass them as arguments or run in a terminal)".into());
        }
    };

    let acl = match cli.acl {
        Some(acl) => acl,
        None if can_prompt => crate::prompt::ask_acl()?,
        None => Acl::Read,
    };

    let port = match cli.port.as_deref() {
        Some(raw) => parse_port(raw)?,
        None if can_prompt => crate::prompt::ask_port()?,
        None => None,
    };

    // Password vaults never use pairing codes; with only passwords given,
    // there is no open vault to ask about.
    let pairing = match pairing_override(cli.pairing, cli.no_pairing) {
        Some(required) => Some(required),
        None if can_prompt && cli.passwords.len() < vault_paths.len() => {
            crate::prompt::ask_pairing()?
        }
        None => None,
    };

    Ok(Options {
        vault_paths,
        acl,
        port,
        passwords: cli.passwords,
        pairing,
        loopback: cli.loopback,
        no_tui: cli.no_tui,
        upgrade: cli.upgrade,
    })
}

pub(crate) fn parse_port(raw: &str) -> Result<Option<u16>, String> {
    if raw.eq_ignore_ascii_case("auto") || raw == "0" {
        return Ok(None);
    }
    raw.parse::<u16>()
        .map(Some)
        .map_err(|_| format!("invalid port {raw:?}; use a number from 1-65535 or \"auto\""))
}

fn pairing_override(pairing: bool, no_pairing: bool) -> Option<bool> {
    match (pairing, no_pairing) {
        (true, _) => Some(true),
        (_, true) => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options(args: &[&str]) -> Result<Options, String> {
        let cli = Cli::try_parse_from(
            ["naivault-headless", "vault.naivl", "--no-tui"]
                .iter()
                .chain(args),
        )
        .map_err(|error| error.to_string())?;
        resolve(cli)
    }

    #[test]
    fn pairing_flags_map_to_an_override() {
        assert_eq!(options(&["--pairing"]).unwrap().pairing, Some(true));
        assert_eq!(options(&["--no-pairing"]).unwrap().pairing, Some(false));
        assert_eq!(options(&[]).unwrap().pairing, None);
    }

    #[test]
    fn pairing_flags_are_mutually_exclusive() {
        assert!(options(&["--pairing", "--no-pairing"]).is_err());
    }

    #[test]
    fn tools_parse_as_subcommands() {
        let cli = Cli::try_parse_from([
            "naivault-headless",
            "export",
            "v.nvlhd",
            "out",
            "--strip-metadata",
            "--password",
            "pw",
        ])
        .unwrap();
        match cli.command {
            Some(Tool::Export {
                vault,
                dir,
                strip_metadata,
                passwords,
            }) => {
                assert_eq!((vault.as_str(), dir.as_str()), ("v.nvlhd", "out"));
                assert!(strip_metadata);
                assert_eq!(passwords, ["pw"]);
            }
            other => panic!("{other:?}"),
        }
        let cli = Cli::try_parse_from(["naivault-headless", "check", "v.nvlhd", "--deep"]).unwrap();
        assert!(matches!(cli.command, Some(Tool::Check { deep: true, .. })));
        // Serving still takes bare paths.
        let cli = Cli::try_parse_from(["naivault-headless", "a.nvlhd", "--no-tui"]).unwrap();
        assert!(cli.command.is_none());
        assert_eq!(cli.vault_paths, ["a.nvlhd"]);
    }

    #[test]
    fn several_vaults_and_passwords_are_accepted() {
        let options = options(&["second.naivl", "--password", "a", "--password", "b"]).unwrap();
        assert_eq!(options.vault_paths, ["vault.naivl", "second.naivl"]);
        assert_eq!(options.passwords, ["a", "b"]);
    }
}
