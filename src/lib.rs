//! Unified controller-first `gpui` launcher, modular game providers, and session supervisor.

pub mod error;
pub mod providers;
pub mod state;
pub mod supervisor;
pub mod ui;

pub use error::{LauncherError, Result};
pub use providers::{
    EmulatorProvider, EpicProvider, GameMeta, GameProvider, LibraryMetadata, LocalProvider,
    SteamProvider, scan_unified_library,
};
pub use state::{LauncherTab, LauncherUiState};
pub use supervisor::{RespawnCallback, SessionSupervisor};
pub use ui::{LauncherModel, run_launcher_ui};
