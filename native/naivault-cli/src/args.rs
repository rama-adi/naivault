//! Command-line surface: `naivault-headless [PATH] [OPTIONS]`. Anything the
//! caller omits is asked for interactively, in this order: vault path, client
//! ACL, port, pairing.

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
    about = "Serve a NaiVault .naivl vault over LAN without the desktop app.",
    after_help = "Clients connect with the desktop app's \"Connect to remote vault\", or any protocol v3 client. \
Password vaults log clients in with the vault password; open vaults can require a pairing code \
(--pairing), shown on the dashboard and in the logs."
)]
pub struct Cli {
    /// Path to the .naivl vault file.
    pub vault_path: Option<String>,

    /// Default access for connected clients: none, read, or write.
    #[arg(long, value_enum)]
    pub acl: Option<Acl>,

    /// TCP port: a number, or `auto` to let the OS pick a free one.
    #[arg(long)]
    pub port: Option<String>,

    /// Master password of a password-protected vault (open vaults refuse one).
    #[arg(long)]
    pub password: Option<String>,

    /// Open vaults: require a pairing code from new devices (stored in the vault).
    #[arg(long, conflicts_with = "no_pairing")]
    pub pairing: bool,

    /// Open vaults: let any device connect without a pairing code (stored in the vault).
    #[arg(long)]
    pub no_pairing: bool,

    /// Bind to 127.0.0.1 only; disables LAN discovery responders.
    #[arg(long)]
    pub loopback: bool,

    /// Print plain logs instead of the interactive dashboard.
    #[arg(long)]
    pub no_tui: bool,
}

#[derive(Debug)]
pub struct Options {
    pub vault_path: String,
    pub acl: Acl,
    pub port: Option<u16>,
    pub password: Option<String>,
    /// `None` keeps the pairing setting stored in the vault.
    pub pairing: Option<bool>,
    pub loopback: bool,
    pub no_tui: bool,
}

pub fn parse() -> Result<Options, String> {
    let cli = Cli::try_parse().map_err(|error| error.render().to_string())?;
    resolve(cli)
}

fn resolve(cli: Cli) -> Result<Options, String> {
    let can_prompt = !cli.no_tui;

    let vault_path = match cli.vault_path {
        Some(path) => path,
        None if can_prompt => crate::prompt::ask_vault_path()?,
        None => {
            return Err("missing VAULT_PATH (pass it as an argument or run in a terminal)".into());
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

    // Password vaults never use pairing codes, so only ask without one.
    let pairing = match pairing_override(cli.pairing, cli.no_pairing) {
        Some(required) => Some(required),
        None if can_prompt && cli.password.is_none() => crate::prompt::ask_pairing()?,
        None => None,
    };

    Ok(Options {
        vault_path,
        acl,
        port,
        password: cli.password,
        pairing,
        loopback: cli.loopback,
        no_tui: cli.no_tui,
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
}
