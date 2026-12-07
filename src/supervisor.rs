use crate::error::{LauncherError, Result};
use crate::providers::{
    EmulatorProvider, EpicProvider, GameProvider, LibraryMetadata, LocalProvider, SteamProvider,
    scan_unified_library,
};
use oxipod_core::{
    ActiveGame, GameEntry, IpcClient, LauncherRequest, LauncherResponse, OxipodConfig, SocketKind,
    WmRequest, WmResponse,
};
use oxipod_sys::{HardwareProbe, SysfsHardwareProbe};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tracing::{info, warn};

struct RunningProcess {
    active: ActiveGame,
    child: Child,
    pgid: libc::pid_t,
    started_at: Instant,
}

/// Callback invoked whenever a supervised game exits (used to respawn `oxipod-launcher`).
pub type RespawnCallback = Arc<dyn Fn() + Send + Sync>;

/// Lightweight session supervisor owning `launcher.sock` and game process lifecycles.
///
/// While a game runs, `oxipod-launcher` is cold-hibernated (`0` MB RAM/VRAM) and this supervisor
/// monitors the game's isolated process group, respawning the launcher immediately upon exit.
pub struct SessionSupervisor {
    providers: Vec<Box<dyn GameProvider>>,
    meta_path: PathBuf,
    metadata: LibraryMetadata,
    games: Vec<GameEntry>,
    running: Arc<Mutex<Option<RunningProcess>>>,
    stop_grace: Duration,
    on_game_exit: Option<RespawnCallback>,
    use_lavapipe_fallback: bool,
}

impl SessionSupervisor {
    /// Builds a supervisor configured from [`OxipodConfig`] and default providers.
    pub fn from_config(
        config: &OxipodConfig,
        meta_path: PathBuf,
        on_game_exit: Option<RespawnCallback>,
    ) -> Result<Self> {
        let providers: Vec<Box<dyn GameProvider>> = vec![
            Box::new(EmulatorProvider::new(config.emulators.clone())),
            Box::new(SteamProvider::default()),
            Box::new(EpicProvider::default()),
            Box::new(LocalProvider::default()),
        ];
        Self::with_providers(providers, meta_path, on_game_exit)
    }

    /// Builds a supervisor with explicit injected providers (ideal for testing).
    pub fn with_providers(
        providers: Vec<Box<dyn GameProvider>>,
        meta_path: PathBuf,
        on_game_exit: Option<RespawnCallback>,
    ) -> Result<Self> {
        let metadata = LibraryMetadata::load(&meta_path)?;
        let games = scan_unified_library(&providers, &metadata)?;

        let use_lavapipe_fallback = SysfsHardwareProbe::default()
            .hardware_info()
            .map(|info| !info.gpus.is_empty() && info.gpus.iter().all(|g| !g.vulkan_supported))
            .unwrap_or(false);

        Ok(Self {
            providers,
            meta_path,
            metadata,
            games,
            running: Arc::new(Mutex::new(None)),
            stop_grace: Duration::from_secs(3),
            on_game_exit,
            use_lavapipe_fallback,
        })
    }

    /// Configures the `SIGTERM` -> `SIGKILL` grace period used when stopping a game.
    pub fn with_stop_grace(mut self, grace: Duration) -> Self {
        self.stop_grace = grace;
        self
    }

    /// Returns the currently discovered unified game library.
    pub fn games(&self) -> &[GameEntry] {
        &self.games
    }

    /// Re-scans all providers and reloads metadata.
    pub fn refresh_library(&mut self) -> Result<()> {
        self.metadata = LibraryMetadata::load(&self.meta_path)?;
        self.games = scan_unified_library(&self.providers, &self.metadata)?;
        Ok(())
    }

    /// Returns the currently running game, reaping any finished child first.
    pub fn active_game(&self) -> Option<ActiveGame> {
        self.reap_if_finished();
        self.running
            .lock()
            .expect("lock running process")
            .as_ref()
            .map(|r| r.active.clone())
    }

    /// Launches `game_id` inside an isolated POSIX process group and monitors it for exit.
    pub fn launch_game(&mut self, game_id: &str) -> Result<ActiveGame> {
        self.reap_if_finished();
        {
            let guard = self.running.lock().expect("lock running process");
            if let Some(existing) = guard.as_ref() {
                return Err(LauncherError::AlreadyRunning(existing.active.title.clone()));
            }
        }

        let game = self
            .games
            .iter()
            .find(|g| g.id == game_id)
            .cloned()
            .ok_or_else(|| LauncherError::GameNotFound(game_id.to_string()))?;

        let mut cmd = Command::new(&game.executable);
        cmd.args(&game.args);
        if let Some(dir) = &game.working_dir {
            cmd.current_dir(dir);
        }
        cmd.envs(&game.env);
        if self.use_lavapipe_fallback && !game.env.contains_key("VK_DRIVER_FILES") {
            let icd = Path::new("/usr/share/vulkan/icd.d/lvp_icd.x86_64.json");
            if icd.is_file() {
                cmd.env("VK_DRIVER_FILES", icd);
            }
        }
        // Put the game in its own process group (`pgid == pid`) so Exit Game kills sub-children cleanly.
        cmd.process_group(0);

        let child = cmd.spawn()?;
        let pid = child.id();
        let active = ActiveGame {
            game_id: game.id.clone(),
            title: game.title.clone(),
            provider: game.provider,
            pid,
            started_at_unix: unix_now(),
        };

        *self.running.lock().expect("lock running process") = Some(RunningProcess {
            active: active.clone(),
            child,
            pgid: pid as libc::pid_t,
            started_at: Instant::now(),
        });

        info!(
            "launched '{}' (id={}, pid={})",
            active.title, active.game_id, pid
        );

        let running_arc = Arc::clone(&self.running);
        let on_exit = self.on_game_exit.clone();
        let meta_path = self.meta_path.clone();
        let launched_id = active.game_id.clone();

        thread::spawn(move || {
            loop {
                thread::sleep(Duration::from_millis(100));
                let finished_elapsed = {
                    let mut guard = running_arc.lock().expect("lock running process");
                    match guard.as_mut() {
                        Some(proc) if proc.active.game_id == launched_id => {
                            match proc.child.try_wait() {
                                Ok(Some(_)) | Err(_) => {
                                    let elapsed = proc.started_at.elapsed().as_secs();
                                    *guard = None;
                                    Some(elapsed)
                                }
                                Ok(None) => None,
                            }
                        }
                        _ => break,
                    }
                };

                if let Some(elapsed) = finished_elapsed {
                    record_playtime(&meta_path, &launched_id, elapsed);
                    if let Ok(mut client) = IpcClient::connect(SocketKind::Wm) {
                        let _ = client.set_timeout(Some(Duration::from_millis(300)));
                        let _ = client.request::<_, WmResponse>(&WmRequest::FocusLauncher);
                    }
                    if let Some(cb) = on_exit {
                        cb();
                    }
                    break;
                }
            }
        });

        Ok(active)
    }

    /// Terminates the active game's process group (`SIGTERM` -> `SIGKILL` fallback).
    pub fn stop_active_game(&mut self) -> Result<()> {
        let mut proc = {
            let mut guard = self.running.lock().expect("lock running process");
            guard.take()
        };

        let Some(ref mut running) = proc else {
            return Ok(());
        };

        let pgid = running.pgid;
        // SAFETY: `pgid` is a dedicated process group created via `process_group(0)` for this child.
        unsafe {
            libc::kill(-pgid, libc::SIGTERM);
        }

        let deadline = Instant::now() + self.stop_grace;
        let mut exited = false;
        while Instant::now() < deadline {
            if running.child.try_wait()?.is_some() {
                exited = true;
                break;
            }
            thread::sleep(Duration::from_millis(25));
        }

        if !exited {
            warn!("game pgid={pgid} did not exit on SIGTERM; sending SIGKILL");
            // SAFETY: Escalating to `SIGKILL` for the same isolated process group.
            unsafe {
                libc::kill(-pgid, libc::SIGKILL);
            }
            let _ = running.child.wait();
        }

        let elapsed = running.started_at.elapsed().as_secs();
        record_playtime(&self.meta_path, &running.active.game_id, elapsed);

        if let Ok(mut client) = IpcClient::connect(SocketKind::Wm) {
            let _ = client.set_timeout(Some(Duration::from_millis(300)));
            let _ = client.request::<_, WmResponse>(&WmRequest::FocusLauncher);
        }
        if let Some(cb) = &self.on_game_exit {
            cb();
        }
        Ok(())
    }

    /// Handles a single [`LauncherRequest`] over `launcher.sock`.
    pub fn handle_request(&mut self, request: LauncherRequest) -> LauncherResponse {
        match request {
            LauncherRequest::ListGames => {
                let _ = self.refresh_library();
                LauncherResponse::Games(self.games.clone())
            }
            LauncherRequest::GetActiveGame => LauncherResponse::ActiveGame(self.active_game()),
            LauncherRequest::LaunchGame { game_id } => match self.launch_game(&game_id) {
                Ok(active) => LauncherResponse::ActiveGame(Some(active)),
                Err(err) => LauncherResponse::Error(err.to_string()),
            },
            LauncherRequest::StopActiveGame => match self.stop_active_game() {
                Ok(()) => LauncherResponse::Ok,
                Err(err) => LauncherResponse::Error(err.to_string()),
            },
            LauncherRequest::RefreshLibrary => match self.refresh_library() {
                Ok(()) => LauncherResponse::Games(self.games.clone()),
                Err(err) => LauncherResponse::Error(err.to_string()),
            },
        }
    }

    fn reap_if_finished(&self) {
        let mut guard = self.running.lock().expect("lock running process");
        if let Some(proc) = guard.as_mut()
            && matches!(proc.child.try_wait(), Ok(Some(_)) | Err(_))
        {
            let elapsed = proc.started_at.elapsed().as_secs();
            let id = proc.active.game_id.clone();
            *guard = None;
            record_playtime(&self.meta_path, &id, elapsed);
        }
    }
}

fn record_playtime(meta_path: &Path, game_id: &str, elapsed_secs: u64) {
    let mut meta = LibraryMetadata::load(meta_path).unwrap_or_default();
    let entry = meta.games.entry(game_id.to_string()).or_default();
    entry.play_time_secs = entry.play_time_secs.saturating_add(elapsed_secs);
    entry.last_played_unix = Some(unix_now());
    let _ = meta.save_atomic(meta_path);
}

fn unix_now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}
