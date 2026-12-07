use oxipod_core::{IpcServer, OxipodConfig, SocketKind, init_logging};
use oxipod_launcher::{RespawnCallback, SessionSupervisor};
use std::path::PathBuf;
use std::process::{Command, ExitCode};
use std::sync::Arc;
use tracing::{error, info, warn};

fn resolve_launcher_binary() -> PathBuf {
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        let sibling = dir.join("oxipod-launcher");
        if sibling.is_file() {
            return sibling;
        }
    }
    PathBuf::from("oxipod-launcher")
}

fn main() -> ExitCode {
    init_logging("oxipod_launcher=info,oxipod_session=info");

    let args: Vec<String> = std::env::args().skip(1).collect();
    let respawn_ui = !args.iter().any(|a| a == "--no-ui");

    let config = match OxipodConfig::load_default() {
        Ok(cfg) => cfg,
        Err(err) => {
            error!("failed to load oxipod configuration: {err}");
            return ExitCode::FAILURE;
        }
    };

    let meta_path = SocketKind::runtime_dir().join("library_meta.toml");
    let launcher_bin = resolve_launcher_binary();

    let on_exit: Option<RespawnCallback> = if respawn_ui {
        Some(Arc::new(move || {
            info!("respawning {} after game exit", launcher_bin.display());
            if let Err(err) = Command::new(&launcher_bin).arg("ui").spawn() {
                warn!("failed to respawn oxipod-launcher: {err}");
            }
        }))
    } else {
        None
    };

    let mut supervisor = match SessionSupervisor::from_config(&config, meta_path, on_exit) {
        Ok(sup) => sup,
        Err(err) => {
            error!("failed to initialize session supervisor: {err}");
            return ExitCode::FAILURE;
        }
    };

    let server = match IpcServer::bind(SocketKind::Launcher) {
        Ok(srv) => srv,
        Err(err) => {
            error!("failed to bind launcher.sock: {err}");
            return ExitCode::FAILURE;
        }
    };

    info!(
        "oxipod-session listening on {} ({} games discovered, respawn_ui={})",
        server.path().display(),
        supervisor.games().len(),
        respawn_ui
    );

    if respawn_ui && let Err(err) = Command::new(resolve_launcher_binary()).arg("ui").spawn() {
        warn!("failed to start initial oxipod-launcher UI: {err}");
    }

    loop {
        if let Err(err) = server.handle_next(|req| supervisor.handle_request(req)) {
            warn!("IPC error on launcher.sock: {err}");
        }
    }
}
