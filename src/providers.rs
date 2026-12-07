use crate::error::Result;
use oxipod_core::{EmulatorProfile, GameEntry, ProviderKind};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

/// Modular interface implemented by every Oxipod game source.
pub trait GameProvider: Send + Sync {
    fn kind(&self) -> ProviderKind;
    fn scan(&self) -> Result<Vec<GameEntry>>;
}

// ---------------------------------------------------------------------------
// 1. Emulator Provider (Declarative TOML profiles + fast ROM directory scan)
// ---------------------------------------------------------------------------

/// Scans ROM directories declared in [`EmulatorProfile`] definitions.
#[derive(Debug, Clone)]
pub struct EmulatorProvider {
    profiles: Vec<EmulatorProfile>,
}

impl EmulatorProvider {
    pub fn new(profiles: Vec<EmulatorProfile>) -> Self {
        Self { profiles }
    }
}

impl GameProvider for EmulatorProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Emulator
    }

    fn scan(&self) -> Result<Vec<GameEntry>> {
        let mut games = Vec::new();
        for profile in &self.profiles {
            let exts: Vec<String> = profile
                .extensions
                .iter()
                .map(|e| e.trim_start_matches('.').to_ascii_lowercase())
                .collect();

            for rom_dir in &profile.rom_dirs {
                if !rom_dir.is_dir() {
                    continue;
                }
                for entry in fs::read_dir(rom_dir)? {
                    let path = entry?.path();
                    if !path.is_file() {
                        continue;
                    }
                    let Some(ext) = path.extension().and_then(|s| s.to_str()) else {
                        continue;
                    };
                    if !exts.iter().any(|e| e == &ext.to_ascii_lowercase()) {
                        continue;
                    }

                    let stem = path
                        .file_stem()
                        .and_then(|s| s.to_str())
                        .unwrap_or("Unknown ROM");
                    let slug = slugify(stem);
                    let id = format!("emulator:{}:{slug}", profile.id);
                    let title = clean_rom_title(stem);

                    games.push(GameEntry {
                        id,
                        title,
                        provider: ProviderKind::Emulator,
                        platform: Some(profile.name.clone()),
                        executable: profile.executable.clone(),
                        args: profile.build_args(&path),
                        working_dir: rom_dir.clone().into(),
                        env: BTreeMap::new(),
                        cover_path: find_adjacent_cover(&path),
                        play_time_secs: 0,
                        last_played_unix: None,
                        collections: vec![profile.name.clone()],
                        favorite: false,
                    });
                }
            }
        }
        games.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(games)
    }
}

fn clean_rom_title(stem: &str) -> String {
    // Strip common trailing region tags like `(USA)` or `[!]` for cleaner 10-foot display.
    let mut out = stem.to_string();
    for delim in ['(', '['] {
        if let Some((head, _)) = out.split_once(delim) {
            let trimmed = head.trim();
            if !trimmed.is_empty() {
                out = trimmed.to_string();
            }
        }
    }
    out
}

fn find_adjacent_cover(rom_path: &Path) -> Option<PathBuf> {
    let parent = rom_path.parent()?;
    let stem = rom_path.file_stem()?.to_str()?;
    for ext in ["png", "jpg", "jpeg", "webp"] {
        let candidate = parent.join(format!("{stem}.{ext}"));
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// 2. Steam Provider (`libraryfolders.vdf` + `appmanifest_*.acf`)
// ---------------------------------------------------------------------------

/// Native parser for local Steam library folders and ACF app manifests.
#[derive(Debug, Clone)]
pub struct SteamProvider {
    steam_roots: Vec<PathBuf>,
}

impl Default for SteamProvider {
    fn default() -> Self {
        let mut roots = Vec::new();
        if let Ok(home) = std::env::var("HOME") {
            let home = PathBuf::from(home);
            roots.push(home.join(".local/share/Steam"));
            roots.push(home.join(".steam/steam"));
        }
        Self { steam_roots: roots }
    }
}

impl SteamProvider {
    pub fn with_roots(steam_roots: Vec<PathBuf>) -> Self {
        Self { steam_roots }
    }

    fn discover_library_folders(&self) -> Vec<PathBuf> {
        let mut folders = Vec::new();
        for root in &self.steam_roots {
            if !root.is_dir() {
                continue;
            }
            push_unique_dir(&mut folders, root.clone());
            let vdf = root.join("steamapps/libraryfolders.vdf");
            if let Ok(content) = fs::read_to_string(vdf) {
                for line in content.lines() {
                    if let Some((k, v)) = parse_vdf_kv(line)
                        && k == "path"
                    {
                        push_unique_dir(&mut folders, PathBuf::from(v));
                    }
                }
            }
        }
        folders
    }
}

impl GameProvider for SteamProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Steam
    }

    fn scan(&self) -> Result<Vec<GameEntry>> {
        let mut games = Vec::new();
        let mut seen_ids = std::collections::HashSet::new();

        for lib in self.discover_library_folders() {
            let steamapps = lib.join("steamapps");
            if !steamapps.is_dir() {
                continue;
            }
            for entry in fs::read_dir(&steamapps)? {
                let path = entry?.path();
                let Some(fname) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if !fname.starts_with("appmanifest_") || !fname.ends_with(".acf") {
                    continue;
                }
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                let Some((appid, name)) = parse_steam_manifest(&content) else {
                    continue;
                };
                if is_steam_runtime_or_tool(&name) || !seen_ids.insert(appid.clone()) {
                    continue;
                }

                let cover = self.steam_roots.iter().find_map(|root| {
                    let p = root.join(format!("appcache/librarycache/{appid}_library_600x900.jpg"));
                    p.is_file().then_some(p)
                });

                games.push(GameEntry {
                    id: format!("steam:{appid}"),
                    title: name,
                    provider: ProviderKind::Steam,
                    platform: Some("PC / Steam".to_string()),
                    executable: PathBuf::from("steam"),
                    args: vec!["-applaunch".to_string(), appid],
                    working_dir: None,
                    env: BTreeMap::new(),
                    cover_path: cover,
                    play_time_secs: 0,
                    last_played_unix: None,
                    collections: Vec::new(),
                    favorite: false,
                });
            }
        }
        games.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(games)
    }
}

fn parse_steam_manifest(content: &str) -> Option<(String, String)> {
    let mut appid = None;
    let mut name = None;
    for line in content.lines() {
        if let Some((k, v)) = parse_vdf_kv(line) {
            if k == "appid" {
                appid = Some(v);
            } else if k == "name" {
                name = Some(v);
            }
        }
    }
    Some((appid?, name?))
}

fn parse_vdf_kv(line: &str) -> Option<(String, String)> {
    let mut parts = Vec::new();
    let mut in_quotes = false;
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && in_quotes {
            if let Some(next) = chars.next() {
                current.push(next);
            }
            continue;
        }
        if ch == '"' {
            if in_quotes {
                parts.push(std::mem::take(&mut current));
                in_quotes = false;
            } else {
                in_quotes = true;
            }
        } else if in_quotes {
            current.push(ch);
        }
    }
    if parts.len() >= 2 {
        Some((parts[0].clone(), parts[1].clone()))
    } else {
        None
    }
}

fn is_steam_runtime_or_tool(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.starts_with("proton ")
        || lower.contains("steam linux runtime")
        || lower.contains("steamworks common redistributables")
}

// ---------------------------------------------------------------------------
// 3. Epic Games Provider (`legendary` installed.json)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LegendaryInstalledEntry {
    app_name: String,
    title: String,
    #[serde(default)]
    install_path: Option<PathBuf>,
}

/// Discovers installed Epic Games titles managed by `legendary`.
#[derive(Debug, Clone)]
pub struct EpicProvider {
    installed_json: PathBuf,
    legendary_bin: PathBuf,
}

impl Default for EpicProvider {
    fn default() -> Self {
        let base = std::env::var("XDG_CONFIG_HOME")
            .ok()
            .filter(|s| !s.is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                std::env::var("HOME")
                    .ok()
                    .map(|h| PathBuf::from(h).join(".config"))
            })
            .unwrap_or_else(|| PathBuf::from("/tmp"));
        Self {
            installed_json: base.join("legendary/installed.json"),
            legendary_bin: PathBuf::from("legendary"),
        }
    }
}

impl EpicProvider {
    pub fn with_path(
        installed_json: impl Into<PathBuf>,
        legendary_bin: impl Into<PathBuf>,
    ) -> Self {
        Self {
            installed_json: installed_json.into(),
            legendary_bin: legendary_bin.into(),
        }
    }
}

impl GameProvider for EpicProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Epic
    }

    fn scan(&self) -> Result<Vec<GameEntry>> {
        if !self.installed_json.is_file() {
            return Ok(Vec::new());
        }
        let raw = fs::read_to_string(&self.installed_json)?;
        let map: BTreeMap<String, LegendaryInstalledEntry> = serde_json::from_str(&raw)?;
        let mut games: Vec<GameEntry> = map
            .into_values()
            .map(|entry| GameEntry {
                id: format!("epic:{}", entry.app_name),
                title: entry.title,
                provider: ProviderKind::Epic,
                platform: Some("PC / Epic".to_string()),
                executable: self.legendary_bin.clone(),
                args: vec!["launch".to_string(), entry.app_name],
                working_dir: entry.install_path,
                env: BTreeMap::new(),
                cover_path: None,
                play_time_secs: 0,
                last_played_unix: None,
                collections: Vec::new(),
                favorite: false,
            })
            .collect();
        games.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(games)
    }
}

// ---------------------------------------------------------------------------
// 4. Local / GOG Provider (`games/*.toml`)
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
struct LocalGameManifest {
    id: String,
    title: String,
    #[serde(default = "default_local_provider")]
    provider: ProviderKind,
    #[serde(default)]
    platform: Option<String>,
    executable: PathBuf,
    #[serde(default)]
    args: Vec<String>,
    #[serde(default)]
    working_dir: Option<PathBuf>,
    #[serde(default)]
    env: BTreeMap<String, String>,
    #[serde(default)]
    cover_path: Option<PathBuf>,
    #[serde(default)]
    collections: Vec<String>,
    #[serde(default)]
    favorite: bool,
}

fn default_local_provider() -> ProviderKind {
    ProviderKind::Local
}

/// Discovers native Linux games, AppImages, scripts, and GOG entries from TOML manifests.
#[derive(Debug, Clone)]
pub struct LocalProvider {
    dirs: Vec<PathBuf>,
}

impl Default for LocalProvider {
    fn default() -> Self {
        let mut dirs = vec![PathBuf::from("/etc/oxipod/games")];
        if let Some(user_dir) = oxipod_core::config::user_config_dir() {
            dirs.push(user_dir.join("games"));
        }
        Self { dirs }
    }
}

impl LocalProvider {
    pub fn with_dirs(dirs: Vec<PathBuf>) -> Self {
        Self { dirs }
    }
}

impl GameProvider for LocalProvider {
    fn kind(&self) -> ProviderKind {
        ProviderKind::Local
    }

    fn scan(&self) -> Result<Vec<GameEntry>> {
        let mut by_id = BTreeMap::new();
        for dir in &self.dirs {
            if !dir.is_dir() {
                continue;
            }
            for entry in fs::read_dir(dir)? {
                let path = entry?.path();
                if path.extension().and_then(|s| s.to_str()) != Some("toml") {
                    continue;
                }
                let content = fs::read_to_string(&path)?;
                let manifest: LocalGameManifest = toml::from_str(&content)?;
                let prefix = match manifest.provider {
                    ProviderKind::Gog => "gog",
                    _ => "local",
                };
                let full_id = if manifest.id.contains(':') {
                    manifest.id
                } else {
                    format!("{prefix}:{}", manifest.id)
                };
                by_id.insert(
                    full_id.clone(),
                    GameEntry {
                        id: full_id,
                        title: manifest.title,
                        provider: manifest.provider,
                        platform: manifest.platform.or_else(|| Some("Linux".to_string())),
                        executable: manifest.executable,
                        args: manifest.args,
                        working_dir: manifest.working_dir,
                        env: manifest.env,
                        cover_path: manifest.cover_path,
                        play_time_secs: 0,
                        last_played_unix: None,
                        collections: manifest.collections,
                        favorite: manifest.favorite,
                    },
                );
            }
        }
        let mut games: Vec<GameEntry> = by_id.into_values().collect();
        games.sort_by(|a, b| a.title.cmp(&b.title));
        Ok(games)
    }
}

// ---------------------------------------------------------------------------
// Unified Library Aggregation & Metadata Persistence
// ---------------------------------------------------------------------------

/// Persisted play time, last played timestamp, favorites, and user collections per game ID.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct GameMeta {
    #[serde(default)]
    pub play_time_secs: u64,
    #[serde(default)]
    pub last_played_unix: Option<u64>,
    #[serde(default)]
    pub favorite: bool,
    #[serde(default)]
    pub collections: Vec<String>,
}

/// Persistent user metadata map (`library_meta.toml`).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct LibraryMetadata {
    #[serde(default)]
    pub games: BTreeMap<String, GameMeta>,
}

impl LibraryMetadata {
    pub fn load(path: &Path) -> Result<Self> {
        if !path.is_file() {
            return Ok(Self::default());
        }
        let raw = fs::read_to_string(path)?;
        Ok(toml::from_str(&raw)?)
    }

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

/// Scans all registered providers into one unified library (never separated into storefront tabs).
pub fn scan_unified_library(
    providers: &[Box<dyn GameProvider>],
    meta: &LibraryMetadata,
) -> Result<Vec<GameEntry>> {
    let mut merged = Vec::new();
    for provider in providers {
        let mut entries = provider.scan()?;
        for entry in &mut entries {
            if let Some(m) = meta.games.get(&entry.id) {
                entry.play_time_secs = m.play_time_secs;
                entry.last_played_unix = m.last_played_unix;
                entry.favorite = entry.favorite || m.favorite;
                for col in &m.collections {
                    if !entry.collections.contains(col) {
                        entry.collections.push(col.clone());
                    }
                }
            }
        }
        merged.extend(entries);
    }
    merged.sort_by(|a, b| a.title.cmp(&b.title));
    Ok(merged)
}

fn push_unique_dir(list: &mut Vec<PathBuf>, dir: PathBuf) {
    if dir.is_dir() && !list.contains(&dir) {
        list.push(dir);
    }
}

fn slugify(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    out.trim_matches('-').to_string()
}
