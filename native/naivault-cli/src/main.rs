//! `naivault-headless` — serve `.nvlhd` vaults over the embedded HTTP
//! protocol without the desktop app.
//!
//! The binary opens each vault with the same Rust store the Electron app uses,
//! mounts them all on one server (one port), and then renders a live dashboard
//! (or plain logs with `--no-tui`) until interrupted. Clients pick a vault and
//! log in over protocol v4: with the vault password for password-protected
//! vaults, or with a pairing code (shown here) when an open vault requires one.

mod args;
mod logging;
mod prompt;
mod tui;

use std::path::{Path, PathBuf};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

use naivault_core as core;

/// One vault being served.
pub(crate) struct Served {
    /// As given on the command line.
    pub path: String,
    /// The file name clients see, e.g. `archive.nvlhd`.
    pub name: String,
    pub mount: core::VaultMount,
    store: Arc<Mutex<Option<core::Vault>>>,
}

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
    // Unlock everything before serving anything, so a bad path or password
    // fails the start instead of leaving some vaults up.
    let mut opened = Vec::new();
    for raw in &options.vault_paths {
        let mut path = expand_home(raw);
        if !path.exists() {
            return Err(format!("no vault file at {}", path.display()));
        }
        if core::vault::legacy::is_legacy_vault(&path).unwrap_or(false) {
            path = upgrade_legacy(&path, &options)?;
        }
        let (store, password) = open_vault(&path, &options.passwords)?;
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_else(|| raw.clone());
        opened.push((raw.clone(), name, store, password));
    }

    let (event_sender, event_receiver) = core::server::ServerEventSender::new();
    let hub = core::Hub::start(core::HubConfig {
        port: options.port,
        events: Some(event_sender),
    })
    .map_err(|error| format!("cannot start server: {error}"))?;
    let mut served = Vec::new();
    for (path, name, store, password) in opened {
        let store = Arc::new(Mutex::new(Some(store)));
        let config = core::MountConfig {
            // Password vaults never use pairing codes; never store a flag there.
            pairing_required: options.pairing.filter(|_| password.is_none()),
            // Client authentication mirrors vault authentication in headless mode.
            password,
            default_access: Some(options.acl.as_str().to_string()),
            item_rules: Vec::new(),
            lan_enabled: !options.loopback,
            vault_file_name: Some(name.clone()),
        };
        let mount = hub
            .mount(store.clone(), config)
            .map_err(|error| format!("cannot serve {name}: {error}"))?;
        served.push(Served {
            path,
            name,
            mount,
            store,
        });
    }
    // The mounts keep the hub running; the last one to go stops it.
    drop(hub);

    if options.no_tui || !std::io::IsTerminal::is_terminal(&std::io::stdin()) {
        logging::serve(&served, &options, event_receiver, &shutdown)
    } else {
        tui::serve(&served, &options, event_receiver, &shutdown)
    }

    for vault in served {
        // Unmounting the last vault joins every server thread and frees the port.
        drop(vault.mount);
        // Close the store here, not whenever the last request thread lets go
        // of it: the clean close marks the vault clean and drops its journal.
        let store = match vault.store.lock() {
            Ok(mut guard) => guard.take(),
            Err(poisoned) => poisoned.into_inner().take(),
        };
        drop(store);
    }
    println!("Vaults closed; port released.");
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

/// Opens the vault without a password first so open-mode vaults need
/// nothing; a password vault then tries each given password. Returns the
/// store and the password that opened it.
fn open_vault(
    vault_path: &Path,
    passwords: &[String],
) -> Result<(core::Vault, Option<String>), String> {
    with_passwords(vault_path, passwords, |password| {
        core::Vault::open(vault_path, password)
    })
}

/// Runs `attempt` without a password, then with each given password.
fn with_passwords<T>(
    vault_path: &Path,
    passwords: &[String],
    mut attempt: impl FnMut(Option<&str>) -> Result<T, core::StoreError>,
) -> Result<(T, Option<String>), String> {
    let name = vault_path.display();
    match attempt(None) {
        Ok(value) => return Ok((value, None)),
        Err(core::StoreError::MissingPassword) => {}
        Err(error) => return Err(format!("{name}: {error}")),
    }
    if passwords.is_empty() {
        return Err(format!(
            "{name} is password protected; pass --password to unlock it on this machine"
        ));
    }
    let mut last_error = None;
    for password in passwords {
        match attempt(Some(password)) {
            Ok(value) => return Ok((value, Some(password.clone()))),
            Err(error) => last_error = Some(error),
        }
    }
    Err(format!(
        "none of the given passwords unlocks {name} ({})",
        last_error
            .map(|error| error.to_string())
            .unwrap_or_default()
    ))
}

/// Upgrades a `.naivl` into the `.nvlhd` next to it (reusing one an earlier
/// run made) and returns that path.
fn upgrade_legacy(path: &Path, options: &args::Options) -> Result<PathBuf, String> {
    let target = core::vault::legacy::upgraded_path(path);
    if target.exists() {
        println!(
            "{} was upgraded before; serving {}",
            path.display(),
            target.display()
        );
        return Ok(target);
    }
    if !options.upgrade {
        return Err(format!(
            "{} is a legacy .naivl vault; rerun with --upgrade to convert it to {} (the .naivl is kept)",
            path.display(),
            target.display()
        ));
    }
    println!("Upgrading {} to {} ...", path.display(), target.display());
    let (upgrader, _) = with_passwords(path, &options.passwords, |password| {
        core::vault::legacy::Upgrader::open(path, password, &target)
    })?;
    upgrader
        .run(256, |batch| {
            println!(
                "  {}: {} of {}",
                batch.phase.as_str(),
                batch.processed,
                batch.total
            );
        })
        .map_err(|error| format!("upgrading {}: {error}", path.display()))
}

fn expand_home(path: &str) -> PathBuf {
    if let Some(rest) = path.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    PathBuf::from(path)
}
