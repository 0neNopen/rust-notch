use std::ffi::c_void;
use std::mem::size_of;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{FILETIME, HWND, LPARAM, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_EXTENDED_FRAME_BOUNDS};
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromPoint, MonitorFromWindow, MONITORINFO, MONITOR_DEFAULTTONEAREST,
    MONITOR_DEFAULTTOPRIMARY,
};
use windows::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows::Win32::System::SystemInformation::{
    GetLocalTime, GlobalMemoryStatusEx, MEMORYSTATUSEX,
};
use windows::Win32::System::Threading::GetSystemTimes;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::{
    GetClassNameW, GetForegroundWindow, GetWindowLongPtrW, GetWindowRect, IsIconic, IsWindow,
    IsWindowVisible, IsZoomed, PostMessageW, GWL_STYLE, WS_CAPTION,
};

use crate::core::events::AppEvent;
use crate::core::state::StatsState;
use crate::platform::window::WM_APP_WAKE;

const FULLSCREEN_POLL_INTERVAL: Duration = Duration::from_millis(750);
const CLOCK_BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(5);
const CPU_RAM_POLL_INTERVAL: Duration = Duration::from_millis(1500);
const BYTES_PER_GIB: f64 = 1024.0 * 1024.0 * 1024.0;

const DESKTOP_SHELL_CLASSES: &[&str] = &[
    "Progman",
    "WorkerW",
    "Shell_TrayWnd",
    "Shell_SecondaryTrayWnd",
    "DV2ControlHost",
];

const WEEKDAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] = [
    "Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec",
];

/// Computes CPU utilization percentage from consecutive `GetSystemTimes` snapshots.
///
/// Win32 `GetSystemTimes` includes idle time inside `kernel`, so total elapsed CPU time is
/// `(cur_kernel - prev_kernel) + (cur_user - prev_user)` and busy time subtracts the idle delta.
/// Returns `0.0` when elapsed total time is zero or counters move backwards.
pub fn compute_cpu_percent(
    prev_idle: u64,
    prev_kernel: u64,
    prev_user: u64,
    cur_idle: u64,
    cur_kernel: u64,
    cur_user: u64,
) -> f32 {
    let idle_delta = cur_idle.saturating_sub(prev_idle);
    let kernel_delta = cur_kernel.saturating_sub(prev_kernel);
    let user_delta = cur_user.saturating_sub(prev_user);
    let total = kernel_delta.saturating_add(user_delta);
    if total == 0 {
        return 0.0;
    }
    let busy = total.saturating_sub(idle_delta);
    ((busy as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
}

/// Returns whether a foreground window should be treated as covering the primary monitor
/// for fullscreen auto-hide, excluding desktop/shell classes, our own HWND, and hidden windows.
pub fn is_window_fullscreen_candidate(
    class_name: &str,
    win_rect: (i32, i32, i32, i32),
    primary_rect: (i32, i32, i32, i32),
    is_own_hwnd: bool,
    is_visible: bool,
) -> bool {
    if is_own_hwnd || !is_visible || is_desktop_shell_class(class_name) {
        return false;
    }
    let (pl, pt, pr, pb) = primary_rect;
    if pr <= pl || pb <= pt {
        return false;
    }
    let (wl, wt, wr, wb) = win_rect;
    wl <= pl && wt <= pt && wr >= pr && wb >= pb
}

/// Returns whether a foreground window is a maximized desktop window with title-bar chrome
/// (`IsZoomed` + `WS_CAPTION`), which must not trigger fullscreen hide under taskbar auto-hide.
pub fn is_decorated_maximized_window(is_zoomed: bool, style: u32) -> bool {
    is_zoomed && (style & WS_CAPTION.0) == WS_CAPTION.0
}

/// Combines foreground geometry, window chrome, and `QUNS_RUNNING_D3D_FULL_SCREEN` state so
/// ordinary maximized or non-fullscreen captioned windows never hide the primary notch.
pub fn should_hide_for_fullscreen_state(
    rect_covers: bool,
    is_decorated_maximized: bool,
    style: u32,
    quns_d3d_fullscreen: bool,
) -> bool {
    if is_decorated_maximized {
        return false;
    }
    if rect_covers {
        return true;
    }
    let is_borderless = (style & WS_CAPTION.0) != WS_CAPTION.0;
    quns_d3d_fullscreen && is_borderless
}

/// Parses Win32 `SYSTEM_POWER_STATUS` battery fields while guarding `BatteryFlag == 255` (unknown)
/// and bit `128` (no system battery).
pub fn parse_battery_status(life_percent: u8, ac_line: u8, battery_flag: u8) -> (Option<u8>, bool) {
    if life_percent == 255 || (battery_flag != 255 && (battery_flag & 128) != 0) {
        return (None, false);
    }
    let percent = Some(life_percent.min(100));
    let is_charging = ac_line == 1 || (battery_flag != 255 && (battery_flag & 8) != 0);
    (percent, is_charging)
}

/// Formats Win32 `SYSTEMTIME` calendar/clock fields as `("HH:MM", "Wed, 23 Dec")`.
pub fn format_local_clock_and_date(
    year: u16,
    month: u16,
    day: u16,
    day_of_week: u16,
    hour: u16,
    minute: u16,
) -> (String, String) {
    let _ = year;
    let weekday = WEEKDAYS.get(day_of_week as usize).copied().unwrap_or("???");
    let month_name = month
        .checked_sub(1)
        .and_then(|idx| MONTHS.get(idx as usize))
        .copied()
        .unwrap_or("???");
    let clock = format!("{hour:02}:{minute:02}");
    let date = format!("{weekday}, {day} {month_name}");
    (clock, date)
}

fn is_desktop_shell_class(class_name: &str) -> bool {
    DESKTOP_SHELL_CLASSES
        .iter()
        .any(|shell| class_name.eq_ignore_ascii_case(shell))
}

fn filetime_to_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
}

fn sample_cpu_times() -> Option<(u64, u64, u64)> {
    let mut idle = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe { GetSystemTimes(Some(&mut idle), Some(&mut kernel), Some(&mut user)) }.ok()?;
    Some((
        filetime_to_u64(idle),
        filetime_to_u64(kernel),
        filetime_to_u64(user),
    ))
}

fn sample_memory(stats: &mut StatsState) {
    let mut ms = MEMORYSTATUSEX {
        dwLength: size_of::<MEMORYSTATUSEX>() as u32,
        ..Default::default()
    };
    if unsafe { GlobalMemoryStatusEx(&mut ms) }.is_ok() {
        let total = ms.ullTotalPhys;
        let used = total.saturating_sub(ms.ullAvailPhys);
        stats.ram_total_gb = (total as f64 / BYTES_PER_GIB) as f32;
        stats.ram_used_gb = (used as f64 / BYTES_PER_GIB) as f32;
        stats.ram_percent = if total == 0 {
            0.0
        } else {
            ((used as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
        };
    }
}

fn sample_clock_and_battery(stats: &mut StatsState) {
    let st = unsafe { GetLocalTime() };
    let (clock_text, date_text) = format_local_clock_and_date(
        st.wYear,
        st.wMonth,
        st.wDay,
        st.wDayOfWeek,
        st.wHour,
        st.wMinute,
    );
    stats.clock_text = clock_text;
    stats.date_text = date_text;

    let mut sps = SYSTEM_POWER_STATUS::default();
    if unsafe { GetSystemPowerStatus(&mut sps) }.is_ok() {
        let (battery_percent, is_charging) =
            parse_battery_status(sps.BatteryLifePercent, sps.ACLineStatus, sps.BatteryFlag);
        stats.battery_percent = battery_percent;
        stats.is_charging = is_charging;
    } else {
        stats.battery_percent = None;
        stats.is_charging = false;
    }
}

fn detect_primary_fullscreen(own_hwnd: HWND) -> bool {
    let fg = unsafe { GetForegroundWindow() };
    if fg.0.is_null() {
        return false;
    }
    let is_own = !own_hwnd.0.is_null() && fg == own_hwnd;
    let is_visible = unsafe { IsWindowVisible(fg) }.as_bool();
    if is_own || !is_visible || unsafe { IsIconic(fg) }.as_bool() {
        return false;
    }

    let primary_mon = unsafe { MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY) };
    let fg_mon = unsafe { MonitorFromWindow(fg, MONITOR_DEFAULTTONEAREST) };
    if fg_mon != primary_mon {
        return false;
    }

    let mut mi = MONITORINFO {
        cbSize: size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(primary_mon, &mut mi) }.as_bool() {
        return false;
    }
    let primary_rect = (
        mi.rcMonitor.left,
        mi.rcMonitor.top,
        mi.rcMonitor.right,
        mi.rcMonitor.bottom,
    );

    let mut class_buf = [0u16; 256];
    let len = unsafe { GetClassNameW(fg, &mut class_buf) };
    if len <= 0 {
        return false;
    }
    let class_name = String::from_utf16_lossy(&class_buf[..len as usize]);
    if is_desktop_shell_class(&class_name) {
        return false;
    }

    let style = unsafe { GetWindowLongPtrW(fg, GWL_STYLE) } as u32;
    let is_zoomed = unsafe { IsZoomed(fg) }.as_bool();
    let is_decorated_maximized = is_decorated_maximized_window(is_zoomed, style);
    if is_decorated_maximized {
        return false;
    }

    let mut win_rect = RECT::default();
    let dwm_ok = unsafe {
        DwmGetWindowAttribute(
            fg,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut win_rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
    }
    .is_ok();
    if !dwm_ok && unsafe { GetWindowRect(fg, &mut win_rect) }.is_err() {
        return false;
    }

    let rect_covers = is_window_fullscreen_candidate(
        &class_name,
        (win_rect.left, win_rect.top, win_rect.right, win_rect.bottom),
        primary_rect,
        is_own,
        is_visible,
    );
    if rect_covers {
        return true;
    }

    let is_borderless = (style & WS_CAPTION.0) != WS_CAPTION.0;
    let quns_d3d_fullscreen = is_borderless
        && matches!(
            unsafe { SHQueryUserNotificationState() },
            Ok(QUNS_RUNNING_D3D_FULL_SCREEN)
        );
    should_hide_for_fullscreen_state(
        rect_covers,
        is_decorated_maximized,
        style,
        quns_d3d_fullscreen,
    )
}

fn post_wake(hwnd: HWND) {
    if !hwnd.0.is_null() && unsafe { IsWindow(Some(hwnd)) }.as_bool() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

/// Background polling worker for clock/battery, gated CPU/RAM stats, and primary-monitor fullscreen detection.
pub struct SystemWorker {
    stop: Arc<(Mutex<bool>, Condvar)>,
    stats_nudged: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl SystemWorker {
    /// Spawns the system polling thread and emits an initial clock/battery snapshot immediately.
    pub fn spawn(
        hwnd: HWND,
        tx: Sender<AppEvent>,
        stats_active: Arc<AtomicBool>,
        hide_in_fullscreen: Arc<AtomicBool>,
    ) -> Self {
        let stop = Arc::new((Mutex::new(false), Condvar::new()));
        let stats_nudged = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let nudged_bg = Arc::clone(&stats_nudged);
        let hwnd_raw = hwnd.0 as usize;

        let spawned = thread::Builder::new()
            .name("rust-notch-system".to_string())
            .spawn(move || {
                let target_hwnd = HWND(hwnd_raw as *mut c_void);
                run_worker_loop(
                    target_hwnd,
                    tx,
                    stats_active,
                    hide_in_fullscreen,
                    stop_bg,
                    nudged_bg,
                );
            });

        let handle = match spawned {
            Ok(handle) => Some(handle),
            Err(err) => {
                tracing::warn!(?err, "failed to spawn system polling thread");
                None
            }
        };

        Self {
            stop,
            stats_nudged,
            handle,
        }
    }

    /// Wakes the worker so CPU/RAM sampling runs immediately when the Stats tab becomes active.
    pub fn wake_stats(&self) {
        self.stats_nudged.store(true, Ordering::Release);
        let _guard = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
        self.stop.1.notify_all();
    }
}

impl Drop for SystemWorker {
    fn drop(&mut self) {
        {
            let mut stopped = self.stop.0.lock().unwrap_or_else(|e| e.into_inner());
            *stopped = true;
            self.stop.1.notify_all();
        }
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

fn run_worker_loop(
    hwnd: HWND,
    tx: Sender<AppEvent>,
    stats_active: Arc<AtomicBool>,
    hide_in_fullscreen: Arc<AtomicBool>,
    stop: Arc<(Mutex<bool>, Condvar)>,
    stats_nudged: Arc<AtomicBool>,
) {
    let mut stats = StatsState::default();
    let mut prev_cpu_times: Option<(u64, u64, u64)> = None;
    let mut was_stats_active = false;
    let mut last_fullscreen = false;

    let start = Instant::now();
    sample_clock_and_battery(&mut stats);
    if tx.send(AppEvent::StatsUpdated(stats.clone())).is_err() {
        return;
    }
    post_wake(hwnd);

    let mut next_clock = start + CLOCK_BATTERY_POLL_INTERVAL;
    let mut next_fullscreen = start;
    let mut next_stats = start;

    loop {
        let now = Instant::now();
        let fs_enabled = hide_in_fullscreen.load(Ordering::Acquire);
        if fs_enabled && now >= next_fullscreen {
            let is_fs = detect_primary_fullscreen(hwnd);
            if is_fs != last_fullscreen {
                last_fullscreen = is_fs;
                if tx.send(AppEvent::FullscreenChanged(is_fs)).is_err() {
                    return;
                }
                post_wake(hwnd);
            }
            next_fullscreen = now + FULLSCREEN_POLL_INTERVAL;
        }

        let mut stats_dirty = false;
        if now >= next_clock {
            sample_clock_and_battery(&mut stats);
            stats_dirty = true;
            next_clock = now + CLOCK_BATTERY_POLL_INTERVAL;
        }

        let active = stats_active.load(Ordering::Acquire);
        let nudged = stats_nudged.swap(false, Ordering::AcqRel);
        if active {
            if !was_stats_active || nudged || now >= next_stats {
                was_stats_active = true;
                sample_memory(&mut stats);
                if let Some(cur) = sample_cpu_times() {
                    if let Some((pi, pk, pu)) = prev_cpu_times {
                        stats.cpu_percent = compute_cpu_percent(pi, pk, pu, cur.0, cur.1, cur.2);
                    }
                    prev_cpu_times = Some(cur);
                }
                stats_dirty = true;
                next_stats = now + CPU_RAM_POLL_INTERVAL;
            }
        } else {
            was_stats_active = false;
            prev_cpu_times = None;
        }

        if stats_dirty {
            if tx.send(AppEvent::StatsUpdated(stats.clone())).is_err() {
                return;
            }
            post_wake(hwnd);
        }

        let mut deadline = next_clock;
        if fs_enabled {
            deadline = deadline.min(next_fullscreen);
        }
        if active {
            deadline = deadline.min(next_stats);
        }

        let wait_dur = deadline.saturating_duration_since(Instant::now());
        let stopped = stop.0.lock().unwrap_or_else(|e| e.into_inner());
        let (stopped, _) = stop
            .1
            .wait_timeout_while(stopped, wait_dur, |is_stopped| {
                !*is_stopped && !stats_nudged.load(Ordering::Acquire)
            })
            .unwrap_or_else(|e| e.into_inner());
        if *stopped {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicBool;
    use std::sync::{mpsc, Arc};
    use std::time::{Duration, Instant};
    use windows::Win32::Foundation::HWND;

    #[test]
    fn cpu_percent_computes_delta_and_handles_zero_elapsed() {
        assert_eq!(compute_cpu_percent(100, 200, 100, 100, 200, 100), 0.0);
        // total = (kernel-prev_kernel)+(user-prev_user) = 100+100=200; idle delta=50 => busy=150/200=75%
        assert!((compute_cpu_percent(0, 0, 0, 50, 100, 100) - 75.0).abs() < 0.01);
        assert!((compute_cpu_percent(0, 0, 0, 0, 100, 100) - 100.0).abs() < 0.01);
        assert_eq!(compute_cpu_percent(0, 0, 0, 300, 100, 100), 0.0);
        assert_eq!(compute_cpu_percent(500, 500, 500, 400, 400, 400), 0.0);
    }

    #[test]
    fn fullscreen_candidate_ignores_desktop_shell_and_own_window() {
        let mon = (0, 0, 1920, 1200);
        assert!(!is_window_fullscreen_candidate(
            "Progman", mon, mon, false, true
        ));
        assert!(!is_window_fullscreen_candidate(
            "WorkerW", mon, mon, false, true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Shell_TrayWnd",
            mon,
            mon,
            false,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Shell_SecondaryTrayWnd",
            mon,
            mon,
            false,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "DV2ControlHost",
            mon,
            mon,
            false,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "progman", mon, mon, false, true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            mon,
            mon,
            true,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            mon,
            mon,
            false,
            false
        ));
        assert!(is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            mon,
            mon,
            false,
            true
        ));
        assert!(is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            (-8, -8, 1928, 1208),
            mon,
            false,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            (0, 0, 1920, 1152),
            mon,
            false,
            true
        ));
        assert!(!is_window_fullscreen_candidate(
            "Chrome_WidgetWin_1",
            mon,
            (0, 0, 0, 0),
            false,
            true
        ));
    }

    #[test]
    fn decorated_maximized_window_excludes_captioned_zoomed_windows() {
        let captioned = WS_CAPTION.0 | 0x1000_0000;
        let borderless_popup = 0x8000_0000 | 0x1000_0000;
        assert!(is_decorated_maximized_window(true, captioned));
        assert!(!is_decorated_maximized_window(false, captioned));
        assert!(!is_decorated_maximized_window(true, borderless_popup));
        // Partial caption bit (WS_BORDER without WS_DLGFRAME) is not full WS_CAPTION chrome.
        assert!(!is_decorated_maximized_window(true, 0x0080_0000));
    }

    #[test]
    fn fullscreen_quns_fallback_requires_borderless_or_covering_non_maximized_window() {
        let captioned = WS_CAPTION.0;
        let borderless = 0x8000_0000;
        // Maximized captioned window under taskbar auto-hide never hides even if rect covers or QUNS fires.
        assert!(!should_hide_for_fullscreen_state(
            true, true, captioned, true
        ));
        assert!(!should_hide_for_fullscreen_state(
            true, true, captioned, false
        ));
        // Small captioned foreground window ignores global QUNS_RUNNING_D3D_FULL_SCREEN.
        assert!(!should_hide_for_fullscreen_state(
            false, false, captioned, true
        ));
        // Borderless foreground window covering primary monitor always hides.
        assert!(should_hide_for_fullscreen_state(
            true, false, borderless, false
        ));
        // Unmaximized captioned window whose extended frame truly covers primary monitor still hides.
        assert!(should_hide_for_fullscreen_state(
            true, false, captioned, false
        ));
        // Borderless exclusive D3D fullscreen hides even if window rect differs from rcMonitor.
        assert!(should_hide_for_fullscreen_state(
            false, false, borderless, true
        ));
        assert!(!should_hide_for_fullscreen_state(
            false, false, borderless, false
        ));
    }

    #[test]
    fn parse_battery_status_guards_unknown_255_and_no_battery_128() {
        // Unknown BatteryFlag (255) must NOT trigger charging bit (8).
        assert_eq!(parse_battery_status(80, 0, 255), (Some(80), false));
        assert_eq!(parse_battery_status(80, 1, 255), (Some(80), true));
        // Unknown percentage (255) returns (None, false) even with AC online and flag 255.
        assert_eq!(parse_battery_status(255, 1, 255), (None, false));
        // No system battery flag (128) returns (None, false).
        assert_eq!(parse_battery_status(100, 1, 128), (None, false));
        assert_eq!(parse_battery_status(50, 0, 128 | 8), (None, false));
        // Normal discharging / charging / clamping.
        assert_eq!(parse_battery_status(55, 0, 1), (Some(55), false));
        assert_eq!(parse_battery_status(55, 0, 8), (Some(55), true));
        assert_eq!(parse_battery_status(105, 1, 1), (Some(100), true));
    }

    #[test]
    fn local_clock_and_date_formats_without_chrono() {
        assert_eq!(
            format_local_clock_and_date(2026, 12, 23, 3, 9, 5),
            ("09:05".to_string(), "Wed, 23 Dec".to_string())
        );
        assert_eq!(
            format_local_clock_and_date(2026, 1, 4, 0, 23, 59),
            ("23:59".to_string(), "Sun, 4 Jan".to_string())
        );
        assert_eq!(
            format_local_clock_and_date(2026, 6, 13, 6, 0, 0),
            ("00:00".to_string(), "Sat, 13 Jun".to_string())
        );
    }

    #[test]
    fn system_worker_drops_promptly_without_waiting_for_poll_interval() {
        let (tx, rx) = mpsc::channel();
        let stats_active = Arc::new(AtomicBool::new(false));
        let hide_in_fullscreen = Arc::new(AtomicBool::new(true));
        let worker = SystemWorker::spawn(HWND::default(), tx, stats_active, hide_in_fullscreen);
        let initial = rx
            .recv_timeout(Duration::from_millis(500))
            .expect("worker should emit initial clock/battery snapshot");
        assert!(
            matches!(initial, crate::core::events::AppEvent::StatsUpdated(s) if !s.clock_text.is_empty())
        );
        worker.wake_stats();

        let started = Instant::now();
        drop(worker);
        assert!(
            started.elapsed() < Duration::from_millis(300),
            "SystemWorker::drop should wake and join immediately, took {:?}",
            started.elapsed()
        );
    }
}
