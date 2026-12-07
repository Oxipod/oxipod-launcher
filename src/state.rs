use crate::error::Result;
use oxipod_core::SocketKind;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

/// Top-level navigation tabs for the SteamOS-inspired unified launcher UI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LauncherTab {
    #[default]
    Home,
    Library,
    Collections,
    Settings,
}

impl LauncherTab {
    pub const ALL: [LauncherTab; 4] = [
        LauncherTab::Home,
        LauncherTab::Library,
        LauncherTab::Collections,
        LauncherTab::Settings,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Home => "Home",
            Self::Library => "Library",
            Self::Collections => "Collections",
            Self::Settings => "Settings",
        }
    }
}

/// Lightweight UI navigation state persisted before cold-hibernation.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct LauncherUiState {
    pub active_tab: LauncherTab,
    pub selected_index: usize,
    pub selected_collection: Option<String>,
    pub favorites_only: bool,
    pub search_query: String,
}

impl LauncherUiState {
    /// Returns the default state file path inside the Oxipod runtime/state directory.
    pub fn default_path() -> PathBuf {
        SocketKind::runtime_dir().join("launcher_state.toml")
    }

    /// Loads persisted state, returning defaults if the file does not exist yet.
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

    /// Atomically saves state to disk prior to exiting for cold-hibernation.
    pub fn save_atomic(&self, path: &Path) -> Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let encoded = toml::to_string_pretty(self)?;
        let tmp = path.with_extension("toml.tmp");
        fs::write(&tmp, encoded)?;
        fs::rename(&tmp, path)?;
        Ok(())
    }
}
