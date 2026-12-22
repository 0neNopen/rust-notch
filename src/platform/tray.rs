use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;

use windows::core::{w, Error, Result, PCWSTR};
use windows::Win32::Foundation::{
    ERROR_FILE_NOT_FOUND, ERROR_SUCCESS, HWND, LPARAM, POINT, WPARAM,
};
use windows::Win32::Graphics::Gdi::{CreateBitmap, DeleteObject, HBITMAP, HGDIOBJ};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegGetValueW, RegOpenKeyExW, RegSetValueExW,
    HKEY, HKEY_CURRENT_USER, KEY_SET_VALUE, REG_OPTION_NON_VOLATILE, REG_SZ, RRF_RT_REG_SZ,
};
use windows::Win32::UI::Shell::{
    ShellExecuteW, Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE,
    NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, DestroyIcon, DestroyMenu, GetCursorPos,
    IsWindow, LoadIconW, PostMessageW, SetForegroundWindow, TrackPopupMenu, HICON, HMENU, ICONINFO,
    IDI_APPLICATION, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, SW_SHOWNORMAL,
    TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON, WM_NULL,
};

pub use crate::core::events::TrayCommand;
pub use crate::platform::window::WM_APP_TRAY;

const TRAY_ICON_ID: u32 = 1;
const ID_TOGGLE_VISIBLE: usize = 1001;
const ID_TOGGLE_AUTOSTART: usize = 1002;
const ID_OPEN_CONFIG: usize = 1003;
const ID_EXIT: usize = 1004;

const RUN_KEY_PATH: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");
const RUN_VALUE_NAME: PCWSTR = w!("RustNotch");

struct BitmapGuard(HBITMAP);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

struct MenuGuard(HMENU);

impl Drop for MenuGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DestroyMenu(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

/// Formats the quoted executable command line stored in `HKCU\...\Run\RustNotch`.
pub fn format_autostart_command(exe_path: &Path) -> String {
    let raw = exe_path.to_string_lossy();
    format!("\"{}\"", raw.trim_matches('"'))
}

fn is_nonempty_autostart_value(value: &str) -> bool {
    !value.trim().is_empty()
}

fn encode_tooltip_128(text: &str) -> [u16; 128] {
    let mut buf = [0u16; 128];
    for (dst, code_unit) in buf.iter_mut().take(127).zip(text.encode_utf16()) {
        *dst = code_unit;
    }
    buf
}

fn map_menu_id_to_command(cmd_id: u32) -> Option<TrayCommand> {
    match cmd_id as usize {
        ID_TOGGLE_VISIBLE => Some(TrayCommand::ToggleVisible),
        ID_TOGGLE_AUTOSTART => Some(TrayCommand::ToggleAutostart),
        ID_OPEN_CONFIG => Some(TrayCommand::OpenConfig),
        ID_EXIT => Some(TrayCommand::Exit),
        _ => None,
    }
}

fn create_notch_icon() -> Option<HICON> {
    const SIZE: i32 = 16;
    const W: usize = SIZE as usize;
    const H: usize = SIZE as usize;
    // 1bpp AND mask stride is 2 bytes per row for a 16-pixel-wide bitmap.
    let mut mask = [0xFFu8; H * 2];
    let mut pixels = [0u8; W * H * 4];

    for y in 0..H {
        for x in 0..W {
            let in_box = (1..=14).contains(&x) && (3..=11).contains(&y);
            let is_corner = (x == 1 || x == 14) && (y == 3 || y == 11);
            let filled = in_box && !is_corner;
            if !filled {
                continue;
            }
            let is_border = x == 1
                || x == 14
                || y == 3
                || y == 11
                || ((x == 2 || x == 13) && (y == 4 || y == 10));
            let is_dot = (7..=8).contains(&x) && y == 7;

            // BGRA8 pixel color: crisp dark notch pill with bright outline & center dot.
            let (b, g, r, a) = if is_border || is_dot {
                (245u8, 240u8, 240u8, 255u8)
            } else {
                (20u8, 16u8, 16u8, 255u8)
            };

            let offset = (y * W + x) * 4;
            pixels[offset] = b;
            pixels[offset + 1] = g;
            pixels[offset + 2] = r;
            pixels[offset + 3] = a;

            // Clear AND mask bit for opaque pixels.
            let byte_idx = y * 2 + (x / 8);
            let bit = 0x80u8 >> (x % 8);
            mask[byte_idx] &= !bit;
        }
    }

    let color_bmp =
        BitmapGuard(unsafe { CreateBitmap(SIZE, SIZE, 1, 32, Some(pixels.as_ptr().cast())) });
    if color_bmp.0.is_invalid() {
        return None;
    }
    let mask_bmp =
        BitmapGuard(unsafe { CreateBitmap(SIZE, SIZE, 1, 1, Some(mask.as_ptr().cast())) });
    if mask_bmp.0.is_invalid() {
        return None;
    }

    let icon_info = ICONINFO {
        fIcon: true.into(),
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask_bmp.0,
        hbmColor: color_bmp.0,
    };
    unsafe { CreateIconIndirect(&icon_info) }.ok()
}

fn build_notify_icon_data(hwnd: HWND, hicon: HICON) -> NOTIFYICONDATAW {
    NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ICON_ID,
        uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
        uCallbackMessage: WM_APP_TRAY,
        hIcon: hicon,
        szTip: encode_tooltip_128("Rust Notch"),
        ..Default::default()
    }
}

/// System tray icon registration with RAII cleanup and popup context menu.
pub struct TrayIcon {
    hwnd: HWND,
    hicon: HICON,
    owns_icon: bool,
}

impl TrayIcon {
    /// Registers the `"Rust Notch"` tray icon bound to `hwnd`, using `WM_APP_TRAY` callbacks.
    pub fn create(hwnd: HWND) -> Result<Self> {
        let (hicon, owns_icon) = match create_notch_icon() {
            Some(icon) => (icon, true),
            None => (unsafe { LoadIconW(None, IDI_APPLICATION)? }, false),
        };

        let nid = build_notify_icon_data(hwnd, hicon);
        let added = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
        if !added.as_bool() {
            if owns_icon && !hicon.is_invalid() {
                unsafe {
                    let _ = DestroyIcon(hicon);
                }
            }
            return Err(Error::from_thread());
        }

        Ok(Self {
            hwnd,
            hicon,
            owns_icon,
        })
    }

    /// Displays the tray popup context menu at the cursor position and returns the chosen command.
    pub fn show_context_menu(&self, is_visible: bool, is_autostart: bool) -> Option<TrayCommand> {
        if self.hwnd.0.is_null() || !unsafe { IsWindow(Some(self.hwnd)) }.as_bool() {
            return None;
        }
        let menu = MenuGuard(unsafe { CreatePopupMenu() }.ok()?);

        let toggle_label = if is_visible {
            w!("Hide Notch")
        } else {
            w!("Show Notch")
        };
        let autostart_flags = MF_STRING
            | if is_autostart {
                MF_CHECKED
            } else {
                MF_UNCHECKED
            };

        unsafe {
            AppendMenuW(menu.0, MF_STRING, ID_TOGGLE_VISIBLE, toggle_label).ok()?;
            AppendMenuW(
                menu.0,
                autostart_flags,
                ID_TOGGLE_AUTOSTART,
                w!("Start with Windows"),
            )
            .ok()?;
            AppendMenuW(menu.0, MF_STRING, ID_OPEN_CONFIG, w!("Open Config")).ok()?;
            AppendMenuW(menu.0, MF_SEPARATOR, 0, None).ok()?;
            AppendMenuW(menu.0, MF_STRING, ID_EXIT, w!("Exit")).ok()?;
        }

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return None;
        }

        // MSDN requirement so clicking outside dismisses the tray popup menu reliably.
        unsafe {
            let _ = SetForegroundWindow(self.hwnd);
        }
        let cmd = unsafe {
            TrackPopupMenu(
                menu.0,
                TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY,
                pt.x,
                pt.y,
                Some(0),
                self.hwnd,
                None,
            )
        };
        unsafe {
            let _ = PostMessageW(Some(self.hwnd), WM_NULL, WPARAM(0), LPARAM(0));
        }

        map_menu_id_to_command(cmd.0 as u32)
    }
}

impl Drop for TrayIcon {
    fn drop(&mut self) {
        let nid = NOTIFYICONDATAW {
            cbSize: size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: self.hwnd,
            uID: TRAY_ICON_ID,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if self.owns_icon && !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
    }
}

/// Returns whether `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustNotch` is set.
pub fn is_autostart_enabled() -> bool {
    let mut size_bytes: u32 = 0;
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            RUN_VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut size_bytes),
        )
    };
    if status != ERROR_SUCCESS || size_bytes < 2 {
        return false;
    }

    let mut buf = vec![0u16; (size_bytes as usize).div_ceil(2)];
    let status = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            RUN_KEY_PATH,
            RUN_VALUE_NAME,
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr().cast()),
            Some(&mut size_bytes),
        )
    };
    if status != ERROR_SUCCESS {
        return false;
    }

    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    let value = String::from_utf16_lossy(&buf[..end]);
    is_nonempty_autostart_value(&value)
}

/// Enables or disables starting the current executable at sign-in via `HKCU\...\Run\RustNotch`.
pub fn set_autostart_enabled(enabled: bool) -> Result<()> {
    if enabled {
        let exe_path = std::env::current_exe().map_err(|err| {
            let code = err.raw_os_error().unwrap_or(0) as u32;
            if code != 0 {
                Error::from(windows::Win32::Foundation::WIN32_ERROR(code))
            } else {
                Error::from_thread()
            }
        })?;
        let command = format_autostart_command(&exe_path);
        let wide: Vec<u16> = command.encode_utf16().chain(Some(0)).collect();
        let bytes = unsafe {
            std::slice::from_raw_parts(wide.as_ptr().cast::<u8>(), wide.len() * size_of::<u16>())
        };

        let mut hkey = HKEY::default();
        unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY_PATH,
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_SET_VALUE,
                None,
                &mut hkey,
                None,
            )
        }
        .ok()?;
        let guard = RegKeyGuard(hkey);
        unsafe { RegSetValueExW(guard.0, RUN_VALUE_NAME, Some(0), REG_SZ, Some(bytes)) }.ok()?;
        Ok(())
    } else {
        let mut hkey = HKEY::default();
        let open_status = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                RUN_KEY_PATH,
                Some(0),
                KEY_SET_VALUE,
                &mut hkey,
            )
        };
        if open_status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        open_status.ok()?;
        let guard = RegKeyGuard(hkey);
        let delete_status = unsafe { RegDeleteValueW(guard.0, RUN_VALUE_NAME) };
        if delete_status == ERROR_FILE_NOT_FOUND {
            return Ok(());
        }
        delete_status.ok()?;
        Ok(())
    }
}

/// Opens `path` in the user's default Windows shell handler (e.g. editor for `config.toml`).
pub fn open_config_in_shell(path: &Path) {
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let result = unsafe {
        ShellExecuteW(
            None,
            w!("open"),
            PCWSTR(wide.as_ptr()),
            None,
            None,
            SW_SHOWNORMAL,
        )
    };
    if (result.0 as isize) <= 32 {
        tracing::warn!(
            ?path,
            code = result.0 as isize,
            "ShellExecuteW failed to open config"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn autostart_command_quotes_paths_and_preserves_spaces() {
        assert_eq!(
            format_autostart_command(Path::new(r"C:\Program Files\Rust Notch\rust-notch.exe")),
            r#""C:\Program Files\Rust Notch\rust-notch.exe""#
        );
        assert_eq!(
            format_autostart_command(Path::new(r"D:\rust-notch\rust-notch.exe")),
            r#""D:\rust-notch\rust-notch.exe""#
        );
        assert!(is_nonempty_autostart_value(r#""D:\rust-notch.exe""#));
        assert!(!is_nonempty_autostart_value("   "));
        assert!(!is_nonempty_autostart_value(""));
    }

    #[test]
    fn tooltip_buffer_encodes_and_truncates_with_null_terminator() {
        let tip = encode_tooltip_128("Rust Notch");
        let len = tip.iter().position(|&c| c == 0).expect("null terminator");
        assert_eq!(String::from_utf16_lossy(&tip[..len]), "Rust Notch");

        let long_text = "x".repeat(200);
        let truncated = encode_tooltip_128(&long_text);
        assert_eq!(truncated[127], 0);
        assert_eq!(truncated.iter().take_while(|&&c| c != 0).count(), 127);
    }

    #[test]
    fn menu_ids_map_to_tray_commands_and_reexports_match() {
        assert_eq!(WM_APP_TRAY, crate::platform::window::WM_APP_TRAY);
        assert_eq!(
            map_menu_id_to_command(ID_TOGGLE_VISIBLE as u32),
            Some(TrayCommand::ToggleVisible)
        );
        assert_eq!(
            map_menu_id_to_command(ID_TOGGLE_AUTOSTART as u32),
            Some(TrayCommand::ToggleAutostart)
        );
        assert_eq!(
            map_menu_id_to_command(ID_OPEN_CONFIG as u32),
            Some(TrayCommand::OpenConfig)
        );
        assert_eq!(
            map_menu_id_to_command(ID_EXIT as u32),
            Some(TrayCommand::Exit)
        );
        assert_eq!(map_menu_id_to_command(0), None);
        assert_eq!(map_menu_id_to_command(9999), None);
    }
}
