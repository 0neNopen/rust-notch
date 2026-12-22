use crate::config::AppConfig;
use crate::core::animation::Spring1D;
use crate::core::events::{AppEvent, TrayCommand, UiAction};
use crate::shelf_store::ShelfStore;

const DEFAULT_TICK_DT_SECS: f32 = 1.0 / 60.0;

/// Clamps a shelf scroll offset to `0.0..=max_scroll`, guarding non-finite values.
pub fn clamp_shelf_scroll(scroll_y: f32, max_scroll: f32) -> f32 {
    let safe_max = if max_scroll.is_finite() {
        max_scroll.max(0.0)
    } else {
        0.0
    };
    if !scroll_y.is_finite() {
        0.0
    } else {
        scroll_y.clamp(0.0, safe_max)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ActiveTab {
    #[default]
    Shelf,
    Music,
    Stats,
}

impl ActiveTab {
    pub fn from_config_str(value: &str) -> Self {
        if value.eq_ignore_ascii_case("music") {
            Self::Music
        } else if value.eq_ignore_ascii_case("stats") {
            Self::Stats
        } else {
            Self::Shelf
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NotchPhase {
    Hidden,
    Compact,
    Expanded,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MediaState {
    pub title: String,
    pub artist: String,
    pub source_app: String,
    pub is_playing: bool,
    pub has_session: bool,
    pub thumbnail_key: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct StatsState {
    pub cpu_percent: f32,
    pub ram_percent: f32,
    pub ram_used_gb: f32,
    pub ram_total_gb: f32,
    pub battery_percent: Option<u8>,
    pub is_charging: bool,
    pub clock_text: String,
    pub date_text: String,
}

/// Pure, Win32-free state machine controlling notch lifecycle, tabs, timers, and shelf actions.
#[derive(Debug, Clone)]
pub struct NotchState {
    pub shelf_scroll_y: f32,
    config: AppConfig,
    shelf: ShelfStore,
    media: MediaState,
    stats: StatsState,
    phase: NotchPhase,
    active_tab: ActiveTab,
    expand_spring: Spring1D,
    pending_hover_since: Option<u64>,
    pending_collapse_since: Option<u64>,
    pointer_inside: bool,
    is_drag_hover: bool,
    is_selecting: bool,
    is_fullscreen: bool,
    user_hidden: bool,
    icons_requested: bool,
    last_tick_ms: Option<u64>,
    raw_input_active: bool,
    stats_active: bool,
    window_visible: bool,
    dpi_scale: f32,
}

impl NotchState {
    pub fn new(config: AppConfig, shelf: ShelfStore) -> Self {
        let active_tab = ActiveTab::from_config_str(&config.default_tab);
        Self {
            shelf_scroll_y: 0.0,
            config,
            shelf,
            media: MediaState::default(),
            stats: StatsState::default(),
            phase: NotchPhase::Compact,
            active_tab,
            expand_spring: Spring1D::new(0.0),
            pending_hover_since: None,
            pending_collapse_since: None,
            pointer_inside: false,
            is_drag_hover: false,
            is_selecting: false,
            is_fullscreen: false,
            user_hidden: false,
            icons_requested: false,
            last_tick_ms: None,
            raw_input_active: false,
            stats_active: false,
            window_visible: true,
            dpi_scale: 1.0,
        }
    }

    pub fn handle_event(&mut self, event: AppEvent, now_ms: u64) -> Vec<UiAction> {
        let mut actions = Vec::new();
        let mut tick_dt_secs: Option<f32> = None;

        match event {
            AppEvent::PointerEnter => {
                self.pointer_inside = true;
                self.pending_collapse_since = None;
                if self.phase == NotchPhase::Compact && self.pending_hover_since.is_none() {
                    if self.config.hover_delay_ms == 0 {
                        self.phase = NotchPhase::Expanded;
                    } else {
                        self.pending_hover_since = Some(now_ms);
                    }
                }
            }
            AppEvent::PointerMove { .. }
            | AppEvent::PointerDown { .. }
            | AppEvent::PointerUp { .. }
            | AppEvent::TrayMessage(_) => {}
            AppEvent::PointerLeave => {
                self.pointer_inside = false;
                self.pending_hover_since = None;
                if self.phase == NotchPhase::Expanded
                    && !self.is_drag_hover
                    && self.pending_collapse_since.is_none()
                {
                    self.pending_collapse_since = Some(now_ms);
                }
            }
            AppEvent::MouseWheel { delta_y } => {
                if self.phase == NotchPhase::Expanded && self.active_tab == ActiveTab::Shelf {
                    let next = self.shelf_scroll_y - delta_y;
                    self.shelf_scroll_y = if next.is_finite() { next.max(0.0) } else { 0.0 };
                }
            }
            AppEvent::OutsideClick => {
                if self.phase == NotchPhase::Expanded && !self.is_drag_hover {
                    self.pending_hover_since = None;
                    self.pending_collapse_since = None;
                    self.phase = NotchPhase::Compact;
                }
            }
            AppEvent::DragEnter => {
                if self.phase != NotchPhase::Hidden {
                    self.is_drag_hover = true;
                    self.pending_hover_since = None;
                    self.pending_collapse_since = None;
                    self.phase = NotchPhase::Expanded;
                    self.active_tab = ActiveTab::Shelf;
                }
            }
            AppEvent::DragLeave => {
                self.is_drag_hover = false;
                if self.phase == NotchPhase::Expanded && !self.pointer_inside {
                    self.pending_collapse_since = Some(now_ms);
                }
            }
            AppEvent::FilesDropped(paths) => {
                self.is_drag_hover = false;
                if self.phase != NotchPhase::Hidden {
                    let added = self.shelf.add_paths(&paths);
                    if !added.is_empty() {
                        actions.push(UiAction::PersistShelf);
                        if self.phase == NotchPhase::Expanded && self.active_tab == ActiveTab::Shelf
                        {
                            if self.icons_requested {
                                actions.push(UiAction::LoadShelfIcons(added));
                            }
                        } else {
                            self.icons_requested = false;
                        }
                    }
                    if self.phase == NotchPhase::Expanded && !self.pointer_inside {
                        self.pending_collapse_since = Some(now_ms);
                    }
                }
            }
            AppEvent::IconLoaded { path, .. } => {
                self.shelf.mark_icon_loaded(&path);
            }
            AppEvent::MediaUpdated(media) => {
                self.media = media;
            }
            AppEvent::StatsUpdated(stats) => {
                self.stats = stats;
            }
            AppEvent::FullscreenChanged(is_fs) => {
                self.is_fullscreen = is_fs;
                self.apply_visibility_policy();
            }
            AppEvent::DisplayChanged { dpi_scale } => {
                self.dpi_scale = dpi_scale;
            }
            AppEvent::TrayCommand(cmd) => match cmd {
                TrayCommand::ToggleVisible => {
                    self.user_hidden = !self.user_hidden;
                    self.apply_visibility_policy();
                }
                TrayCommand::ToggleAutostart => actions.push(UiAction::ToggleAutostart),
                TrayCommand::OpenConfig => actions.push(UiAction::OpenConfig),
                TrayCommand::Exit => actions.push(UiAction::Exit),
            },
            AppEvent::SelectTab(tab) => {
                self.active_tab = tab;
            }
            AppEvent::ClickExpand => {
                if self.phase == NotchPhase::Compact {
                    self.pending_hover_since = None;
                    self.pending_collapse_since = None;
                    self.phase = NotchPhase::Expanded;
                }
            }
            AppEvent::ToggleSelectMode => {
                self.is_selecting = !self.is_selecting;
                if !self.is_selecting {
                    self.shelf.clear_selection();
                }
            }
            AppEvent::ClearShelf => {
                if !self.shelf.entries().is_empty() {
                    self.shelf.clear();
                    self.shelf_scroll_y = 0.0;
                    self.is_selecting = false;
                    self.icons_requested = false;
                    actions.push(UiAction::PersistShelf);
                }
            }
            AppEvent::RemoveShelfItem(idx) => {
                if idx < self.shelf.entries().len() {
                    self.shelf.remove_at(idx);
                    if self.shelf.entries().is_empty() {
                        self.shelf_scroll_y = 0.0;
                        self.is_selecting = false;
                        self.icons_requested = false;
                    }
                    actions.push(UiAction::PersistShelf);
                }
            }
            AppEvent::ToggleShelfItemSelect(idx) => {
                self.shelf.toggle_select(idx);
            }
            AppEvent::StartDragShelfItem(idx) => {
                let paths = self.shelf.paths_for_drag(idx);
                if !paths.is_empty() {
                    actions.push(UiAction::StartDragOut(paths));
                }
            }
            AppEvent::MediaControl(cmd) => {
                actions.push(UiAction::SendMediaCommand(cmd));
            }
            AppEvent::Tick => {
                let dt_secs = match self.last_tick_ms {
                    Some(prev) => now_ms.saturating_sub(prev) as f32 / 1000.0,
                    None => DEFAULT_TICK_DT_SECS,
                };
                self.last_tick_ms = Some(now_ms);
                tick_dt_secs = Some(dt_secs);

                if self.phase == NotchPhase::Compact {
                    if let Some(since) = self.pending_hover_since {
                        if now_ms.saturating_sub(since) >= self.config.hover_delay_ms {
                            self.pending_hover_since = None;
                            self.phase = NotchPhase::Expanded;
                        }
                    }
                } else if self.phase == NotchPhase::Expanded && !self.is_drag_hover {
                    if let Some(since) = self.pending_collapse_since {
                        if now_ms.saturating_sub(since) >= self.config.collapse_delay_ms {
                            self.pending_collapse_since = None;
                            self.phase = NotchPhase::Compact;
                        }
                    }
                }
            }
        }

        self.sync_side_effects(&mut actions);

        if let Some(dt_secs) = tick_dt_secs {
            self.expand_spring.step(dt_secs);
        }

        actions
    }

    fn apply_visibility_policy(&mut self) {
        let should_hide =
            self.user_hidden || (self.config.hide_in_fullscreen && self.is_fullscreen);
        if should_hide {
            self.phase = NotchPhase::Hidden;
            self.pending_hover_since = None;
            self.pending_collapse_since = None;
            self.is_drag_hover = false;
            self.pointer_inside = false;
            self.expand_spring = Spring1D::new(0.0);
        } else if self.phase == NotchPhase::Hidden {
            self.phase = NotchPhase::Compact;
        }
    }

    fn sync_side_effects(&mut self, actions: &mut Vec<UiAction>) {
        let should_show = self.phase != NotchPhase::Hidden;
        if should_show != self.window_visible {
            self.window_visible = should_show;
            actions.push(UiAction::SetWindowVisible(should_show));
        }

        let should_raw = self.raw_input_should_be_active();
        if should_raw != self.raw_input_active {
            self.raw_input_active = should_raw;
            actions.push(UiAction::ToggleRawInput(should_raw));
        }

        let should_stats =
            self.phase == NotchPhase::Expanded && self.active_tab == ActiveTab::Stats;
        if should_stats != self.stats_active {
            self.stats_active = should_stats;
            actions.push(UiAction::SetStatsActive(should_stats));
        }

        let target = if self.phase == NotchPhase::Expanded {
            1.0
        } else {
            0.0
        };
        self.expand_spring.set_target(target);

        if self.phase == NotchPhase::Expanded
            && self.active_tab == ActiveTab::Shelf
            && !self.icons_requested
        {
            let unloaded = self.shelf.unloaded_paths();
            if !unloaded.is_empty() {
                self.icons_requested = true;
                actions.push(UiAction::LoadShelfIcons(unloaded));
            }
        }
    }

    pub fn phase(&self) -> NotchPhase {
        self.phase
    }

    pub fn active_tab(&self) -> ActiveTab {
        self.active_tab
    }

    pub fn raw_input_should_be_active(&self) -> bool {
        self.phase == NotchPhase::Expanded
    }

    pub fn needs_animation_tick(&self) -> bool {
        self.phase != NotchPhase::Hidden
            && (!self.expand_spring.is_settled()
                || self.pending_hover_since.is_some()
                || self.pending_collapse_since.is_some())
    }

    pub fn shelf(&self) -> &ShelfStore {
        &self.shelf
    }

    pub fn shelf_mut(&mut self) -> &mut ShelfStore {
        &mut self.shelf
    }

    pub fn media(&self) -> &MediaState {
        &self.media
    }

    pub fn stats(&self) -> &StatsState {
        &self.stats
    }

    pub fn config(&self) -> &AppConfig {
        &self.config
    }

    pub fn expand_progress(&self) -> f32 {
        self.expand_spring.value
    }

    pub fn is_selecting(&self) -> bool {
        self.is_selecting
    }

    pub fn is_drag_hover(&self) -> bool {
        self.is_drag_hover
    }

    pub fn dpi_scale(&self) -> f32 {
        self.dpi_scale
    }

    #[cfg(test)]
    pub fn new_with_unloaded_shelf_item(config: AppConfig) -> Self {
        use crate::shelf_store::ShelfEntry;
        use std::path::PathBuf;

        let entry = ShelfEntry {
            path: PathBuf::from(r"C:\fixture\unloaded.txt"),
            display_name: "unloaded.txt".to_string(),
            size_bytes: Some(1024),
            is_dir: false,
            selected: false,
            icon_loaded: false,
            missing: false,
        };
        let shelf = ShelfStore::from_entries_in_memory(vec![entry]);
        let mut state = Self::new(config, shelf);
        state.active_tab = ActiveTab::Shelf;
        state
    }

    #[cfg(test)]
    pub fn fixture_expanded_shelf_with_25_long_unicode_items() -> Self {
        use crate::shelf_store::ShelfEntry;
        use std::path::PathBuf;

        let entries = (0..25)
            .map(|i| {
                let is_dir = i % 5 == 0;
                let name = if is_dir {
                    format!("プロジェクト資料_{i:02}_日本語フォルダ_résumé_archive")
                } else {
                    format!("デザイン仕様書_{i:02}_最終版_café_super_long_filename_v{i}.pdf")
                };
                ShelfEntry {
                    path: PathBuf::from(format!(r"C:\fixture\{name}")),
                    display_name: name,
                    size_bytes: if is_dir {
                        None
                    } else {
                        Some((i as u64 + 1) * 42_000)
                    },
                    is_dir,
                    selected: false,
                    icon_loaded: false,
                    missing: false,
                }
            })
            .collect();

        let mut state = Self::new(
            AppConfig::default(),
            ShelfStore::from_entries_in_memory(entries),
        );
        state.phase = NotchPhase::Expanded;
        state.active_tab = ActiveTab::Shelf;
        state.expand_spring = Spring1D::new(1.0);
        state.raw_input_active = true;
        state
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::events::{MediaCommand, TrayCommand};
    use tempfile::tempdir;

    #[test]
    fn brief_hover_under_delay_does_not_expand() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::PointerEnter, 0);
        state.handle_event(AppEvent::PointerLeave, 80);
        state.handle_event(AppEvent::Tick, 200);
        assert_eq!(state.phase(), NotchPhase::Compact);
        assert!(!state.raw_input_should_be_active());
    }

    #[test]
    fn sustained_hover_expands_enables_raw_input_and_triggers_lazy_icons() {
        let mut state = NotchState::new_with_unloaded_shelf_item(AppConfig::default());
        state.handle_event(AppEvent::PointerEnter, 0);
        let actions = state.handle_event(AppEvent::Tick, 130);
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert!(state.raw_input_should_be_active());
        assert!(actions
            .iter()
            .any(|a| matches!(a, UiAction::LoadShelfIcons(p) if !p.is_empty())));
        assert!(actions.contains(&UiAction::ToggleRawInput(true)));

        // Lazy icon request is only emitted once while no new items are added.
        let second = state.handle_event(AppEvent::Tick, 150);
        assert!(!second
            .iter()
            .any(|a| matches!(a, UiAction::LoadShelfIcons(_))));
    }

    #[test]
    fn collapse_debounce_respects_delay_and_cancels_on_reenter() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::PointerEnter, 0);
        state.handle_event(AppEvent::Tick, 130);
        assert_eq!(state.phase(), NotchPhase::Expanded);

        state.handle_event(AppEvent::PointerLeave, 200);
        state.handle_event(AppEvent::Tick, 400);
        assert_eq!(state.phase(), NotchPhase::Expanded);

        state.handle_event(AppEvent::PointerEnter, 410);
        state.handle_event(AppEvent::Tick, 700);
        assert_eq!(state.phase(), NotchPhase::Expanded);

        state.handle_event(AppEvent::PointerLeave, 800);
        let actions = state.handle_event(AppEvent::Tick, 1060);
        assert_eq!(state.phase(), NotchPhase::Compact);
        assert!(actions.contains(&UiAction::ToggleRawInput(false)));
    }

    #[test]
    fn drag_enter_expands_immediately_to_shelf_and_blocks_collapse_during_drag() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert_eq!(state.active_tab(), ActiveTab::Shelf);
        assert!(state.is_drag_hover());
        state.handle_event(AppEvent::PointerLeave, 50);
        state.handle_event(AppEvent::Tick, 500);
        assert_eq!(state.phase(), NotchPhase::Expanded);

        state.handle_event(AppEvent::DragLeave, 600);
        assert!(!state.is_drag_hover());
        state.handle_event(AppEvent::Tick, 860);
        assert_eq!(state.phase(), NotchPhase::Compact);
    }

    #[test]
    fn fullscreen_hides_notch_and_disables_raw_input() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        let hide_actions = state.handle_event(AppEvent::FullscreenChanged(true), 100);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        assert!(!state.raw_input_should_be_active());
        assert!(hide_actions.contains(&UiAction::SetWindowVisible(false)));
        assert!(hide_actions.contains(&UiAction::ToggleRawInput(false)));

        let show_actions = state.handle_event(AppEvent::FullscreenChanged(false), 200);
        assert_eq!(state.phase(), NotchPhase::Compact);
        assert!(show_actions.contains(&UiAction::SetWindowVisible(true)));
    }

    #[test]
    fn fullscreen_respected_only_when_config_enabled_and_tray_toggle_visible() {
        let cfg = AppConfig {
            hide_in_fullscreen: false,
            default_tab: "music".to_string(),
            ..AppConfig::default()
        };
        let mut state = NotchState::new(cfg, ShelfStore::empty_in_memory());
        assert_eq!(state.active_tab(), ActiveTab::Music);

        state.handle_event(AppEvent::FullscreenChanged(true), 0);
        assert_eq!(state.phase(), NotchPhase::Compact);

        let a1 = state.handle_event(AppEvent::TrayCommand(TrayCommand::ToggleVisible), 10);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        assert!(a1.contains(&UiAction::SetWindowVisible(false)));

        let a2 = state.handle_event(AppEvent::TrayCommand(TrayCommand::ToggleVisible), 20);
        assert_eq!(state.phase(), NotchPhase::Compact);
        assert!(a2.contains(&UiAction::SetWindowVisible(true)));
    }

    #[test]
    fn stats_active_toggles_only_when_expanded_on_stats_tab() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        let a1 = state.handle_event(AppEvent::SelectTab(ActiveTab::Stats), 0);
        assert!(!a1.contains(&UiAction::SetStatsActive(true)));

        state.handle_event(AppEvent::PointerEnter, 10);
        let a2 = state.handle_event(AppEvent::Tick, 140);
        assert!(a2.contains(&UiAction::SetStatsActive(true)));

        let a3 = state.handle_event(AppEvent::SelectTab(ActiveTab::Music), 200);
        assert!(a3.contains(&UiAction::SetStatsActive(false)));

        assert_eq!(
            state.handle_event(AppEvent::MediaControl(MediaCommand::Next), 210),
            vec![UiAction::SendMediaCommand(MediaCommand::Next)]
        );
    }

    #[test]
    fn files_dropped_persists_and_loads_icons_when_shelf_visible() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("note.txt");
        std::fs::write(&file, b"hi").unwrap();

        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        let actions = state.handle_event(AppEvent::FilesDropped(vec![file.clone()]), 10);
        assert!(actions.contains(&UiAction::PersistShelf));
        assert!(actions.contains(&UiAction::LoadShelfIcons(vec![file.clone()])));

        state.handle_event(
            AppEvent::IconLoaded {
                path: file,
                width: 32,
                height: 32,
                bgra: vec![0; 32 * 32 * 4],
            },
            20,
        );
        assert!(state.shelf().entries()[0].icon_loaded);
    }

    #[test]
    fn shelf_fixture_has_25_expanded_unicode_items() {
        let state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert_eq!(state.active_tab(), ActiveTab::Shelf);
        assert_eq!(state.shelf().entries().len(), 25);
        assert!((state.expand_progress() - 1.0).abs() < 0.001);
        assert!(state
            .shelf()
            .entries()
            .iter()
            .any(|e| !e.display_name.is_ascii()));
    }

    #[test]
    fn files_dropped_guarded_when_hidden_and_reloads_icons_after_other_tab_drop() {
        let dir = tempdir().unwrap();
        let first = dir.path().join("first.txt");
        let hidden_drop = dir.path().join("hidden.txt");
        let late = dir.path().join("late.txt");
        std::fs::write(&first, b"1").unwrap();
        std::fs::write(&hidden_drop, b"h").unwrap();
        std::fs::write(&late, b"2").unwrap();

        // Prime icons_requested = true on an initial Shelf expansion.
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        let a1 = state.handle_event(AppEvent::FilesDropped(vec![first.clone()]), 10);
        assert!(a1.contains(&UiAction::LoadShelfIcons(vec![first.clone()])));
        state.handle_event(
            AppEvent::IconLoaded {
                path: first,
                width: 16,
                height: 16,
                bgra: vec![0; 16 * 16 * 4],
            },
            20,
        );

        // Drop while Hidden must be ignored (no entry added, no PersistShelf / LoadShelfIcons).
        state.handle_event(AppEvent::FullscreenChanged(true), 30);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        let hidden_actions = state.handle_event(AppEvent::FilesDropped(vec![hidden_drop]), 40);
        assert!(hidden_actions.is_empty());
        assert_eq!(state.shelf().entries().len(), 1);

        // Unhide, expand onto Music, drop a new file, then switch back to Shelf.
        state.handle_event(AppEvent::FullscreenChanged(false), 50);
        state.handle_event(AppEvent::SelectTab(ActiveTab::Music), 60);
        state.handle_event(AppEvent::PointerEnter, 70);
        state.handle_event(AppEvent::Tick, 200);
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert_eq!(state.active_tab(), ActiveTab::Music);

        let drop_actions = state.handle_event(AppEvent::FilesDropped(vec![late.clone()]), 210);
        assert!(drop_actions.contains(&UiAction::PersistShelf));
        assert!(!drop_actions
            .iter()
            .any(|a| matches!(a, UiAction::LoadShelfIcons(_))));

        let switch_actions = state.handle_event(AppEvent::SelectTab(ActiveTab::Shelf), 220);
        assert!(switch_actions.contains(&UiAction::LoadShelfIcons(vec![late])));
    }

    #[test]
    fn hiding_while_expanded_snaps_spring_to_zero_and_stops_ticks() {
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::DragEnter, 0);
        for step in 1..=120 {
            state.handle_event(AppEvent::Tick, step * 16);
        }
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert!((state.expand_progress() - 1.0).abs() < 0.01);

        state.handle_event(AppEvent::FullscreenChanged(true), 2000);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        assert_eq!(state.expand_progress(), 0.0);
        assert!(!state.needs_animation_tick());

        state.handle_event(AppEvent::FullscreenChanged(false), 2100);
        assert_eq!(state.phase(), NotchPhase::Compact);
        assert_eq!(state.expand_progress(), 0.0);
        assert!(!state.needs_animation_tick());
    }

    #[test]
    fn click_expand_expands_compact_notch_immediately_without_hover_delay() {
        let mut state = NotchState::new_with_unloaded_shelf_item(AppConfig::default());
        assert_eq!(state.phase(), NotchPhase::Compact);

        let actions = state.handle_event(AppEvent::ClickExpand, 0);
        assert_eq!(state.phase(), NotchPhase::Expanded);
        assert!(state.raw_input_should_be_active());
        assert!(actions.contains(&UiAction::ToggleRawInput(true)));
        assert!(actions
            .iter()
            .any(|a| matches!(a, UiAction::LoadShelfIcons(p) if !p.is_empty())));

        // Clicking expand while Hidden must not override fullscreen or tray hide.
        state.handle_event(AppEvent::FullscreenChanged(true), 10);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        let hidden_actions = state.handle_event(AppEvent::ClickExpand, 20);
        assert_eq!(state.phase(), NotchPhase::Hidden);
        assert!(hidden_actions.is_empty());
    }

    #[test]
    fn clamp_shelf_scroll_prevents_overscroll_accumulation_and_phantom_jumps() {
        assert_eq!(clamp_shelf_scroll(-12.0, 100.0), 0.0);
        assert_eq!(clamp_shelf_scroll(140.0, 100.0), 100.0);
        assert_eq!(clamp_shelf_scroll(f32::NAN, 100.0), 0.0);
        assert_eq!(clamp_shelf_scroll(50.0, f32::NAN), 0.0);
        assert_eq!(clamp_shelf_scroll(50.0, -20.0), 0.0);

        // Simulate scrolling past the bottom with max_scroll = 100.0:
        // extra downward notches must clamp to 100.0 so a single upward notch moves off bottom.
        let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
        state.handle_event(AppEvent::ClickExpand, 0);
        let max_scroll = 100.0;
        for _ in 0..5 {
            state.handle_event(AppEvent::MouseWheel { delta_y: -36.0 }, 10);
            state.shelf_scroll_y = clamp_shelf_scroll(state.shelf_scroll_y, max_scroll);
        }
        assert_eq!(state.shelf_scroll_y, 100.0);

        state.handle_event(AppEvent::MouseWheel { delta_y: 36.0 }, 20);
        state.shelf_scroll_y = clamp_shelf_scroll(state.shelf_scroll_y, max_scroll);
        assert_eq!(state.shelf_scroll_y, 64.0);

        // Scroll back to bottom, remove items (max_scroll shrinks to 40.0), then re-add (100.0):
        // clamping after shrink prevents a phantom jump back to 100.0.
        state.handle_event(AppEvent::MouseWheel { delta_y: -36.0 }, 30);
        state.shelf_scroll_y = clamp_shelf_scroll(state.shelf_scroll_y, max_scroll);
        assert_eq!(state.shelf_scroll_y, 100.0);

        let shrunk_max = 40.0;
        state.shelf_scroll_y = clamp_shelf_scroll(state.shelf_scroll_y, shrunk_max);
        assert_eq!(state.shelf_scroll_y, 40.0);

        let regrown_max = 100.0;
        state.shelf_scroll_y = clamp_shelf_scroll(state.shelf_scroll_y, regrown_max);
        assert_eq!(state.shelf_scroll_y, 40.0);
    }
}
