use crate::providers::{
    EmulatorProvider, EpicProvider, GameProvider, LibraryMetadata, LocalProvider, SteamProvider,
    scan_unified_library,
};
use crate::state::{LauncherTab, LauncherUiState};
use gpui::{
    App, Application, Bounds, Context, FocusHandle, Focusable, KeyDownEvent, TitlebarOptions,
    Window, WindowBounds, WindowOptions, div, point, prelude::*, px, rgb, size,
};
use oxipod_core::theme::{metrics, palette};
use oxipod_core::{
    AudioState, BootRequest, BootResponse, GameEntry, IpcClient, LauncherRequest, LauncherResponse,
    OxipodConfig, PowerProfile, SocketKind, SysRequest, SysResponse, SystemMode,
};
use std::time::Duration;

/// Pure UI model driving the controller-first `gpui` launcher and cold-hibernation persistence.
pub struct LauncherModel {
    pub ui_state: LauncherUiState,
    pub games: Vec<GameEntry>,
    pub audio: AudioState,
    pub brightness: Option<u8>,
    pub power_profile: PowerProfile,
    pub status_message: Option<String>,
}

impl LauncherModel {
    /// Loads configuration, restores [`LauncherUiState`], and scans all providers into one unified library.
    pub fn load_default() -> Self {
        let ui_state = LauncherUiState::load(&LauncherUiState::default_path()).unwrap_or_default();
        let config = OxipodConfig::load_default().unwrap_or_default();
        let providers: Vec<Box<dyn GameProvider>> = vec![
            Box::new(EmulatorProvider::new(config.emulators)),
            Box::new(SteamProvider::default()),
            Box::new(EpicProvider::default()),
            Box::new(LocalProvider::default()),
        ];
        let meta_path = SocketKind::runtime_dir().join("library_meta.toml");
        let meta = LibraryMetadata::load(&meta_path).unwrap_or_default();
        let games = scan_unified_library(&providers, &meta).unwrap_or_default();

        let mut model = Self {
            ui_state,
            games,
            audio: AudioState {
                volume_percent: 50,
                muted: false,
                active_sink: None,
            },
            brightness: None,
            power_profile: PowerProfile::Balanced,
            status_message: None,
        };
        model.refresh_system_status();
        model
    }

    pub fn refresh_system_status(&mut self) {
        if let Ok(mut client) = IpcClient::connect(SocketKind::Sys) {
            let _ = client.set_timeout(Some(Duration::from_millis(300)));
            if let Ok(SysResponse::Audio(audio)) = client.request(&SysRequest::GetAudio) {
                self.audio = audio;
            }
        }
        if let Ok(mut client) = IpcClient::connect(SocketKind::Sys) {
            let _ = client.set_timeout(Some(Duration::from_millis(300)));
            if let Ok(SysResponse::Brightness(b)) = client.request(&SysRequest::GetBrightness) {
                self.brightness = b;
            }
        }
        if let Ok(mut client) = IpcClient::connect(SocketKind::Sys) {
            let _ = client.set_timeout(Some(Duration::from_millis(300)));
            if let Ok(SysResponse::PowerProfile(p)) = client.request(&SysRequest::GetPowerProfile) {
                self.power_profile = p;
            }
        }
    }

    /// Returns games filtered for the active tab (`Home`, `Library`, or `Collections`).
    pub fn visible_games(&self) -> Vec<&GameEntry> {
        let query = self.ui_state.search_query.to_ascii_lowercase();
        let mut list: Vec<&GameEntry> = self
            .games
            .iter()
            .filter(|g| {
                if self.ui_state.favorites_only && !g.favorite {
                    return false;
                }
                if self.ui_state.active_tab == LauncherTab::Collections
                    && let Some(col) = &self.ui_state.selected_collection
                    && !g.collections.contains(col)
                {
                    return false;
                }
                if !query.is_empty() && !g.title.to_ascii_lowercase().contains(&query) {
                    return false;
                }
                true
            })
            .collect();

        if self.ui_state.active_tab == LauncherTab::Home {
            list.sort_by(|a, b| {
                b.last_played_unix
                    .unwrap_or(0)
                    .cmp(&a.last_played_unix.unwrap_or(0))
                    .then_with(|| a.title.cmp(&b.title))
            });
        }
        list
    }

    pub fn distinct_collections(&self) -> Vec<String> {
        let mut set = std::collections::BTreeSet::new();
        for g in &self.games {
            for col in &g.collections {
                set.insert(col.clone());
            }
        }
        set.into_iter().collect()
    }

    pub fn next_tab(&mut self) {
        let tabs = LauncherTab::ALL;
        let idx = tabs
            .iter()
            .position(|&t| t == self.ui_state.active_tab)
            .unwrap_or(0);
        self.ui_state.active_tab = tabs[(idx + 1) % tabs.len()];
        self.ui_state.selected_index = 0;
    }

    pub fn prev_tab(&mut self) {
        let tabs = LauncherTab::ALL;
        let idx = tabs
            .iter()
            .position(|&t| t == self.ui_state.active_tab)
            .unwrap_or(0);
        self.ui_state.active_tab = tabs[(idx + tabs.len() - 1) % tabs.len()];
        self.ui_state.selected_index = 0;
    }

    pub fn move_selection(&mut self, delta: isize) {
        let count = match self.ui_state.active_tab {
            LauncherTab::Settings => 4,
            _ => self.visible_games().len(),
        };
        if count == 0 {
            self.ui_state.selected_index = 0;
            return;
        }
        let len = count as isize;
        let cur = (self.ui_state.selected_index as isize).clamp(0, len - 1);
        self.ui_state.selected_index = ((cur + delta).rem_euclid(len)) as usize;
    }

    /// Launches the currently selected game and enters cold-hibernation (`process::exit(0)`).
    pub fn activate_selected(&mut self) -> bool {
        if self.ui_state.active_tab == LauncherTab::Settings {
            return self.activate_setting();
        }

        let Some(game) = self
            .visible_games()
            .get(self.ui_state.selected_index)
            .copied()
            .cloned()
        else {
            return false;
        };

        let _ = self.ui_state.save_atomic(&LauncherUiState::default_path());

        match IpcClient::connect(SocketKind::Launcher) {
            Ok(mut client) => {
                let _ = client.set_timeout(Some(Duration::from_secs(3)));
                match client.request::<_, LauncherResponse>(&LauncherRequest::LaunchGame {
                    game_id: game.id,
                }) {
                    Ok(LauncherResponse::ActiveGame(_)) | Ok(LauncherResponse::Ok) => {
                        // Cold-hibernation: exit UI completely while the game runs (0 MB RAM/VRAM).
                        std::process::exit(0);
                    }
                    Ok(LauncherResponse::Error(err)) => {
                        self.status_message = Some(err);
                    }
                    Ok(other) => {
                        self.status_message = Some(format!("unexpected reply: {other:?}"));
                    }
                    Err(err) => {
                        self.status_message = Some(err.to_string());
                    }
                }
            }
            Err(err) => {
                self.status_message = Some(format!("oxipod-session unavailable: {err}"));
            }
        }
        false
    }

    fn activate_setting(&mut self) -> bool {
        match self.ui_state.selected_index {
            0 => {
                let next = (self.audio.volume_percent + 10) % 110;
                if let Ok(mut client) = IpcClient::connect(SocketKind::Sys)
                    && let Ok(SysResponse::Audio(a)) = client.request(&SysRequest::SetVolume {
                        volume_percent: next,
                    })
                {
                    self.audio = a;
                }
            }
            1 => {
                let next = (self.brightness.unwrap_or(80) + 10) % 110;
                let target = next.max(10);
                if let Ok(mut client) = IpcClient::connect(SocketKind::Sys)
                    && matches!(
                        client.request(&SysRequest::SetBrightness { percent: target }),
                        Ok(SysResponse::Ok)
                    )
                {
                    self.brightness = Some(target);
                }
            }
            2 => {
                let next = match self.power_profile {
                    PowerProfile::PowerSave => PowerProfile::Balanced,
                    PowerProfile::Balanced => PowerProfile::Performance,
                    PowerProfile::Performance => PowerProfile::PowerSave,
                };
                if let Ok(mut client) = IpcClient::connect(SocketKind::Sys)
                    && matches!(
                        client.request(&SysRequest::SetPowerProfile { profile: next }),
                        Ok(SysResponse::Ok)
                    )
                {
                    self.power_profile = next;
                }
            }
            3 => {
                if let Ok(mut client) = IpcClient::connect(SocketKind::Boot) {
                    let _ = client.request::<_, BootResponse>(&BootRequest::SwitchMode {
                        mode: SystemMode::Development,
                    });
                }
            }
            _ => {}
        }
        false
    }
}

/// SteamOS-inspired unified `gpui` launcher view.
pub struct LauncherView {
    model: LauncherModel,
    focus_handle: FocusHandle,
}

impl LauncherView {
    pub fn new(cx: &mut Context<Self>) -> Self {
        Self {
            model: LauncherModel::load_default(),
            focus_handle: cx.focus_handle(),
        }
    }

    fn handle_key(&mut self, event: &KeyDownEvent, _window: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "tab" => {
                self.model.next_tab();
                cx.notify();
            }
            "left" | "h" => {
                self.model.move_selection(-1);
                cx.notify();
            }
            "right" | "l" => {
                self.model.move_selection(1);
                cx.notify();
            }
            "up" | "k" => {
                self.model.move_selection(-1);
                cx.notify();
            }
            "down" | "j" => {
                self.model.move_selection(1);
                cx.notify();
            }
            "f" => {
                self.model.ui_state.favorites_only = !self.model.ui_state.favorites_only;
                self.model.ui_state.selected_index = 0;
                cx.notify();
            }
            "enter" | "return" | "space" => {
                self.model.activate_selected();
                cx.notify();
            }
            "escape" => {
                let _ = self
                    .model
                    .ui_state
                    .save_atomic(&LauncherUiState::default_path());
                cx.quit();
            }
            _ => {}
        }
    }

    fn render_top_bar(&self) -> impl IntoElement {
        div()
            .h(px(metrics::TOP_BAR_HEIGHT))
            .px(px(metrics::SPACE_LG))
            .flex()
            .items_center()
            .justify_between()
            .border_b_1()
            .border_color(rgb(palette::BORDER_SUBTLE))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(metrics::SPACE_LG))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.0))
                            .child(
                                div()
                                    .w(px(22.0))
                                    .h(px(14.0))
                                    .rounded(px(7.0))
                                    .border_2()
                                    .border_color(rgb(palette::TEXT_PRIMARY))
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .pr(px(3.0))
                                    .child(
                                        div()
                                            .w(px(6.0))
                                            .h(px(6.0))
                                            .rounded(px(3.0))
                                            .bg(rgb(palette::ACCENT_PRIMARY)),
                                    ),
                            )
                            .child(
                                div()
                                    .text_size(px(17.0))
                                    .text_color(rgb(palette::TEXT_PRIMARY))
                                    .child("oxipod"),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(metrics::SPACE_MD))
                            .children(LauncherTab::ALL.into_iter().map(|tab| {
                                let active = tab == self.model.ui_state.active_tab;
                                div()
                                    .px(px(10.0))
                                    .py(px(6.0))
                                    .rounded(px(metrics::RADIUS_SM))
                                    .bg(rgb(if active {
                                        palette::BG_ELEVATED
                                    } else {
                                        palette::BG_BASE
                                    }))
                                    .border_b_2()
                                    .border_color(rgb(if active {
                                        palette::ACCENT_PRIMARY
                                    } else {
                                        palette::BG_BASE
                                    }))
                                    .text_size(px(16.0))
                                    .text_color(rgb(if active {
                                        palette::TEXT_PRIMARY
                                    } else {
                                        palette::TEXT_SECONDARY
                                    }))
                                    .child(tab.label())
                            })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(14.0))
                    .text_size(px(13.0))
                    .text_color(rgb(palette::TEXT_SECONDARY))
                    .child(format!("Vol {}%", self.model.audio.volume_percent))
                    .child(format!("{} games", self.model.games.len())),
            )
    }

    fn render_footer_bar(&self) -> impl IntoElement {
        div()
            .h(px(metrics::FOOTER_BAR_HEIGHT))
            .px(px(metrics::SPACE_LG))
            .flex()
            .items_center()
            .justify_between()
            .border_t_1()
            .border_color(rgb(palette::BORDER_SUBTLE))
            .bg(rgb(palette::BG_VOID))
            .text_size(px(13.0))
            .text_color(rgb(palette::TEXT_SECONDARY))
            .child("Enter Play · Tab Switch View · F Favorites")
            .child("Guide / Super+O Quick Access")
    }

    fn render_library_body(&self) -> impl IntoElement {
        let games = self.model.visible_games();
        let selected = self
            .model
            .ui_state
            .selected_index
            .min(games.len().saturating_sub(1));

        let hero_title = games
            .get(selected)
            .map(|g| g.title.clone())
            .unwrap_or_else(|| "No games discovered".to_string());
        let hero_sub = games
            .get(selected)
            .map(|g| {
                format!(
                    "{} · {} min played",
                    g.platform.as_deref().unwrap_or("Linux"),
                    g.play_time_secs / 60
                )
            })
            .unwrap_or_else(|| "Configure emulators, Steam, Epic, or local TOMLs".to_string());

        div()
            .flex_1()
            .flex()
            .flex_col()
            .p(px(metrics::SPACE_LG))
            .gap(px(metrics::SPACE_LG))
            .child(
                div()
                    .p(px(metrics::SPACE_LG))
                    .rounded(px(metrics::RADIUS_LG))
                    .bg(rgb(palette::BG_SURFACE))
                    .border_1()
                    .border_color(rgb(palette::BORDER_SUBTLE))
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .text_size(px(32.0))
                            .text_color(rgb(palette::TEXT_PRIMARY))
                            .child(hero_title),
                    )
                    .child(
                        div()
                            .text_size(px(15.0))
                            .text_color(rgb(palette::TEXT_SECONDARY))
                            .child(hero_sub),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(metrics::SPACE_MD))
                    .children(games.into_iter().enumerate().take(12).map(|(idx, game)| {
                        let focused = idx == selected;
                        div()
                            .w(px(210.0))
                            .h(px(120.0))
                            .p(px(metrics::SPACE_MD))
                            .rounded(px(metrics::RADIUS_MD))
                            .bg(rgb(if focused {
                                palette::BG_ELEVATED
                            } else {
                                palette::BG_SURFACE
                            }))
                            .border_2()
                            .border_color(rgb(if focused {
                                palette::ACCENT_PRIMARY
                            } else {
                                palette::BORDER_SUBTLE
                            }))
                            .flex()
                            .flex_col()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .text_color(rgb(palette::TEXT_PRIMARY))
                                    .child(game.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(rgb(palette::TEXT_MUTED))
                                    .child(
                                        game.platform
                                            .clone()
                                            .unwrap_or_else(|| game.provider.to_string()),
                                    ),
                            )
                    })),
            )
    }

    fn render_settings_body(&self) -> impl IntoElement {
        let rows = [
            (
                "Volume",
                format!("{}%", self.model.audio.volume_percent),
                palette::TEXT_PRIMARY,
            ),
            (
                "Brightness",
                self.model
                    .brightness
                    .map(|b| format!("{b}%"))
                    .unwrap_or_else(|| "N/A".to_string()),
                palette::TEXT_PRIMARY,
            ),
            (
                "Power Profile",
                format!("{:?}", self.model.power_profile),
                palette::TEXT_PRIMARY,
            ),
            (
                "Switch to Development Mode",
                "Headless + Docker".to_string(),
                palette::STATUS_DEV,
            ),
        ];

        div()
            .flex_1()
            .flex()
            .flex_col()
            .p(px(metrics::SPACE_LG))
            .gap(px(metrics::SPACE_SM))
            .children(
                rows.into_iter()
                    .enumerate()
                    .map(|(idx, (label, val, color))| {
                        let focused = idx == self.model.ui_state.selected_index;
                        div()
                            .px(px(16.0))
                            .py(px(12.0))
                            .rounded(px(metrics::RADIUS_MD))
                            .bg(rgb(if focused {
                                palette::BG_ELEVATED
                            } else {
                                palette::BG_SURFACE
                            }))
                            .border_2()
                            .border_color(rgb(if focused {
                                palette::ACCENT_PRIMARY
                            } else {
                                palette::BORDER_SUBTLE
                            }))
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(16.0))
                                    .text_color(rgb(color))
                                    .child(label),
                            )
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .text_color(rgb(palette::TEXT_SECONDARY))
                                    .child(val),
                            )
                    }),
            )
    }
}

impl Focusable for LauncherView {
    fn focus_handle(&self, _cx: &App) -> FocusHandle {
        self.focus_handle.clone()
    }
}

impl Render for LauncherView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut root = div()
            .id("oxipod-launcher-root")
            .track_focus(&self.focus_handle)
            .on_key_down(cx.listener(Self::handle_key))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgb(palette::BG_BASE))
            .child(self.render_top_bar());

        if self.model.ui_state.active_tab == LauncherTab::Settings {
            root = root.child(self.render_settings_body());
        } else {
            root = root.child(self.render_library_body());
        }

        if let Some(msg) = &self.model.status_message {
            root = root.child(
                div()
                    .px(px(metrics::SPACE_LG))
                    .py(px(6.0))
                    .text_size(px(13.0))
                    .text_color(rgb(palette::ACCENT_PRIMARY))
                    .child(msg.clone()),
            );
        }

        root.child(self.render_footer_bar())
    }
}

/// Starts the fullscreen `gpui` launcher UI.
pub fn run_launcher_ui() {
    Application::new().run(|cx: &mut App| {
        let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(1280.0), px(720.0)));
        let window = cx
            .open_window(
                WindowOptions {
                    window_bounds: Some(WindowBounds::Windowed(bounds)),
                    titlebar: Some(TitlebarOptions {
                        title: Some("oxipod-launcher".into()),
                        appears_transparent: true,
                        ..Default::default()
                    }),
                    app_id: Some("oxipod-launcher".to_string()),
                    focus: true,
                    show: true,
                    ..Default::default()
                },
                |_, cx| cx.new(LauncherView::new),
            )
            .expect("open oxipod-launcher gpui window");

        let _ = window.update(cx, |view, window, cx| {
            window.focus(&view.focus_handle(cx));
            cx.activate(true);
        });
    });
}
