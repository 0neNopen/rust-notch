use std::ffi::c_void;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::Arc;
use std::thread::{self, JoinHandle};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HWND, LPARAM, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDIBits, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::Shell::{
    IShellItemImageFactory, SHCreateItemFromParsingName, SHGetFileInfoW, SHFILEINFOW, SHGFI_ICON,
    SHGFI_LARGEICON, SIIGBF_RESIZETOFIT,
};
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, PostMessageW, DI_MASK, DI_NORMAL, HICON,
};

use crate::core::events::AppEvent;
use crate::platform::window::WM_APP_WAKE;

const ICON_SIZE_PX: i32 = 48;
const MAX_ICON_DIM_PX: i32 = 512;

struct ComApartmentGuard(bool);

impl ComApartmentGuard {
    fn init_sta() -> Self {
        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        Self(hr.is_ok())
    }
}

impl Drop for ComApartmentGuard {
    fn drop(&mut self) {
        if self.0 {
            unsafe { CoUninitialize() };
        }
    }
}

struct HBitmapGuard(HBITMAP);

impl Drop for HBitmapGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DeleteObject(self.0.into());
            }
        }
    }
}

struct HIconGuard(HICON);

impl Drop for HIconGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);

impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0 .0.is_null() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct SelectObjectGuard {
    hdc: HDC,
    prev: HGDIOBJ,
}

impl Drop for SelectObjectGuard {
    fn drop(&mut self) {
        if !self.hdc.0.is_null() && !self.prev.0.is_null() {
            unsafe {
                SelectObject(self.hdc, self.prev);
            }
        }
    }
}

/// Converts a 32-bit BGRA pixel buffer in place to premultiplied BGRA.
/// When `straight_alpha` is `false` (already premultiplied source such as
/// `IShellItemImageFactory`), pixels are kept intact (clamping any channel > alpha)
/// unless every pixel has zero alpha while at least one RGB byte is non-zero
/// (legacy opaque bitmap).
pub(crate) fn normalize_to_premultiplied_bgra(bgra: &mut [u8], straight_alpha: bool) {
    let mut has_any_alpha = false;
    let mut has_any_rgb = false;
    for px in bgra.as_chunks::<4>().0 {
        if px[3] != 0 {
            has_any_alpha = true;
        }
        if px[0] != 0 || px[1] != 0 || px[2] != 0 {
            has_any_rgb = true;
        }
        if has_any_alpha && has_any_rgb {
            break;
        }
    }

    if !has_any_alpha {
        if has_any_rgb {
            for px in bgra.as_chunks_mut::<4>().0 {
                px[3] = 255;
            }
        }
        return;
    }

    if straight_alpha {
        for px in bgra.as_chunks_mut::<4>().0 {
            let a = px[3] as u16;
            px[0] = ((px[0] as u16 * a + 127) / 255) as u8;
            px[1] = ((px[1] as u16 * a + 127) / 255) as u8;
            px[2] = ((px[2] as u16 * a + 127) / 255) as u8;
        }
    } else {
        for px in bgra.as_chunks_mut::<4>().0 {
            let a = px[3];
            px[0] = px[0].min(a);
            px[1] = px[1].min(a);
            px[2] = px[2].min(a);
        }
    }
}

fn path_to_wide_nul(path: &Path) -> Option<Vec<u16>> {
    if path.as_os_str().is_empty() {
        return None;
    }
    let mut wide = Vec::with_capacity(path.as_os_str().len() + 1);
    for unit in path.as_os_str().encode_wide() {
        if unit == 0 {
            return None;
        }
        wide.push(unit);
    }
    wide.push(0);
    Some(wide)
}

fn top_down_bgra_bmi(width: i32, height: i32) -> BITMAPINFO {
    BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width,
            biHeight: -height, // negative height requests a top-down DIB
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    }
}

fn extract_bitmap_top_down_bgra(hbmp: HBITMAP) -> Option<(u32, u32, Vec<u8>)> {
    let mut bm = BITMAP::default();
    let got = unsafe {
        GetObjectW(
            hbmp.into(),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast::<c_void>()),
        )
    };
    if got == 0
        || bm.bmWidth <= 0
        || bm.bmHeight <= 0
        || bm.bmWidth > MAX_ICON_DIM_PX
        || bm.bmHeight > MAX_ICON_DIM_PX
    {
        return None;
    }

    let width = bm.bmWidth as u32;
    let height = bm.bmHeight as u32;
    let byte_len = (width as usize)
        .checked_mul(height as usize)?
        .checked_mul(4)?;
    let mut bgra = vec![0u8; byte_len];

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    let _dc_guard = MemDcGuard(hdc);

    // `hbmp` must not be selected into `hdc` when calling `GetDIBits`.
    let mut bmi = top_down_bgra_bmi(bm.bmWidth, bm.bmHeight);
    let lines = unsafe {
        GetDIBits(
            hdc,
            hbmp,
            0,
            height,
            Some(bgra.as_mut_ptr().cast::<c_void>()),
            &mut bmi,
            DIB_RGB_COLORS,
        )
    };
    if lines == 0 {
        return None;
    }

    normalize_to_premultiplied_bgra(&mut bgra, false);
    Some((width, height, bgra))
}

fn extract_via_shell_item_image_factory(wide_path: &[u16]) -> Option<(u32, u32, Vec<u8>)> {
    let factory: IShellItemImageFactory =
        unsafe { SHCreateItemFromParsingName(PCWSTR(wide_path.as_ptr()), None) }.ok()?;
    let hbmp = unsafe {
        factory.GetImage(
            SIZE {
                cx: ICON_SIZE_PX,
                cy: ICON_SIZE_PX,
            },
            SIIGBF_RESIZETOFIT,
        )
    }
    .ok()?;
    let _bmp_guard = HBitmapGuard(hbmp);
    extract_bitmap_top_down_bgra(hbmp)
}

fn extract_via_shgetfileinfo(wide_path: &[u16]) -> Option<(u32, u32, Vec<u8>)> {
    let mut sfi = SHFILEINFOW::default();
    let res = unsafe {
        SHGetFileInfoW(
            PCWSTR(wide_path.as_ptr()),
            FILE_FLAGS_AND_ATTRIBUTES(0),
            Some(&mut sfi),
            size_of::<SHFILEINFOW>() as u32,
            SHGFI_ICON | SHGFI_LARGEICON,
        )
    };
    if res == 0 || sfi.hIcon.0.is_null() {
        return None;
    }
    let _icon_guard = HIconGuard(sfi.hIcon);

    let hdc = unsafe { CreateCompatibleDC(None) };
    if hdc.0.is_null() {
        return None;
    }
    let _dc_guard = MemDcGuard(hdc);

    let bmi = top_down_bgra_bmi(ICON_SIZE_PX, ICON_SIZE_PX);
    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    let dib = unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0) }
        .ok()?;
    if dib.0.is_null() || bits_ptr.is_null() {
        if !dib.0.is_null() {
            unsafe {
                let _ = DeleteObject(dib.into());
            }
        }
        return None;
    }
    let _dib_guard = HBitmapGuard(dib);

    let prev = unsafe { SelectObject(hdc, dib.into()) };
    if prev.0.is_null() {
        return None;
    }
    let _select_guard = SelectObjectGuard { hdc, prev };

    let byte_len = (ICON_SIZE_PX as usize) * (ICON_SIZE_PX as usize) * 4;
    // Write and read the DIB backing memory in separate scopes without holding an
    // active `&mut [u8]` across `DrawIconEx`, which mutates the memory via `hdc`.
    unsafe {
        std::ptr::write_bytes(bits_ptr.cast::<u8>(), 0, byte_len);
        DrawIconEx(
            hdc,
            0,
            0,
            sfi.hIcon,
            ICON_SIZE_PX,
            ICON_SIZE_PX,
            0,
            None,
            DI_NORMAL,
        )
        .ok()?;
        let _ = GdiFlush();
    }

    let mut bgra = {
        let pixels = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        pixels.to_vec()
    };
    let has_alpha = bgra.as_chunks::<4>().0.iter().any(|px| px[3] != 0);
    if has_alpha {
        normalize_to_premultiplied_bgra(&mut bgra, false);
    } else {
        // Legacy masked icon (no alpha channel): draw AND mask onto white so
        // opaque pixels become 0x000000 and transparent pixels remain 0xFFFFFF.
        unsafe {
            std::ptr::write_bytes(bits_ptr.cast::<u8>(), 0xFF, byte_len);
            DrawIconEx(
                hdc,
                0,
                0,
                sfi.hIcon,
                ICON_SIZE_PX,
                ICON_SIZE_PX,
                0,
                None,
                DI_MASK,
            )
            .ok()?;
            let _ = GdiFlush();
        }
        let mask_bytes = unsafe { std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len) };
        for (px, mask) in bgra
            .as_chunks_mut::<4>()
            .0
            .iter_mut()
            .zip(mask_bytes.as_chunks::<4>().0.iter())
        {
            if mask[0] == 0 && mask[1] == 0 && mask[2] == 0 {
                px[3] = 255;
            } else {
                px.fill(0);
            }
        }
    }

    Some((ICON_SIZE_PX as u32, ICON_SIZE_PX as u32, bgra))
}

fn extract_icon_bgra(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let wide = path_to_wide_nul(path)?;
    extract_via_shell_item_image_factory(&wide).or_else(|| extract_via_shgetfileinfo(&wide))
}

fn run_worker_loop<F>(
    rx_req: Receiver<Vec<PathBuf>>,
    stop: Arc<AtomicBool>,
    hwnd: HWND,
    tx: Sender<AppEvent>,
    mut load_icon: F,
) where
    F: FnMut(&Path) -> Option<(u32, u32, Vec<u8>)>,
{
    while let Ok(paths) = rx_req.recv() {
        if stop.load(Ordering::Acquire) {
            return;
        }
        for path in paths {
            if stop.load(Ordering::Acquire) {
                return;
            }
            let Some((width, height, bgra)) = load_icon(&path) else {
                continue;
            };
            if tx
                .send(AppEvent::IconLoaded {
                    path,
                    width,
                    height,
                    bgra,
                })
                .is_err()
            {
                return;
            }
            if !hwnd.0.is_null() {
                unsafe {
                    let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
                }
            }
        }
    }
}

/// Background STA COM worker that lazily extracts 48×48 premultiplied BGRA
/// thumbnails/icons and posts `AppEvent::IconLoaded` + `WM_APP_WAKE` to the UI.
pub struct IconWorker {
    tx_req: Option<Sender<Vec<PathBuf>>>,
    stop: Arc<AtomicBool>,
    handle: Option<JoinHandle<()>>,
}

impl IconWorker {
    /// Spawns the background icon-loader thread and returns its handle.
    /// Dropping the returned `IconWorker` signals stop, closes the request channel,
    /// and joins the thread without draining remaining queued batches.
    pub fn spawn(hwnd: HWND, tx: Sender<AppEvent>) -> Self {
        let (tx_req, rx_req) = mpsc::channel::<Vec<PathBuf>>();
        let stop = Arc::new(AtomicBool::new(false));
        let worker_stop = Arc::clone(&stop);
        let hwnd_raw = hwnd.0 as isize;

        let spawned = thread::Builder::new()
            .name("icon-loader".to_string())
            .spawn(move || {
                let _com = ComApartmentGuard::init_sta();
                let hwnd = HWND(hwnd_raw as *mut c_void);
                run_worker_loop(rx_req, worker_stop, hwnd, tx, extract_icon_bgra);
            });

        match spawned {
            Ok(handle) => Self {
                tx_req: Some(tx_req),
                stop,
                handle: Some(handle),
            },
            Err(err) => {
                tracing::warn!(?err, "failed to spawn icon-loader thread");
                Self {
                    tx_req: None,
                    stop,
                    handle: None,
                }
            }
        }
    }

    /// Enqueues file paths for asynchronous icon/thumbnail extraction.
    pub fn request_icons(&self, paths: Vec<PathBuf>) {
        if paths.is_empty() {
            return;
        }
        if let Some(tx_req) = &self.tx_req {
            let _ = tx_req.send(paths);
        }
    }
}

impl Drop for IconWorker {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        drop(self.tx_req.take());
        if let Some(handle) = self.handle.take() {
            let _ = handle.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn premultiplies_straight_alpha_bgra_pixels() {
        // One semi-transparent pixel (B=200, G=100, R=50, A=128) and one transparent pixel.
        let mut buf = vec![200, 100, 50, 128, 255, 255, 255, 0];
        normalize_to_premultiplied_bgra(&mut buf, true);
        assert_eq!(buf, vec![100, 50, 25, 128, 0, 0, 0, 0]);
    }

    #[test]
    fn promotes_legacy_all_zero_alpha_with_color_to_opaque() {
        let mut buf = vec![10, 20, 30, 0, 0, 0, 0, 0];
        normalize_to_premultiplied_bgra(&mut buf, false);
        assert_eq!(buf, vec![10, 20, 30, 255, 0, 0, 0, 255]);
    }

    #[test]
    fn keeps_completely_blank_zero_buffer_transparent() {
        let mut buf = vec![0; 16];
        normalize_to_premultiplied_bgra(&mut buf, true);
        assert_eq!(buf, vec![0; 16]);
    }

    #[test]
    fn preserves_already_premultiplied_pixels_and_clamps_overflow() {
        // First pixel is valid premultiplied; second exceeds alpha so gets clamped.
        let mut buf = vec![50, 25, 10, 128, 200, 100, 50, 100];
        normalize_to_premultiplied_bgra(&mut buf, false);
        assert_eq!(buf, vec![50, 25, 10, 128, 100, 100, 50, 100]);
    }

    #[test]
    fn icon_worker_loads_real_system_executable_icon_as_premultiplied_bgra() {
        let target = PathBuf::from(r"C:\Windows\System32\notepad.exe");
        if !target.exists() {
            return;
        }
        let (tx, rx) = mpsc::channel();
        let worker = IconWorker::spawn(HWND::default(), tx);
        worker.request_icons(vec![target.clone()]);

        let event = rx
            .recv_timeout(std::time::Duration::from_secs(5))
            .expect("expected IconLoaded event from worker");
        match event {
            AppEvent::IconLoaded {
                path,
                width,
                height,
                bgra,
            } => {
                assert_eq!(path, target);
                assert!(width > 0 && width <= MAX_ICON_DIM_PX as u32);
                assert!(height > 0 && height <= MAX_ICON_DIM_PX as u32);
                assert_eq!(bgra.len(), (width as usize) * (height as usize) * 4);
                assert!(bgra.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
                assert!(bgra
                    .as_chunks::<4>()
                    .0
                    .iter()
                    .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]));
            }
            other => panic!("unexpected event: {other:?}"),
        }
    }

    #[test]
    fn shgetfileinfo_fallback_produces_valid_48x48_premultiplied_bgra() {
        let target = Path::new(r"C:\Windows\System32\notepad.exe");
        if !target.exists() {
            return;
        }
        let _com = ComApartmentGuard::init_sta();
        let wide = path_to_wide_nul(target).unwrap();
        let (width, height, bgra) =
            extract_via_shgetfileinfo(&wide).expect("SHGetFileInfoW fallback should succeed");
        assert_eq!((width, height), (48, 48));
        assert_eq!(bgra.len(), 48 * 48 * 4);
        assert!(bgra.as_chunks::<4>().0.iter().any(|px| px[3] > 0));
        assert!(bgra
            .as_chunks::<4>()
            .0
            .iter()
            .all(|px| px[0] <= px[3] && px[1] <= px[3] && px[2] <= px[3]));
    }

    #[test]
    fn worker_loop_stops_promptly_when_stop_flag_is_set() {
        let (tx_req, rx_req) = mpsc::channel();
        let (tx_evt, _rx_evt) = mpsc::channel();
        let stop = Arc::new(AtomicBool::new(false));
        let loop_stop = Arc::clone(&stop);

        tx_req
            .send(vec![PathBuf::from("first"), PathBuf::from("second")])
            .unwrap();
        tx_req.send(vec![PathBuf::from("queued_batch_2")]).unwrap();
        drop(tx_req);

        let mut visited = Vec::new();
        run_worker_loop(rx_req, loop_stop, HWND::default(), tx_evt, |path| {
            visited.push(path.to_path_buf());
            stop.store(true, Ordering::Release);
            None
        });

        assert_eq!(visited, vec![PathBuf::from("first")]);
    }
}
