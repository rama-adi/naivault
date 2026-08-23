//! Command-line surface: `naivault-headless [PATH] [OPTIONS]`. Anything the
//! caller omits is asked for interactively, in this order: vault path, client
//! ACL, port.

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
    after_help = "Clients connect with the desktop app's \"Connect to remote vault\", or any protocol v1 client."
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

    /// Master password for password-protected vaults (open vaults ignore it).
    #[arg(long)]
    pub password: Option<String>,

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
    pub server_password: Option<String>,
    pub password: Option<String>,
    pub loopback: bool,
    pub no_tui: bool,
}

pub fn parse() -> Result<Options, String> {
    let cli = Cli::try_parse().map_err(|error| error.render().to_string())?;
    let can_prompt = !cli.no_tui;

    let vault_path = match cli.vault_path {
        Some(path) => path,
        None if can_prompt => crate::prompt::ask_vault_path()?,
        None => {
            return Err("missing VAULT_PATH (pass it as an argument or run in a terminal)".into())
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

    Ok(Options {
        vault_path,
        acl,
        port,
        // The server auth password mirrors desktop behavior: clients must
        // present the vault master password when one protects the file.
        server_password: cli.password.clone(),
        password: cli.password,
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
