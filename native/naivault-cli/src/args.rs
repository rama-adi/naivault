//! Command-line surface: `naivault-headless [PATH]... [OPTIONS]`. Every vault
//! given is served on one port. Anything the caller omits is asked for
//! interactively, in this order: vault path, client ACL, port, pairing.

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
pub struct Cli {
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

pub fn parse() -> Result<Options, String> {
    let cli = Cli::try_parse().map_err(|error| error.render().to_string())?;
    resolve(cli)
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
    fn several_vaults_and_passwords_are_accepted() {
        let options = options(&["second.naivl", "--password", "a", "--password", "b"]).unwrap();
        assert_eq!(options.vault_paths, ["vault.naivl", "second.naivl"]);
        assert_eq!(options.passwords, ["a", "b"]);
    }
}
