use oxipod_core::{
    EmulatorProfile, IpcClient, IpcServer, LauncherRequest, LauncherResponse, ProviderKind,
};
use oxipod_launcher::{
    EmulatorProvider, EpicProvider, GameProvider, LauncherTab, LauncherUiState, LibraryMetadata,
    LocalProvider, SessionSupervisor, SteamProvider, scan_unified_library,
};
use std::fs;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

fn unique_temp_dir(label: &str) -> PathBuf {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .expect("system time before unix epoch")
        .as_nanos();
    let dir = std::env::temp_dir().join(format!(
        "oxipod-launcher-test-{label}-{}-{nanos}",
        std::process::id()
    ));
    fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn unified_library_scans_emulators_steam_epic_and_local_providers() {
    let root = unique_temp_dir("providers");

    // 1. Emulator ROMs
    let snes_dir = root.join("roms/snes");
    fs::create_dir_all(&snes_dir).unwrap();
    fs::write(snes_dir.join("Chrono Trigger (USA).sfc"), b"rom").unwrap();
    let emu_provider = EmulatorProvider::new(vec![EmulatorProfile {
        id: "snes".to_string(),
        name: "Super Nintendo".to_string(),
        executable: PathBuf::from("retroarch"),
        args: vec!["-L".into(), "snes9x_libretro.so".into(), "{rom}".into()],
        rom_dirs: vec![snes_dir],
        extensions: vec!["sfc".into()],
    }]);

    // 2. Steam VDF + ACF (plus runtime tool that should be filtered out)
    let steam_root = root.join("steam");
    let steamapps = steam_root.join("steamapps");
    fs::create_dir_all(&steamapps).unwrap();
    fs::write(
        steamapps.join("libraryfolders.vdf"),
        format!(
            "\"libraryfolders\"\n{{\n  \"0\"\n  {{\n    \"path\" \"{}\"\n  }}\n}}\n",
            steam_root.display()
        ),
    )
    .unwrap();
    fs::write(
        steamapps.join("appmanifest_400.acf"),
        "\"AppState\"\n{\n  \"appid\" \"400\"\n  \"name\" \"Portal\"\n}\n",
    )
    .unwrap();
    fs::write(
        steamapps.join("appmanifest_1493710.acf"),
        "\"AppState\"\n{\n  \"appid\" \"1493710\"\n  \"name\" \"Proton Experimental\"\n}\n",
    )
    .unwrap();
    let steam_provider = SteamProvider::with_roots(vec![steam_root]);

    // 3. Epic Games via legendary installed.json
    let epic_json = root.join("legendary/installed.json");
    fs::create_dir_all(epic_json.parent().unwrap()).unwrap();
    fs::write(
        &epic_json,
        r#"{"Celeste":{"app_name":"Celeste","title":"Celeste","install_path":"/games/Celeste"}}"#,
    )
    .unwrap();
    let epic_provider = EpicProvider::with_path(&epic_json, "legendary");

    // 4. Local / GOG TOML
    let local_dir = root.join("games");
    fs::create_dir_all(&local_dir).unwrap();
    fs::write(
        local_dir.join("hollow.toml"),
        r#"
id = "hollow-knight"
title = "Hollow Knight"
provider = "gog"
executable = "/games/HollowKnight/start.sh"
collections = ["Metroidvania"]
favorite = true
"#,
    )
    .unwrap();
    let local_provider = LocalProvider::with_dirs(vec![local_dir]);

    let providers: Vec<Box<dyn GameProvider>> = vec![
        Box::new(emu_provider),
        Box::new(steam_provider),
        Box::new(epic_provider),
        Box::new(local_provider),
    ];

    let games = scan_unified_library(&providers, &LibraryMetadata::default()).unwrap();
    assert_eq!(games.len(), 4);
    assert!(
        games
            .iter()
            .any(|g| g.provider == ProviderKind::Emulator && g.title == "Chrono Trigger")
    );
    assert!(
        games
            .iter()
            .any(|g| g.provider == ProviderKind::Steam && g.title == "Portal")
    );
    assert!(
        games
            .iter()
            .any(|g| g.provider == ProviderKind::Epic && g.title == "Celeste")
    );
    assert!(
        games
            .iter()
            .any(|g| g.provider == ProviderKind::Gog && g.title == "Hollow Knight" && g.favorite)
    );

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn ui_state_persists_and_restores_for_cold_hibernation() {
    let root = unique_temp_dir("state");
    let state_path = root.join("launcher_state.toml");

    let saved = LauncherUiState {
        active_tab: LauncherTab::Collections,
        selected_index: 3,
        selected_collection: Some("Super Nintendo".to_string()),
        favorites_only: true,
        search_query: "chrono".to_string(),
    };
    saved.save_atomic(&state_path).unwrap();

    let restored = LauncherUiState::load(&state_path).unwrap();
    assert_eq!(restored, saved);

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn session_supervisor_launches_stops_and_triggers_respawn_over_launcher_sock() {
    let root = unique_temp_dir("session");
    let games_dir = root.join("games");
    fs::create_dir_all(&games_dir).unwrap();
    fs::write(
        games_dir.join("sleeper.toml"),
        r#"
id = "sleeper"
title = "Test Sleeper"
executable = "/bin/sleep"
args = ["30"]
"#,
    )
    .unwrap();

    let respawned = Arc::new(AtomicBool::new(false));
    let respawn_flag = Arc::clone(&respawned);
    let callback = Arc::new(move || {
        respawn_flag.store(true, Ordering::SeqCst);
    });

    let mut supervisor = SessionSupervisor::with_providers(
        vec![Box::new(LocalProvider::with_dirs(vec![games_dir]))],
        root.join("library_meta.toml"),
        Some(callback),
    )
    .unwrap()
    .with_stop_grace(Duration::from_millis(200));

    let sock_path = root.join("launcher.sock");
    let server = IpcServer::bind_path(&sock_path).unwrap();
    let handle = thread::spawn(move || {
        for _ in 0..4 {
            server
                .handle_next(|req| supervisor.handle_request(req))
                .expect("handle launcher request");
        }
    });

    let mut c1 = IpcClient::connect_path(&sock_path).unwrap();
    let LauncherResponse::Games(games) = c1
        .request::<_, LauncherResponse>(&LauncherRequest::ListGames)
        .unwrap()
    else {
        panic!("expected Games response");
    };
    assert_eq!(games.len(), 1);
    assert_eq!(games[0].id, "local:sleeper");

    let mut c2 = IpcClient::connect_path(&sock_path).unwrap();
    let LauncherResponse::ActiveGame(Some(active)) = c2
        .request::<_, LauncherResponse>(&LauncherRequest::LaunchGame {
            game_id: "local:sleeper".to_string(),
        })
        .unwrap()
    else {
        panic!("expected ActiveGame after launch");
    };
    assert_eq!(active.title, "Test Sleeper");

    let mut c3 = IpcClient::connect_path(&sock_path).unwrap();
    assert!(matches!(
        c3.request::<_, LauncherResponse>(&LauncherRequest::GetActiveGame)
            .unwrap(),
        LauncherResponse::ActiveGame(Some(_))
    ));

    let t0 = Instant::now();
    let mut c4 = IpcClient::connect_path(&sock_path).unwrap();
    assert_eq!(
        c4.request::<_, LauncherResponse>(&LauncherRequest::StopActiveGame)
            .unwrap(),
        LauncherResponse::Ok
    );
    let stop_elapsed = t0.elapsed();
    assert!(respawned.load(Ordering::SeqCst));
    assert!(stop_elapsed < Duration::from_secs(2));

    handle.join().unwrap();
    let _ = fs::remove_dir_all(&root);
}
