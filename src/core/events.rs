use std::path::PathBuf;

use super::state::{ActiveTab, MediaState, StatsState};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaCommand {
    TogglePlayPause,
    Next,
    Previous,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ToggleVisible,
    ToggleAutostart,
    OpenConfig,
    Exit,
}

#[derive(Debug, Clone, PartialEq)]
pub enum AppEvent {
    PointerEnter,
    PointerMove {
        x_dip: f32,
        y_dip: f32,
    },
    PointerLeave,
    PointerDown {
        x_dip: f32,
        y_dip: f32,
    },
    PointerUp {
        x_dip: f32,
        y_dip: f32,
    },
    MouseWheel {
        delta_y: f32,
    },
    OutsideClick,
    DragEnter,
    DragLeave,
    FilesDropped(Vec<PathBuf>),
    IconLoaded {
        path: PathBuf,
        width: u32,
        height: u32,
        bgra: Vec<u8>,
    },
    MediaUpdated(MediaState),
    StatsUpdated(StatsState),
    FullscreenChanged(bool),
    DisplayChanged {
        dpi_scale: f32,
    },
    TrayMessage(usize),
    TrayCommand(TrayCommand),
    SelectTab(ActiveTab),
    ClickExpand,
    ToggleSelectMode,
    ClearShelf,
    RemoveShelfItem(usize),
    ToggleShelfItemSelect(usize),
    StartDragShelfItem(usize),
    MediaControl(MediaCommand),
    Tick,
}

#[derive(Debug, Clone, PartialEq)]
pub enum UiAction {
    LoadShelfIcons(Vec<PathBuf>),
    StartDragOut(Vec<PathBuf>),
    SendMediaCommand(MediaCommand),
    ToggleRawInput(bool),
    SetWindowVisible(bool),
    SetStatsActive(bool),
    PersistShelf,
    OpenConfig,
    ToggleAutostart,
    Exit,
}
