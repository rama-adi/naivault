//! `naivault-headless` — serve a `.naivl` vault over the embedded HTTP
//! protocol without the desktop app.
//!
//! The binary opens the vault with the same Rust store the Electron app uses,
//! starts the LAN/loopback server, and then renders a live dashboard (or plain
//! logs with `--no-tui`) until interrupted. Clients log in over protocol v3:
//! with the vault password for password-protected vaults, or with a pairing
//! code (shown here) when an open vault requires one.

mod args;
mod logging;
mod prompt;
mod tui;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use naivault_core as core;

fn main() {
    let options = match args::parse() {
        Ok(options) => options,
        Err(error) => {
            eprintln!("{error}");
            std::process::exit(2);
        }
    };
    if let Err(error) = run(options) {
        eprintln!("error: {error}");
        std::process::exit(1);
    }
}

fn run(options: args::Options) -> Result<(), String> {
    let shutdown = install_shutdown_signals();
    let vault_path = expand_home(&options.vault_path);
    if !vault_path.exists() {
        return Err(format!("no vault file at {}", vault_path.display()));
    }

    let store = open_vault(&vault_path, options.password.as_deref())?;
    let shared = Arc::new(Mutex::new(Some(store)));

    let (event_sender, event_receiver) = core::server::ServerEventSender::new();
    let config = core::server::ServerConfig {
        port: options.port,
        // Client authentication mirrors vault authentication in headless mode.
        password: options.password.clone(),
        default_access: Some(options.acl.as_str().to_string()),
        item_rules: Vec::new(),
        lan_enabled: !options.loopback,
        vault_file_name: vault_path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned()),
        // Password vaults use the password; never store a pairing flag there.
        pairing_required: options.pairing.filter(|_| options.password.is_none()),
        events: Some(event_sender),
    };
    let server = core::server::start(shared.clone(), config)
        .map_err(|error| format!("cannot start server: {error}"))?;

    if options.no_tui || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        logging::serve(&server, &options, event_receiver, &shutdown)
    } else {
        tui::serve(&server, &options, event_receiver, &shutdown)
    }

    // Dropping the handle joins every server thread and frees the ports.
    drop(server);
    // Close the store here, not whenever the last request thread lets go of
    // it: the clean close checkpoints the WAL and leaves one vault file.
    let store = match shared.lock() {
        Ok(mut guard) => guard.take(),
        Err(poisoned) => poisoned.into_inner().take(),
    };
    drop(store);
    println!("Vault closed; ports released.");
    Ok(())
}

/// Ctrl+C (SIGINT) and SIGTERM set the returned flag, which the serve loops
/// poll to stop the server and close the vault cleanly. A second signal while
/// that runs exits at once.
fn install_shutdown_signals() -> Arc<AtomicBool> {
    use signal_hook::consts::{SIGINT, SIGTERM};
    let requested = Arc::new(AtomicBool::new(false));
    for signal in [SIGINT, SIGTERM] {
        // Registered first, so it sees the flag set by an earlier signal.
        let _ = signal_hook::flag::register_conditional_shutdown(signal, 130, requested.clone());
        let _ = signal_hook::flag::register(signal, requested.clone());
    }
    requested
}

/// Open the vault without a password first so open-mode vaults need nothing;
/// only when the file itself demands one does the caller see an error.
fn open_vault(vault_path: &Path, password: Option<&str>) -> Result<core::VaultStore, String> {
    let connect = |password: Option<&str>| -> Result<core::VaultStore, core::StoreError> {
        let conn = rusqlite::Connection::open(vault_path)?;
        core::configure_connection(&conn)?;
        core::VaultStore::unlock(conn, password)
    };

    match connect(password) {
        Ok(store) => Ok(store),
        Err(core::StoreError::MissingPassword) => Err(
            "this vault is password protected; pass --password (or run interactively) to unlock it on this machine"
                .to_string(),
        ),
        Err(core::StoreError::UnexpectedPassword | core::StoreError::PasswordNotExpected) => Err(
            "this vault has no password; drop --password and retry".to_string(),
        ),
        Err(error) => Err(error.to_string()),
    }
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}
