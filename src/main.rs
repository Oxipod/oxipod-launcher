use oxipod_core::{
    IpcClient, LauncherRequest, LauncherResponse, OxipodConfig, SocketKind, init_logging,
};
use oxipod_launcher::{
    EmulatorProvider, EpicProvider, GameProvider, LauncherUiState, LibraryMetadata, LocalProvider,
    SteamProvider, run_launcher_ui, scan_unified_library,
};
use std::process::ExitCode;

fn main() -> ExitCode {
    init_logging("oxipod_launcher=info");

    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("ui");

    match cmd {
        "ui" => {
            run_launcher_ui();
            ExitCode::SUCCESS
        }
        "scan" | "list" => run_scan(),
        "launch" => run_launch(&args[1..]),
        "stop" => run_stop(),
        "--help" | "-h" | "help" => {
            println!(
                "oxipod-launcher — Unified controller-first launcher\n\n\
                 USAGE:\n  \
                   oxipod-launcher [ui]\n  \
                   oxipod-launcher list\n  \
                   oxipod-launcher launch <game_id>\n  \
                   oxipod-launcher stop"
            );
            ExitCode::SUCCESS
        }
        other => {
            eprintln!("unknown subcommand: {other}");
            ExitCode::FAILURE
        }
    }
}

fn run_scan() -> ExitCode {
    let config = match OxipodConfig::load_default() {
        Ok(cfg) => cfg,
        Err(err) => {
            eprintln!("config error: {err}");
            return ExitCode::FAILURE;
        }
    };
    let providers: Vec<Box<dyn GameProvider>> = vec![
        Box::new(EmulatorProvider::new(config.emulators)),
        Box::new(SteamProvider::default()),
        Box::new(EpicProvider::default()),
        Box::new(LocalProvider::default()),
    ];
    let meta_path = SocketKind::runtime_dir().join("library_meta.toml");
    let meta = LibraryMetadata::load(&meta_path).unwrap_or_default();
    match scan_unified_library(&providers, &meta) {
        Ok(games) => {
            for g in games {
                println!(
                    "{}\t{}\t{}\t{}",
                    g.id,
                    g.provider,
                    g.platform.as_deref().unwrap_or("-"),
                    g.title
                );
            }
            ExitCode::SUCCESS
        }
        Err(err) => {
            eprintln!("scan error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_launch(args: &[String]) -> ExitCode {
    let Some(game_id) = args.first() else {
        eprintln!("usage: oxipod-launcher launch <game_id>");
        return ExitCode::FAILURE;
    };

    let state = LauncherUiState::default();
    let _ = state.save_atomic(&LauncherUiState::default_path());

    let Ok(mut client) = IpcClient::connect(SocketKind::Launcher) else {
        eprintln!("oxipod-session is not running");
        return ExitCode::FAILURE;
    };
    match client.request::<_, LauncherResponse>(&LauncherRequest::LaunchGame {
        game_id: game_id.clone(),
    }) {
        Ok(LauncherResponse::ActiveGame(Some(active))) => {
            println!("launched {} (pid {})", active.title, active.pid);
            ExitCode::SUCCESS
        }
        Ok(LauncherResponse::Error(msg)) => {
            eprintln!("launch failed: {msg}");
            ExitCode::FAILURE
        }
        Ok(other) => {
            eprintln!("unexpected response: {other:?}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("IPC error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run_stop() -> ExitCode {
    let Ok(mut client) = IpcClient::connect(SocketKind::Launcher) else {
        eprintln!("oxipod-session is not running");
        return ExitCode::FAILURE;
    };
    match client.request::<_, LauncherResponse>(&LauncherRequest::StopActiveGame) {
        Ok(LauncherResponse::Ok) => {
            println!("stopped active game");
            ExitCode::SUCCESS
        }
        Ok(LauncherResponse::Error(msg)) => {
            eprintln!("stop failed: {msg}");
            ExitCode::FAILURE
        }
        Ok(other) => {
            eprintln!("unexpected response: {other:?}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("IPC error: {err}");
            ExitCode::FAILURE
        }
    }
}
