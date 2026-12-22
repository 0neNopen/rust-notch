use std::cell::Cell;
use std::ffi::c_void;
use std::mem::size_of;
use std::sync::mpsc::Sender;

use windows::core::{w, Error, Result, PCWSTR};
use windows::Win32::Foundation::{
    CloseHandle, GetLastError, ERROR_ALREADY_EXISTS, ERROR_CLASS_ALREADY_EXISTS, HANDLE, HINSTANCE,
    HWND, LPARAM, LRESULT, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{
    CreateRectRgn, DeleteObject, GetMonitorInfoW, MonitorFromPoint, SetWindowRgn, MONITORINFO,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{
    GetDpiForMonitor, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
    MDT_EFFECTIVE_DPI,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{TrackMouseEvent, TME_LEAVE, TRACKMOUSEEVENT};
use windows::Win32::UI::Input::{
    GetRawInputData, RegisterRawInputDevices, HRAWINPUT, RAWINPUT, RAWINPUTDEVICE, RAWINPUTHEADER,
    RIDEV_INPUTSINK, RIDEV_REMOVE, RID_INPUT, RIM_TYPEMOUSE,
};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, GetCursorPos, GetSystemMetrics,
    GetWindowLongPtrW, IsWindow, KillTimer, LoadCursorW, PostMessageW, RegisterClassExW, SetTimer,
    SetWindowLongPtrW, SetWindowPos, ShowWindow, CREATESTRUCTW, GWLP_USERDATA, IDC_ARROW,
    MA_NOACTIVATE, RI_MOUSE_LEFT_BUTTON_DOWN, RI_MOUSE_RIGHT_BUTTON_DOWN, SM_CXSCREEN, SM_CYSCREEN,
    SWP_NOACTIVATE, SWP_NOZORDER, SW_HIDE, SW_SHOWNOACTIVATE, WHEEL_DELTA, WM_APP, WM_CLOSE,
    WM_DISPLAYCHANGE, WM_DPICHANGED, WM_INPUT, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_NCCREATE, WM_NCDESTROY, WM_TIMER, WNDCLASSEXW,
    WS_EX_NOACTIVATE, WS_EX_NOREDIRECTIONBITMAP, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::core::events::{AppEvent, TrayCommand};
use crate::ui::geometry::NotchOutline;

/// Custom message posted to wake `GetMessageW` when cross-thread events arrive.
pub const WM_APP_WAKE: u32 = WM_APP + 1;
/// Custom message delivered by the system tray icon (`NOTIFYICONDATAW::uCallbackMessage`).
pub const WM_APP_TRAY: u32 = WM_APP + 2;

const DEFAULT_DPI: u32 = 96;
const FRAME_TIMER_ID: usize = 1;
const FRAME_INTERVAL_MS: u32 = 16;
const WHEEL_SCROLL_STEP_DIP: f32 = 36.0;

// HID Generic Desktop Mouse usage identifiers for RegisterRawInputDevices.
const HID_USAGE_PAGE_GENERIC: u16 = 0x01;
const HID_USAGE_GENERIC_MOUSE: u16 = 0x02;

const WINDOW_CLASS_NAME: PCWSTR = w!("RustNotchOverlayWindow");
const WINDOW_TITLE: PCWSTR = w!("rust-notch");
const SINGLE_INSTANCE_MUTEX_NAME: PCWSTR = w!("Local\\RustNotchSingleInstance");

/// Physical-pixel geometry and effective DPI of the primary monitor.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PrimaryMonitorInfo {
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub dpi: u32,
}

impl PrimaryMonitorInfo {
    /// Returns the DPI scale factor (`dpi / 96.0`), falling back to `1.0` when `dpi == 0`.
    pub fn dpi_scale(self) -> f32 {
        if self.dpi == 0 {
            1.0
        } else {
            self.dpi as f32 / DEFAULT_DPI as f32
        }
    }
}

/// Computes `(x, y, width, height)` in physical pixels for the top-edge centered overlay window.
pub fn compute_overlay_window_rect(
    mon: PrimaryMonitorInfo,
    max_w_dip: f32,
    max_h_dip: f32,
) -> (i32, i32, i32, i32) {
    let scale = mon.dpi_scale();
    let safe_w = if max_w_dip.is_finite() {
        max_w_dip.max(0.0)
    } else {
        0.0
    };
    let safe_h = if max_h_dip.is_finite() {
        max_h_dip.max(0.0)
    } else {
        0.0
    };
    let w = (safe_w * scale).round().max(0.0) as i32;
    let h = (safe_h * scale).round().max(0.0) as i32;
    let x = mon.left + (mon.width - w) / 2;
    let y = mon.top;
    (x, y, w, h)
}

/// Returns whether a screen-space point falls inside the window-local half-open notch region
/// `[left, right) x [top, bottom)`, matching Win32 `CreateRectRgn` hit-test semantics.
pub fn is_screen_point_inside_notch(
    screen_pt: (i32, i32),
    win_origin: (i32, i32),
    region_px: (i32, i32, i32, i32),
) -> bool {
    let local_x = i64::from(screen_pt.0) - i64::from(win_origin.0);
    let local_y = i64::from(screen_pt.1) - i64::from(win_origin.1);
    let (l, t, r, b) = region_px;
    local_x >= i64::from(l)
        && local_x < i64::from(r)
        && local_y >= i64::from(t)
        && local_y < i64::from(b)
}

fn extract_lparam_client_px(lparam: LPARAM) -> (f32, f32) {
    let x = (lparam.0 & 0xFFFF) as u16 as i16 as f32;
    let y = ((lparam.0 >> 16) & 0xFFFF) as u16 as i16 as f32;
    (x, y)
}

fn client_pos_dip(state: &WindowState, lparam: LPARAM) -> (f32, f32) {
    let (x_px, y_px) = extract_lparam_client_px(lparam);
    let dpi = state.dpi_scale.get();
    let safe_dpi = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        1.0
    };
    (x_px / safe_dpi, y_px / safe_dpi)
}

fn wheel_delta_to_dip(wparam: WPARAM) -> f32 {
    let raw_delta = ((wparam.0 >> 16) & 0xFFFF) as u16 as i16;
    (raw_delta as f32 / WHEEL_DELTA as f32) * WHEEL_SCROLL_STEP_DIP
}

/// RAII guard that releases the process single-instance named mutex when dropped.
pub struct SingleInstanceGuard(HANDLE);

impl SingleInstanceGuard {
    /// Acquires `Local\RustNotchSingleInstance`, returning `None` if another instance holds it.
    pub fn acquire() -> Option<Self> {
        acquire_single_instance_mutex().map(Self)
    }

    pub fn raw_handle(&self) -> HANDLE {
        self.0
    }
}

impl Drop for SingleInstanceGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

/// Acquires the named local mutex `Local\RustNotchSingleInstance`.
/// Returns `None` if another instance already holds it or mutex creation fails.
pub fn acquire_single_instance_mutex() -> Option<HANDLE> {
    acquire_named_mutex(SINGLE_INSTANCE_MUTEX_NAME)
}

fn acquire_named_mutex(name: PCWSTR) -> Option<HANDLE> {
    let handle = unsafe { CreateMutexW(None, false, name) }.ok()?;
    let last_err = unsafe { GetLastError() };
    if handle.is_invalid() || last_err == ERROR_ALREADY_EXISTS {
        if !handle.is_invalid() {
            unsafe {
                let _ = CloseHandle(handle);
            }
        }
        return None;
    }
    Some(handle)
}

struct WindowState {
    tx: Sender<AppEvent>,
    max_w_dip: f32,
    max_h_dip: f32,
    origin_px: Cell<(i32, i32)>,
    size_px: Cell<(u32, u32)>,
    dpi_scale: Cell<f32>,
    last_region_px: Cell<Option<(i32, i32, i32, i32)>>,
    tracking_mouse: Cell<bool>,
    raw_input_enabled: Cell<bool>,
    timer_active: Cell<bool>,
    in_display_change: Cell<bool>,
}

struct ResetDisplayChangeGuard {
    hwnd: HWND,
}

impl Drop for ResetDisplayChangeGuard {
    fn drop(&mut self) {
        if unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } as *const WindowState;
            if !ptr.is_null() {
                unsafe { &*ptr }.in_display_change.set(false);
            }
        }
    }
}

struct CreateContext {
    state: Option<Box<WindowState>>,
}

/// Topmost, non-activating, DirectComposition-ready Win32 overlay window.
pub struct OverlayWindow {
    hwnd: HWND,
}

impl OverlayWindow {
    /// Enables per-monitor DPI v2 awareness, registers the overlay window class,
    /// and creates the hidden overlay window anchored at the top center of the primary monitor.
    pub fn create(tx: Sender<AppEvent>, max_w_dip: f32, max_h_dip: f32) -> Result<Self> {
        enable_per_monitor_dpi_v2();

        let hmodule = unsafe { GetModuleHandleW(None)? };
        let hinstance = HINSTANCE(hmodule.0);
        register_window_class(hinstance)?;

        let mon = query_primary_monitor();
        let (x, y, w, h) = compute_overlay_window_rect(mon, max_w_dip, max_h_dip);
        let dpi_scale = mon.dpi_scale();

        let mut create_ctx = CreateContext {
            state: Some(Box::new(WindowState {
                tx,
                max_w_dip,
                max_h_dip,
                origin_px: Cell::new((x, y)),
                size_px: Cell::new((w.max(0) as u32, h.max(0) as u32)),
                dpi_scale: Cell::new(dpi_scale),
                last_region_px: Cell::new(None),
                tracking_mouse: Cell::new(false),
                raw_input_enabled: Cell::new(false),
                timer_active: Cell::new(false),
                in_display_change: Cell::new(false),
            })),
        };

        let ex_style =
            WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP;
        let hwnd = unsafe {
            CreateWindowExW(
                ex_style,
                WINDOW_CLASS_NAME,
                WINDOW_TITLE,
                WS_POPUP,
                x,
                y,
                w,
                h,
                None,
                None,
                Some(hinstance),
                Some((&mut create_ctx as *mut CreateContext).cast::<c_void>()),
            )?
        };

        if unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } == 0 {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            return Err(Error::from_hresult(windows::core::HRESULT(
                0x8000_4005u32 as i32,
            )));
        }

        Ok(Self { hwnd })
    }

    pub fn hwnd(&self) -> HWND {
        self.hwnd
    }

    pub fn dpi_scale(&self) -> f32 {
        self.try_state().map(|s| s.dpi_scale.get()).unwrap_or(1.0)
    }

    pub fn origin_px(&self) -> (i32, i32) {
        self.try_state()
            .map(|s| s.origin_px.get())
            .unwrap_or((0, 0))
    }

    pub fn size_px(&self) -> (u32, u32) {
        self.try_state().map(|s| s.size_px.get()).unwrap_or((0, 0))
    }

    /// Applies a tight rectangular click-through window region in physical client pixels.
    /// Redundant calls with an unchanged `(left, top, right, bottom)` rect are skipped.
    pub fn apply_region(&self, rect_px: (i32, i32, i32, i32)) {
        let Some(state) = self.try_state() else {
            return;
        };
        if state.last_region_px.get() == Some(rect_px) {
            return;
        }
        let (l, t, r, b) = rect_px;
        let hrgn = unsafe { CreateRectRgn(l, t, r, b) };
        if hrgn.0.is_null() {
            return;
        }
        // Windows takes ownership of `hrgn` only when `SetWindowRgn` returns non-zero.
        let result = unsafe { SetWindowRgn(self.hwnd, Some(hrgn), false) };
        if result == 0 {
            unsafe {
                let _ = DeleteObject(hrgn.into());
            }
            return;
        }
        if let Some(state) = self.try_state() {
            state.last_region_px.set(Some(rect_px));
        }
    }

    /// Applies the outer pixel bounds of a `NotchOutline` at the window's current DPI scale.
    pub fn apply_outline_region(&self, outline: &NotchOutline) {
        self.apply_region(outline.outer_bounds_px(self.dpi_scale()));
    }

    /// Shows the overlay without stealing focus (`SW_SHOWNOACTIVATE`) or hides it (`SW_HIDE`).
    pub fn set_visible(&self, visible: bool) {
        if self.hwnd.0.is_null() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            return;
        }
        let cmd = if visible { SW_SHOWNOACTIVATE } else { SW_HIDE };
        unsafe {
            let _ = ShowWindow(self.hwnd, cmd);
        }
        if !visible {
            if let Some(state) = self.try_state() {
                state.tracking_mouse.set(false);
            }
        }
    }

    /// Registers or unregisters background mouse Raw Input (`RIDEV_INPUTSINK`) for outside-click
    /// detection. Redundant calls matching the current registration state are skipped.
    pub fn set_raw_input_enabled(&self, enabled: bool) {
        let Some(state) = self.try_state() else {
            return;
        };
        if state.raw_input_enabled.get() == enabled {
            return;
        }
        let device = if enabled {
            RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_GENERIC_MOUSE,
                dwFlags: RIDEV_INPUTSINK,
                hwndTarget: self.hwnd,
            }
        } else {
            RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_GENERIC_MOUSE,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            }
        };

        match unsafe { RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32) } {
            Ok(()) => {
                if let Some(state) = self.try_state() {
                    state.raw_input_enabled.set(enabled);
                }
            }
            Err(err) => {
                tracing::warn!(enabled, ?err, "RegisterRawInputDevices failed");
            }
        }
    }

    /// Starts the 16ms animation frame timer when `active` is `true`, or stops it when `false`.
    /// Redundant calls matching the current timer state are skipped.
    pub fn set_frame_timer(&self, active: bool) {
        let Some(state) = self.try_state() else {
            return;
        };
        if state.timer_active.get() == active {
            return;
        }
        if active {
            let id = unsafe { SetTimer(Some(self.hwnd), FRAME_TIMER_ID, FRAME_INTERVAL_MS, None) };
            if id != 0 {
                if let Some(state) = self.try_state() {
                    state.timer_active.set(true);
                }
            }
        } else {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), FRAME_TIMER_ID);
            }
            if let Some(state) = self.try_state() {
                state.timer_active.set(false);
            }
        }
    }

    /// Posts `WM_APP_WAKE` to wake the thread's `GetMessageW` loop after cross-thread updates.
    pub fn post_wake(&self) {
        if self.hwnd.0.is_null() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            return;
        }
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }

    fn try_state(&self) -> Option<&WindowState> {
        if self.hwnd.0.is_null() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            return None;
        }
        let ptr = unsafe { GetWindowLongPtrW(self.hwnd, GWLP_USERDATA) } as *const WindowState;
        if ptr.is_null() {
            None
        } else {
            Some(unsafe { &*ptr })
        }
    }
}

impl Drop for OverlayWindow {
    fn drop(&mut self) {
        let Some((raw_active, timer_active)) = self
            .try_state()
            .map(|state| (state.raw_input_enabled.get(), state.timer_active.get()))
        else {
            return;
        };
        if raw_active {
            let device = RAWINPUTDEVICE {
                usUsagePage: HID_USAGE_PAGE_GENERIC,
                usUsage: HID_USAGE_GENERIC_MOUSE,
                dwFlags: RIDEV_REMOVE,
                hwndTarget: HWND::default(),
            };
            unsafe {
                let _ = RegisterRawInputDevices(&[device], size_of::<RAWINPUTDEVICE>() as u32);
            }
        }
        if timer_active {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), FRAME_TIMER_ID);
            }
        }
        // `DestroyWindow` synchronously dispatches `WM_NCDESTROY`, freeing `Box<WindowState>`.
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

fn enable_per_monitor_dpi_v2() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

fn register_window_class(hinstance: HINSTANCE) -> Result<()> {
    let cursor = unsafe { LoadCursorW(None, IDC_ARROW) }.unwrap_or_default();
    let wc = WNDCLASSEXW {
        cbSize: size_of::<WNDCLASSEXW>() as u32,
        lpfnWndProc: Some(wnd_proc),
        hInstance: hinstance,
        hCursor: cursor,
        lpszClassName: WINDOW_CLASS_NAME,
        ..Default::default()
    };
    let atom = unsafe { RegisterClassExW(&wc) };
    if atom == 0 {
        let err = unsafe { GetLastError() };
        if err != ERROR_CLASS_ALREADY_EXISTS {
            return Err(Error::from(err));
        }
    }
    Ok(())
}

fn query_primary_monitor() -> PrimaryMonitorInfo {
    let hmon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let has_info = unsafe { GetMonitorInfoW(hmon, &mut mi) }.as_bool();
    let (left, top, width, height) = if has_info {
        (
            mi.rcMonitor.left,
            mi.rcMonitor.top,
            mi.rcMonitor.right - mi.rcMonitor.left,
            mi.rcMonitor.bottom - mi.rcMonitor.top,
        )
    } else {
        let w = unsafe { GetSystemMetrics(SM_CXSCREEN) };
        let h = unsafe { GetSystemMetrics(SM_CYSCREEN) };
        (0, 0, w, h)
    };

    let mut dpi_x: u32 = DEFAULT_DPI;
    let mut dpi_y: u32 = DEFAULT_DPI;
    let dpi = if unsafe { GetDpiForMonitor(hmon, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) }
        .is_ok()
        && dpi_x > 0
    {
        dpi_x
    } else {
        DEFAULT_DPI
    };

    PrimaryMonitorInfo {
        left,
        top,
        width,
        height,
        dpi,
    }
}

fn handle_raw_input(state: &WindowState, lparam: LPARAM) {
    if !state.raw_input_enabled.get() {
        return;
    }
    let hraw = HRAWINPUT(lparam.0 as *mut c_void);
    let header_size = size_of::<RAWINPUTHEADER>() as u32;
    let mut required_size: u32 = 0;
    let query = unsafe { GetRawInputData(hraw, RID_INPUT, None, &mut required_size, header_size) };
    if query != 0
        || (required_size as usize) < size_of::<RAWINPUTHEADER>()
        || (required_size as usize) > size_of::<RAWINPUT>()
    {
        return;
    }

    let mut raw = RAWINPUT::default();
    let mut buffer_size = size_of::<RAWINPUT>() as u32;
    let written = unsafe {
        GetRawInputData(
            hraw,
            RID_INPUT,
            Some((&mut raw as *mut RAWINPUT).cast::<c_void>()),
            &mut buffer_size,
            header_size,
        )
    };
    if written == u32::MAX
        || (written as usize) < size_of::<RAWINPUTHEADER>()
        || raw.header.dwType != RIM_TYPEMOUSE.0
    {
        return;
    }

    let button_flags = unsafe { raw.data.mouse.Anonymous.Anonymous.usButtonFlags };
    let trigger_mask = (RI_MOUSE_LEFT_BUTTON_DOWN | RI_MOUSE_RIGHT_BUTTON_DOWN) as u16;
    if (button_flags & trigger_mask) == 0 {
        return;
    }

    let mut pt = POINT::default();
    if unsafe { GetCursorPos(&mut pt) }.is_ok() {
        let region = state.last_region_px.get().unwrap_or((0, 0, 0, 0));
        if !is_screen_point_inside_notch((pt.x, pt.y), state.origin_px.get(), region) {
            let _ = state.tx.send(AppEvent::OutsideClick);
        }
    }
}

fn handle_display_change(hwnd: HWND) {
    let state_ptr = unsafe { GetWindowLongPtrW(hwnd, GWLP_USERDATA) } as *const WindowState;
    if state_ptr.is_null() {
        return;
    }

    // Copy/clone everything needed and release `&WindowState` before calling `SetWindowPos`,
    // which may synchronously dispatch nested window messages back into `wnd_proc`.
    let (x, y, w, h, geometry_changed, new_dpi_scale, tx) = {
        let state = unsafe { &*state_ptr };
        if state.in_display_change.get() {
            return;
        }
        let mon = query_primary_monitor();
        let (x, y, w, h) = compute_overlay_window_rect(mon, state.max_w_dip, state.max_h_dip);
        let new_origin = (x, y);
        let new_size = (w.max(0) as u32, h.max(0) as u32);
        let new_dpi_scale = mon.dpi_scale();
        let geometry_changed =
            state.origin_px.get() != new_origin || state.size_px.get() != new_size;
        let dpi_changed = (state.dpi_scale.get() - new_dpi_scale).abs() > f32::EPSILON;
        if !geometry_changed && !dpi_changed {
            return;
        }
        state.in_display_change.set(true);
        state.origin_px.set(new_origin);
        state.size_px.set(new_size);
        state.dpi_scale.set(new_dpi_scale);
        (
            x,
            y,
            w,
            h,
            geometry_changed,
            new_dpi_scale,
            state.tx.clone(),
        )
    };

    let _reset_guard = ResetDisplayChangeGuard { hwnd };
    if geometry_changed {
        unsafe {
            let _ = SetWindowPos(hwnd, None, x, y, w, h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
    }
    let _ = tx.send(AppEvent::DisplayChanged {
        dpi_scale: new_dpi_scale,
    });
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_NCCREATE {
        let cs = lparam.0 as *const CREATESTRUCTW;
        if !cs.is_null() {
            let ctx_ptr = (*cs).lpCreateParams as *mut CreateContext;
            if !ctx_ptr.is_null() {
                if let Some(state) = (*ctx_ptr).state.take() {
                    SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);
                }
            }
        }
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }

    if msg == WM_NCDESTROY {
        let ptr = SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
        if ptr != 0 {
            drop(Box::from_raw(ptr as *mut WindowState));
        }
        return LRESULT(0);
    }

    if msg == WM_DPICHANGED || msg == WM_DISPLAYCHANGE {
        handle_display_change(hwnd);
        return LRESULT(0);
    }

    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const WindowState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let state = &*state_ptr;

    match msg {
        WM_CLOSE => {
            // Keep `OverlayWindow::drop` as the sole owner of `DestroyWindow`.
            let _ = state.tx.send(AppEvent::TrayCommand(TrayCommand::Exit));
            LRESULT(0)
        }
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        WM_MOUSEMOVE => {
            if !state.tracking_mouse.get() {
                let mut tme = TRACKMOUSEEVENT {
                    cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
                    dwFlags: TME_LEAVE,
                    hwndTrack: hwnd,
                    dwHoverTime: 0,
                };
                if TrackMouseEvent(&mut tme).is_ok() {
                    state.tracking_mouse.set(true);
                }
                let _ = state.tx.send(AppEvent::PointerEnter);
            }
            let (x_dip, y_dip) = client_pos_dip(state, lparam);
            let _ = state.tx.send(AppEvent::PointerMove { x_dip, y_dip });
            LRESULT(0)
        }
        WM_MOUSELEAVE => {
            state.tracking_mouse.set(false);
            let _ = state.tx.send(AppEvent::PointerLeave);
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x_dip, y_dip) = client_pos_dip(state, lparam);
            let _ = state.tx.send(AppEvent::PointerDown { x_dip, y_dip });
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x_dip, y_dip) = client_pos_dip(state, lparam);
            let _ = state.tx.send(AppEvent::PointerUp { x_dip, y_dip });
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta_y = wheel_delta_to_dip(wparam);
            let _ = state.tx.send(AppEvent::MouseWheel { delta_y });
            LRESULT(0)
        }
        WM_INPUT => {
            handle_raw_input(state, lparam);
            DefWindowProcW(hwnd, msg, wparam, lparam)
        }
        WM_TIMER if wparam.0 == FRAME_TIMER_ID => {
            let _ = state.tx.send(AppEvent::Tick);
            LRESULT(0)
        }
        WM_APP_TRAY => {
            let _ = state.tx.send(AppEvent::TrayMessage(lparam.0 as usize));
            LRESULT(0)
        }
        WM_APP_WAKE => LRESULT(0),
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;
    use windows::Win32::UI::WindowsAndMessaging::SendMessageW;

    #[test]
    fn overlay_rect_centers_on_primary_monitor_at_top_edge_across_dpi() {
        let mon = PrimaryMonitorInfo {
            left: 0,
            top: 0,
            width: 1920,
            height: 1200,
            dpi: 120,
        }; // 125%
        let (x, y, w, h) = compute_overlay_window_rect(mon, 560.0, 240.0);
        assert_eq!(y, 0);
        assert_eq!(w, 700);
        assert_eq!(h, 300);
        assert_eq!(x, (1920 - 700) / 2);
    }

    #[test]
    fn overlay_rect_respects_nonzero_monitor_origin_and_zero_dpi_fallback() {
        let mon = PrimaryMonitorInfo {
            left: -1920,
            top: 100,
            width: 1920,
            height: 1080,
            dpi: 0,
        };
        let (x, y, w, h) = compute_overlay_window_rect(mon, 560.0, 240.0);
        assert_eq!(y, 100);
        assert_eq!(w, 560);
        assert_eq!(h, 240);
        assert_eq!(x, -1920 + (1920 - 560) / 2);

        let (x2, y2, w2, h2) = compute_overlay_window_rect(mon, f32::NAN, -10.0);
        assert_eq!((x2, y2, w2, h2), (-1920 + 1920 / 2, 100, 0, 0));
    }

    #[test]
    fn point_inside_region_check_detects_outside_click() {
        assert!(!is_screen_point_inside_notch(
            (100, 500),
            (610, 0),
            (140, 0, 560, 260)
        ));
        assert!(is_screen_point_inside_notch(
            (900, 100),
            (610, 0),
            (140, 0, 560, 260)
        ));
    }

    #[test]
    fn point_inside_region_uses_half_open_bounds_and_handles_empty_regions() {
        let origin = (610, 0);
        let region = (140, 0, 560, 260);
        // Inclusive left/top edge.
        assert!(is_screen_point_inside_notch((610 + 140, 0), origin, region));
        // Exclusive right/bottom edge (matches Win32 CreateRectRgn).
        assert!(!is_screen_point_inside_notch(
            (610 + 560, 100),
            origin,
            region
        ));
        assert!(!is_screen_point_inside_notch(
            (610 + 200, 260),
            origin,
            region
        ));
        // Empty or inverted region never contains any point.
        assert!(!is_screen_point_inside_notch(
            (610 + 200, 100),
            origin,
            (200, 0, 200, 100)
        ));
        assert!(!is_screen_point_inside_notch(
            (610 + 200, 100),
            origin,
            (300, 100, 100, 0)
        ));
    }

    #[test]
    fn lparam_client_coords_sign_extend_and_wheel_delta_scales_to_dips() {
        // (-5, 42) packed as signed 16-bit ints in LPARAM.
        let lp = LPARAM((((-5i16 as u16) as isize) & 0xFFFF) | (((42i16 as u16) as isize) << 16));
        assert_eq!(extract_lparam_client_px(lp), (-5.0, 42.0));

        let wheel_up = WPARAM(((120i16 as u16) as usize) << 16);
        let wheel_down = WPARAM(((-120i16 as u16) as usize) << 16);
        assert_eq!(wheel_delta_to_dip(wheel_up), WHEEL_SCROLL_STEP_DIP);
        assert_eq!(wheel_delta_to_dip(wheel_down), -WHEEL_SCROLL_STEP_DIP);
    }

    #[test]
    fn named_mutex_rejects_duplicate_instance_until_released() {
        let name = w!("Local\\RustNotchWindowTestMutex");
        let first = acquire_named_mutex(name).map(SingleInstanceGuard);
        assert!(first.is_some());
        assert!(acquire_named_mutex(name).is_none());
        drop(first);
        let reacquired = acquire_named_mutex(name).map(SingleInstanceGuard);
        assert!(reacquired.is_some());
    }

    #[test]
    fn overlay_window_lifecycle_region_timer_raw_input_and_drop_succeed() {
        let (tx, _rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, 560.0, 240.0).expect("overlay window creates");
        assert!(!win.hwnd().0.is_null());
        assert!(win.dpi_scale() > 0.0);
        let (w, h) = win.size_px();
        assert!(w > 0 && h > 0);
        let outline = NotchOutline::from_progress(560.0, 0.0, 1.0);
        win.apply_outline_region(&outline);
        // Redundant call should be a safe no-op.
        win.apply_region(outline.outer_bounds_px(win.dpi_scale()));
        win.set_frame_timer(true);
        win.set_frame_timer(true);
        win.set_frame_timer(false);
        win.set_raw_input_enabled(true);
        win.set_raw_input_enabled(true);
        win.set_raw_input_enabled(false);
        win.try_state()
            .expect("window state")
            .tracking_mouse
            .set(true);
        win.set_visible(false);
        assert!(!win.try_state().expect("window state").tracking_mouse.get());
        win.post_wake();
    }

    #[test]
    fn wm_close_preserves_window_and_emits_exit_command() {
        let (tx, rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, 560.0, 240.0).expect("overlay window creates");
        let initial_size = win.size_px();
        let result = unsafe { SendMessageW(win.hwnd(), WM_CLOSE, None, None) };
        assert_eq!(result, LRESULT(0));
        assert!(unsafe { IsWindow(Some(win.hwnd())) }.as_bool());
        assert!(win.dpi_scale() > 0.0);
        assert_eq!(win.size_px(), initial_size);
        win.apply_region((0, 0, 100, 30));
        assert_eq!(
            rx.try_recv().expect("WM_CLOSE emits exit command"),
            AppEvent::TrayCommand(TrayCommand::Exit)
        );
    }

    #[test]
    fn wm_mouseactivate_returns_noactivate_and_wm_app_tray_forwards_event() {
        let (tx, rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, 560.0, 240.0).expect("overlay window creates");
        let activate = unsafe { SendMessageW(win.hwnd(), WM_MOUSEACTIVATE, None, None) };
        assert_eq!(activate, LRESULT(MA_NOACTIVATE as isize));

        let tray_msg = 0x0205usize; // WM_RBUTTONUP
        let res = unsafe {
            SendMessageW(
                win.hwnd(),
                WM_APP_TRAY,
                Some(WPARAM(1)),
                Some(LPARAM(tray_msg as isize)),
            )
        };
        assert_eq!(res, LRESULT(0));
        assert_eq!(
            rx.try_recv().expect("WM_APP_TRAY forwards TrayMessage"),
            AppEvent::TrayMessage(tray_msg)
        );
    }

    #[test]
    fn display_change_with_unchanged_monitor_skips_redundant_event() {
        let (tx, rx) = mpsc::channel();
        let win = OverlayWindow::create(tx, 560.0, 240.0).expect("overlay window creates");
        let res = unsafe { SendMessageW(win.hwnd(), WM_DISPLAYCHANGE, None, None) };
        assert_eq!(res, LRESULT(0));
        assert!(rx.try_recv().is_err());
    }
}
