#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use rust_notch::config::{default_app_data_dir, load_config_from_path};
use rust_notch::core::events::{AppEvent, MediaCommand, TrayCommand, UiAction};
use rust_notch::core::state::{clamp_shelf_scroll, ActiveTab, NotchPhase, NotchState};
use rust_notch::platform::drag_drop::{register_drop_target, start_file_drag_out, DropTargetGuard};
use rust_notch::platform::icons::IconWorker;
use rust_notch::platform::media::MediaWorker;
use rust_notch::platform::system::SystemWorker;
use rust_notch::platform::tray::{
    is_autostart_enabled, open_config_in_shell, set_autostart_enabled, TrayIcon,
};
use rust_notch::platform::window::{OverlayWindow, SingleInstanceGuard};
use rust_notch::shelf_store::ShelfStore;
use rust_notch::ui::geometry::NotchOutline;
use rust_notch::ui::layout::{compute_layout, hit_test, HitTarget, LayoutSnapshot};
use rust_notch::ui::renderer::Renderer;
use rust_notch::ui::theme::Theme;

use windows::core::Result;
use windows::Win32::System::Ole::{OleInitialize, OleUninitialize};
use windows::Win32::System::Threading::{GetCurrentProcess, SetProcessWorkingSetSize};
use windows::Win32::UI::WindowsAndMessaging::{
    DispatchMessageW, GetMessageW, PostQuitMessage, TranslateMessage, MSG,
};

const DRAG_THRESHOLD_DIP: f32 = 6.0;
const WORKING_SET_TRIM_COOLDOWN_MS: u64 = 30_000;
const WM_LBUTTONUP_MSG: usize = 0x0202;
#[cfg(test)]
const WM_LBUTTONDBLCLK_MSG: usize = 0x0203;
const WM_RBUTTONUP_MSG: usize = 0x0205;
const WM_CONTEXTMENU_MSG: usize = 0x007B;

struct OleGuard;

impl OleGuard {
    fn init() -> Result<Self> {
        unsafe { OleInitialize(None)? };
        Ok(Self)
    }
}

impl Drop for OleGuard {
    fn drop(&mut self) {
        unsafe { OleUninitialize() };
    }
}

struct DragOutFlagGuard<'a>(&'a DropTargetGuard);

impl Drop for DragOutFlagGuard<'_> {
    fn drop(&mut self) {
        self.0.set_in_drag_out(false);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TrayMessageAction {
    ShowMenu,
    ToggleVisible,
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct ActivePress {
    target: HitTarget,
    start: (f32, f32),
}

#[derive(Debug, Default)]
struct PointerTracker {
    active_press: Option<ActivePress>,
}

impl PointerTracker {
    fn on_down(&mut self, target: Option<HitTarget>, pos: (f32, f32)) {
        self.active_press = target.map(|t| ActivePress {
            target: t,
            start: pos,
        });
    }

    fn on_move(&mut self, pos: (f32, f32)) -> Option<usize> {
        let press = self.active_press?;
        if let HitTarget::ShelfCard(idx) = press.target {
            if is_drag_threshold_exceeded(press.start, pos) {
                self.active_press = None;
                return Some(idx);
            }
        }
        None
    }

    fn on_up(&mut self, target: Option<HitTarget>) -> Option<HitTarget> {
        let press = self.active_press.take()?;
        (target == Some(press.target)).then_some(press.target)
    }

    fn clear(&mut self) {
        self.active_press = None;
    }
}

fn is_drag_threshold_exceeded(start: (f32, f32), current: (f32, f32)) -> bool {
    if !start.0.is_finite()
        || !start.1.is_finite()
        || !current.0.is_finite()
        || !current.1.is_finite()
    {
        return false;
    }
    let dx = current.0 - start.0;
    let dy = current.1 - start.1;
    dx * dx + dy * dy >= DRAG_THRESHOLD_DIP * DRAG_THRESHOLD_DIP
}

fn map_click_target_to_event(target: HitTarget, is_selecting: bool) -> Option<AppEvent> {
    match target {
        HitTarget::CompactPill => Some(AppEvent::ClickExpand),
        HitTarget::TabShelf => Some(AppEvent::SelectTab(ActiveTab::Shelf)),
        HitTarget::TabMusic => Some(AppEvent::SelectTab(ActiveTab::Music)),
        HitTarget::TabStats => Some(AppEvent::SelectTab(ActiveTab::Stats)),
        HitTarget::ShelfSelect => Some(AppEvent::ToggleSelectMode),
        HitTarget::ShelfClear => Some(AppEvent::ClearShelf),
        HitTarget::ShelfCardRemove(idx) => Some(AppEvent::RemoveShelfItem(idx)),
        HitTarget::ShelfCard(idx) => is_selecting.then_some(AppEvent::ToggleShelfItemSelect(idx)),
        HitTarget::MediaPrev => Some(AppEvent::MediaControl(MediaCommand::Previous)),
        HitTarget::MediaPlayPause => Some(AppEvent::MediaControl(MediaCommand::TogglePlayPause)),
        HitTarget::MediaNext => Some(AppEvent::MediaControl(MediaCommand::Next)),
    }
}

fn classify_tray_message(lparam: usize) -> Option<TrayMessageAction> {
    match lparam & 0xFFFF {
        WM_RBUTTONUP_MSG | WM_CONTEXTMENU_MSG => Some(TrayMessageAction::ShowMenu),
        WM_LBUTTONUP_MSG => Some(TrayMessageAction::ToggleVisible),
        _ => None,
    }
}

fn superseded_thumbnail_key(prev: Option<&str>, next: Option<&str>) -> Option<String> {
    let old = prev?;
    (next != Some(old)).then(|| old.to_string())
}

fn debug_log_path() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("rust-notch").join("debug.log")
    } else {
        default_app_data_dir().join("debug.log")
    }
}

fn init_debug_logging(enabled: bool) {
    if !enabled {
        return;
    }
    let path = debug_log_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    if let Ok(file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(Mutex::new(file))
            .try_init();
    }
}

fn should_trim_working_set(last_trim_ms: Option<u64>, now_ms: u64, is_compact_idle: bool) -> bool {
    if !is_compact_idle {
        return false;
    }
    match last_trim_ms {
        None => true,
        Some(prev) => now_ms.saturating_sub(prev) >= WORKING_SET_TRIM_COOLDOWN_MS,
    }
}

fn trim_idle_working_set() {
    unsafe {
        let _ = SetProcessWorkingSetSize(GetCurrentProcess(), usize::MAX, usize::MAX);
    }
}

struct AppContext<'a> {
    config_path: &'a Path,
    start_instant: Instant,
    canvas_w: f32,
    scale: f32,
    state: &'a mut NotchState,
    window: &'a OverlayWindow,
    renderer: &'a mut Renderer,
    tray: &'a TrayIcon,
    drop_target: &'a DropTargetGuard,
    icon_worker: &'a IconWorker,
    media_worker: &'a MediaWorker,
    system_worker: &'a SystemWorker,
    stats_active: &'a Arc<AtomicBool>,
    last_layout: LayoutSnapshot,
    last_shelf_max_scroll: f32,
    hovered: Option<HitTarget>,
    pointer: PointerTracker,
    last_trim_ms: Option<u64>,
    needs_idle_trim: bool,
    dirty: bool,
    pending_show: bool,
    should_quit: bool,
}

impl AppContext<'_> {
    fn now_ms(&self) -> u64 {
        self.start_instant.elapsed().as_millis() as u64
    }

    fn clear_hover(&mut self, mark_dirty: bool) {
        if self.hovered.take().is_some() {
            self.renderer.set_hovered(None);
            if mark_dirty && self.state.phase() != NotchPhase::Hidden {
                self.dirty = true;
            }
        }
    }

    fn drain_events(&mut self, rx: &Receiver<AppEvent>) {
        while !self.should_quit {
            let Ok(event) = rx.try_recv() else {
                break;
            };
            self.process_event(event);
        }
    }

    fn process_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::PointerMove { x_dip, y_dip } => {
                if self.state.phase() == NotchPhase::Hidden {
                    return;
                }
                let hit = hit_test(&self.last_layout, x_dip, y_dip);
                if hit != self.hovered {
                    self.hovered = hit;
                    self.renderer.set_hovered(hit);
                    self.dirty = true;
                }
                if self.state.phase() == NotchPhase::Expanded {
                    if let Some(idx) = self.pointer.on_move((x_dip, y_dip)) {
                        self.dispatch_state_event(AppEvent::StartDragShelfItem(idx));
                        self.dirty = true;
                    }
                }
            }
            AppEvent::PointerDown { x_dip, y_dip } => {
                if self.state.phase() == NotchPhase::Hidden {
                    return;
                }
                let hit = hit_test(&self.last_layout, x_dip, y_dip);
                self.pointer.on_down(hit, (x_dip, y_dip));
            }
            AppEvent::PointerUp { x_dip, y_dip } => {
                if self.state.phase() == NotchPhase::Hidden {
                    return;
                }
                let hit = hit_test(&self.last_layout, x_dip, y_dip);
                if let Some(clicked_target) = self.pointer.on_up(hit) {
                    if let Some(mapped) =
                        map_click_target_to_event(clicked_target, self.state.is_selecting())
                    {
                        self.dispatch_state_event(mapped);
                    }
                }
            }
            AppEvent::TrayMessage(lparam) => match classify_tray_message(lparam) {
                Some(TrayMessageAction::ShowMenu) => {
                    let is_visible = self.state.phase() != NotchPhase::Hidden;
                    if let Some(cmd) = self
                        .tray
                        .show_context_menu(is_visible, is_autostart_enabled())
                    {
                        self.dispatch_state_event(AppEvent::TrayCommand(cmd));
                    }
                }
                Some(TrayMessageAction::ToggleVisible) => {
                    self.dispatch_state_event(AppEvent::TrayCommand(TrayCommand::ToggleVisible));
                }
                None => {}
            },
            AppEvent::IconLoaded {
                path,
                width,
                height,
                bgra,
            } => {
                let key = path.to_string_lossy();
                self.renderer.upload_rgba_bitmap(&key, width, height, &bgra);
                if key.starts_with("media:thumb:") {
                    let phase = self.state.phase();
                    let visible_media = phase == NotchPhase::Compact
                        || (phase == NotchPhase::Expanded
                            && self.state.active_tab() == ActiveTab::Music);
                    if visible_media {
                        self.dirty = true;
                    }
                } else {
                    self.dispatch_state_event(AppEvent::IconLoaded {
                        path,
                        width,
                        height,
                        bgra,
                    });
                    if self.state.phase() != NotchPhase::Hidden {
                        self.dirty = true;
                    }
                }
            }
            AppEvent::MediaUpdated(media) => {
                let prev_thumb = self.state.media().thumbnail_key.clone();
                self.dispatch_state_event(AppEvent::MediaUpdated(media));
                if let Some(old_key) = superseded_thumbnail_key(
                    prev_thumb.as_deref(),
                    self.state.media().thumbnail_key.as_deref(),
                ) {
                    self.renderer.remove_bitmap(&old_key);
                }
            }
            AppEvent::DisplayChanged { dpi_scale } => {
                let (w_px, h_px) = self.window.size_px();
                if let Err(err) = self.renderer.resize(w_px, h_px, dpi_scale) {
                    tracing::warn!(?err, dpi_scale, "renderer.resize failed on DisplayChanged");
                }
                self.dispatch_state_event(AppEvent::DisplayChanged { dpi_scale });
                if self.state.phase() != NotchPhase::Hidden {
                    let outline = NotchOutline::from_progress(
                        self.canvas_w,
                        self.state.expand_progress(),
                        self.scale,
                    );
                    self.window.apply_outline_region(&outline);
                    self.dirty = true;
                }
            }
            other => {
                if matches!(
                    other,
                    AppEvent::PointerLeave | AppEvent::OutsideClick | AppEvent::DragEnter
                ) {
                    self.pointer.clear();
                    self.clear_hover(true);
                }
                self.dispatch_state_event(other);
            }
        }
    }

    fn dispatch_state_event(&mut self, event: AppEvent) {
        let prev_phase = self.state.phase();
        let prev_tab = self.state.active_tab();
        let prev_progress = self.state.expand_progress();
        let prev_scroll = self.state.shelf_scroll_y;
        let prev_selecting = self.state.is_selecting();
        let prev_drag_hover = self.state.is_drag_hover();
        let prev_shelf_len = self.state.shelf().entries().len();

        let is_media = matches!(event, AppEvent::MediaUpdated(_));
        let is_stats = matches!(event, AppEvent::StatsUpdated(_));
        let is_wheel = matches!(event, AppEvent::MouseWheel { .. });
        let prev_media = is_media.then(|| self.state.media().clone());
        let prev_stats = is_stats.then(|| self.state.stats().clone());
        let force_dirty = matches!(
            event,
            AppEvent::ToggleShelfItemSelect(_) | AppEvent::RemoveShelfItem(_)
        );

        let now_ms = self.now_ms();
        let actions = self.state.handle_event(event, now_ms);
        if is_wheel {
            self.state.shelf_scroll_y =
                clamp_shelf_scroll(self.state.shelf_scroll_y, self.last_shelf_max_scroll);
        }

        let phase_changed = self.state.phase() != prev_phase;
        let visual_changed = phase_changed
            || self.state.active_tab() != prev_tab
            || (self.state.expand_progress() - prev_progress).abs() > f32::EPSILON
            || (self.state.shelf_scroll_y - prev_scroll).abs() > f32::EPSILON
            || self.state.is_selecting() != prev_selecting
            || self.state.is_drag_hover() != prev_drag_hover
            || self.state.shelf().entries().len() != prev_shelf_len
            || force_dirty
            || prev_media
                .as_ref()
                .is_some_and(|prev| prev != self.state.media())
            || prev_stats
                .as_ref()
                .is_some_and(|prev| prev != self.state.stats());

        if self.state.phase() == NotchPhase::Hidden {
            self.pointer.clear();
            self.clear_hover(false);
        } else {
            if phase_changed && self.state.phase() == NotchPhase::Compact {
                self.needs_idle_trim = true;
            }
            if visual_changed {
                self.dirty = true;
            }
        }

        self.execute_actions(actions);
    }

    fn execute_actions(&mut self, actions: Vec<UiAction>) {
        for action in actions {
            match action {
                UiAction::LoadShelfIcons(paths) => {
                    self.icon_worker.request_icons(paths);
                }
                UiAction::StartDragOut(paths) => {
                    self.window.set_raw_input_enabled(false);
                    self.drop_target.set_in_drag_out(true);
                    let drag_guard = DragOutFlagGuard(self.drop_target);
                    if let Err(err) = start_file_drag_out(&paths) {
                        tracing::warn!(?err, "start_file_drag_out failed");
                    }
                    drop(drag_guard);
                    self.window
                        .set_raw_input_enabled(self.state.raw_input_should_be_active());
                    self.clear_hover(true);
                    self.dirty = true;
                }
                UiAction::SendMediaCommand(cmd) => {
                    self.media_worker.send_command(cmd);
                }
                UiAction::ToggleRawInput(enabled) => {
                    self.window.set_raw_input_enabled(enabled);
                }
                UiAction::SetWindowVisible(visible) => {
                    if visible {
                        self.pending_show = true;
                        self.dirty = true;
                    } else {
                        self.pending_show = false;
                        self.window.set_frame_timer(false);
                        self.window.set_visible(false);
                        self.dirty = false;
                    }
                }
                UiAction::SetStatsActive(active) => {
                    self.stats_active.store(active, Ordering::Release);
                    if active {
                        self.system_worker.wake_stats();
                    }
                }
                UiAction::PersistShelf => {
                    if let Err(err) = self.state.shelf().save_atomic() {
                        tracing::warn!(?err, "failed to persist shelf.json");
                    }
                }
                UiAction::OpenConfig => {
                    open_config_in_shell(self.config_path);
                }
                UiAction::ToggleAutostart => {
                    let next = !is_autostart_enabled();
                    if let Err(err) = set_autostart_enabled(next) {
                        tracing::warn!(enabled = next, ?err, "failed to toggle Windows autostart");
                    }
                }
                UiAction::Exit => {
                    self.should_quit = true;
                    unsafe { PostQuitMessage(0) };
                    break;
                }
            }
        }
    }

    fn sync_frame(&mut self) {
        self.window
            .set_frame_timer(self.state.needs_animation_tick());
        if self.state.phase() == NotchPhase::Hidden {
            self.dirty = false;
            return;
        }
        if self.dirty {
            let outline = NotchOutline::from_progress(
                self.canvas_w,
                self.state.expand_progress(),
                self.scale,
            );
            self.last_layout = compute_layout(self.state, &outline, self.scale);
            if self.state.phase() == NotchPhase::Expanded
                && self.state.active_tab() == ActiveTab::Shelf
                && self.last_layout.body_clip.w > 0.0
                && self.last_layout.body_clip.h > 0.0
            {
                self.last_shelf_max_scroll =
                    (self.last_layout.shelf_content_height - self.last_layout.body_clip.h).max(0.0);
                self.state.shelf_scroll_y =
                    clamp_shelf_scroll(self.state.shelf_scroll_y, self.last_shelf_max_scroll);
            }
            self.window.apply_outline_region(&outline);
            if let Err(err) = self
                .renderer
                .render(self.state, &outline, &self.last_layout)
            {
                tracing::warn!(?err, "renderer.render failed");
            }
            self.dirty = false;
        }
        if self.pending_show {
            self.window.set_visible(true);
            self.pending_show = false;
        }
        let is_compact_idle =
            self.state.phase() == NotchPhase::Compact && !self.state.needs_animation_tick();
        if self.needs_idle_trim && is_compact_idle {
            let now_ms = self.now_ms();
            if should_trim_working_set(self.last_trim_ms, now_ms, is_compact_idle) {
                trim_idle_working_set();
                self.last_trim_ms = Some(now_ms);
                self.needs_idle_trim = false;
            }
        }
    }
}

fn run() -> Result<()> {
    // Drop order (LIFO) is critical:
    // workers -> drop_target -> tray -> renderer -> window -> ole_guard -> instance_guard.
    let Some(_instance_guard) = SingleInstanceGuard::acquire() else {
        return Ok(());
    };

    let app_data_dir = default_app_data_dir();
    let config_path = app_data_dir.join("config.toml");
    let config_outcome = load_config_from_path(&config_path);
    init_debug_logging(config_outcome.config.debug_log);
    if let Some(warning) = config_outcome.parse_warning {
        tracing::warn!("{warning}");
    }

    let shelf_path = app_data_dir.join("shelf.json");
    let (shelf_store, shelf_warning) = ShelfStore::load_and_prune(&shelf_path);
    if let Some(warning) = shelf_warning {
        tracing::warn!("{warning}");
    }

    let scale = config_outcome.config.scale;
    let hide_in_fullscreen = Arc::new(AtomicBool::new(config_outcome.config.hide_in_fullscreen));
    let stats_active = Arc::new(AtomicBool::new(false));
    let mut state = NotchState::new(config_outcome.config, shelf_store);

    let _ole_guard = OleGuard::init()?;

    let (tx, rx) = mpsc::channel::<AppEvent>();
    let canvas_w = Theme::MAX_CANVAS_W * scale;
    let canvas_h = Theme::MAX_CANVAS_H * scale;
    let window = OverlayWindow::create(tx.clone(), canvas_w, canvas_h)?;
    let (w_px, h_px) = window.size_px();
    let mut renderer = Renderer::new(window.hwnd(), w_px, h_px, window.dpi_scale())?;
    let tray = TrayIcon::create(window.hwnd())?;
    let drop_target = register_drop_target(window.hwnd(), tx.clone())?;

    let icon_worker = IconWorker::spawn(window.hwnd(), tx.clone());
    let media_worker = MediaWorker::spawn(window.hwnd(), tx.clone());
    let system_worker = SystemWorker::spawn(
        window.hwnd(),
        tx,
        Arc::clone(&stats_active),
        hide_in_fullscreen,
    );

    let mut ctx = AppContext {
        config_path: &config_path,
        start_instant: Instant::now(),
        canvas_w,
        scale,
        state: &mut state,
        window: &window,
        renderer: &mut renderer,
        tray: &tray,
        drop_target: &drop_target,
        icon_worker: &icon_worker,
        media_worker: &media_worker,
        system_worker: &system_worker,
        stats_active: &stats_active,
        last_layout: LayoutSnapshot::default(),
        last_shelf_max_scroll: 0.0,
        hovered: None,
        pointer: PointerTracker::default(),
        last_trim_ms: None,
        needs_idle_trim: true,
        dirty: true,
        pending_show: true,
        should_quit: false,
    };

    ctx.dispatch_state_event(AppEvent::DisplayChanged {
        dpi_scale: window.dpi_scale(),
    });
    ctx.drain_events(&rx);
    ctx.sync_frame();

    let mut msg = MSG::default();
    loop {
        let status = unsafe { GetMessageW(&mut msg, None, 0, 0) };
        if status.0 <= 0 {
            break;
        }
        unsafe {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        ctx.drain_events(&rx);
        if ctx.should_quit {
            break;
        }
        ctx.sync_frame();
    }

    Ok(())
}

fn main() -> ExitCode {
    if let Err(err) = run() {
        tracing::error!(?err, "rust-notch exited with error");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_threshold_requires_6_dip_displacement_and_guards_non_finite() {
        assert!(!is_drag_threshold_exceeded((10.0, 10.0), (15.9, 10.0)));
        assert!(is_drag_threshold_exceeded((10.0, 10.0), (16.0, 10.0)));
        assert!(is_drag_threshold_exceeded((0.0, 0.0), (4.5, 4.5))); // hypot ~= 6.36
        assert!(!is_drag_threshold_exceeded((0.0, 0.0), (f32::NAN, 100.0)));
        assert!(!is_drag_threshold_exceeded(
            (0.0, 0.0),
            (f32::INFINITY, 0.0)
        ));
    }

    #[test]
    fn click_target_mapping_covers_all_targets_and_select_mode() {
        assert_eq!(
            map_click_target_to_event(HitTarget::CompactPill, false),
            Some(AppEvent::ClickExpand)
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::TabShelf, false),
            Some(AppEvent::SelectTab(ActiveTab::Shelf))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::TabMusic, false),
            Some(AppEvent::SelectTab(ActiveTab::Music))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::TabStats, false),
            Some(AppEvent::SelectTab(ActiveTab::Stats))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::ShelfSelect, false),
            Some(AppEvent::ToggleSelectMode)
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::ShelfClear, false),
            Some(AppEvent::ClearShelf)
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::ShelfCardRemove(2), false),
            Some(AppEvent::RemoveShelfItem(2))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::ShelfCard(3), false),
            None
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::ShelfCard(3), true),
            Some(AppEvent::ToggleShelfItemSelect(3))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::MediaPrev, false),
            Some(AppEvent::MediaControl(MediaCommand::Previous))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::MediaPlayPause, false),
            Some(AppEvent::MediaControl(MediaCommand::TogglePlayPause))
        );
        assert_eq!(
            map_click_target_to_event(HitTarget::MediaNext, false),
            Some(AppEvent::MediaControl(MediaCommand::Next))
        );
    }

    #[test]
    fn tray_message_classifier_handles_menu_toggle_and_ignored_messages() {
        assert_eq!(
            classify_tray_message(WM_RBUTTONUP_MSG),
            Some(TrayMessageAction::ShowMenu)
        );
        assert_eq!(
            classify_tray_message(WM_CONTEXTMENU_MSG),
            Some(TrayMessageAction::ShowMenu)
        );
        assert_eq!(
            classify_tray_message(0x0001_0205),
            Some(TrayMessageAction::ShowMenu)
        );
        assert_eq!(
            classify_tray_message(WM_LBUTTONUP_MSG),
            Some(TrayMessageAction::ToggleVisible)
        );
        assert_eq!(classify_tray_message(WM_LBUTTONDBLCLK_MSG), None);
        assert_eq!(classify_tray_message(0x0200), None); // WM_MOUSEMOVE
    }

    #[test]
    fn superseded_thumbnail_key_returns_old_only_when_replaced_or_cleared() {
        assert_eq!(
            superseded_thumbnail_key(Some("media:thumb:1"), Some("media:thumb:2")),
            Some("media:thumb:1".to_string())
        );
        assert_eq!(
            superseded_thumbnail_key(Some("media:thumb:1"), None),
            Some("media:thumb:1".to_string())
        );
        assert_eq!(
            superseded_thumbnail_key(Some("media:thumb:1"), Some("media:thumb:1")),
            None
        );
        assert_eq!(superseded_thumbnail_key(None, Some("media:thumb:1")), None);
        assert_eq!(superseded_thumbnail_key(None, None), None);
    }

    #[test]
    fn pointer_tracker_distinguishes_click_cancel_and_shelf_card_drag() {
        let mut tracker = PointerTracker::default();

        // Matching down/up yields click.
        tracker.on_down(Some(HitTarget::TabMusic), (50.0, 20.0));
        assert_eq!(tracker.on_move((80.0, 20.0)), None);
        assert_eq!(
            tracker.on_up(Some(HitTarget::TabMusic)),
            Some(HitTarget::TabMusic)
        );

        // Sliding onto a different target cancels the click.
        tracker.on_down(Some(HitTarget::TabMusic), (50.0, 20.0));
        assert_eq!(tracker.on_up(Some(HitTarget::TabStats)), None);

        // ShelfCard dragged >= 6 DIPs triggers drag-out and consumes the active press.
        tracker.on_down(Some(HitTarget::ShelfCard(1)), (100.0, 100.0));
        assert_eq!(tracker.on_move((104.0, 100.0)), None);
        assert_eq!(tracker.on_move((106.0, 100.0)), Some(1));
        assert_eq!(tracker.on_move((120.0, 100.0)), None);
        assert_eq!(tracker.on_up(Some(HitTarget::ShelfCard(1))), None);
    }

    #[test]
    fn working_set_trim_throttles_to_30s_and_requires_compact_idle() {
        assert!(!should_trim_working_set(None, 0, false));
        assert!(should_trim_working_set(None, 0, true));
        assert!(!should_trim_working_set(Some(1_000), 29_999, true));
        assert!(!should_trim_working_set(Some(1_000), 30_999, true));
        assert!(should_trim_working_set(Some(1_000), 31_000, true));
        assert!(!should_trim_working_set(Some(1_000), 60_000, false));
    }
}
