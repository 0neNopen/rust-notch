use std::cell::Cell;
use std::ffi::OsString;
use std::mem::{size_of, ManuallyDrop};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;

use windows::core::{implement, Error, Ref, Result, BOOL, HRESULT};
use windows::Win32::Foundation::{
    GlobalFree, DATA_S_SAMEFORMATETC, DRAGDROP_S_CANCEL, DRAGDROP_S_DROP,
    DRAGDROP_S_USEDEFAULTCURSORS, DV_E_DVASPECT, DV_E_FORMATETC, DV_E_LINDEX, DV_E_TYMED,
    E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, FALSE, HGLOBAL, HWND, LPARAM, OLE_E_ADVISENOTSUPPORTED,
    POINT, POINTL, S_OK, TRUE, WPARAM,
};
use windows::Win32::System::Com::{
    IAdviseSink, IDataObject, IDataObject_Impl, IEnumFORMATETC, IEnumSTATDATA, DATADIR_GET,
    DVASPECT_CONTENT, FORMATETC, STGMEDIUM, STGMEDIUM_0, TYMED_HGLOBAL,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GHND};
use windows::Win32::System::Ole::{
    DoDragDrop, IDropSource, IDropSource_Impl, IDropTarget, IDropTarget_Impl, RegisterDragDrop,
    ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT, DROPEFFECT_COPY, DROPEFFECT_LINK,
    DROPEFFECT_NONE,
};
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::{DragQueryFileW, SHCreateStdEnumFmtEtc, DROPFILES, HDROP};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

use crate::core::events::AppEvent;
use crate::platform::window::WM_APP_WAKE;

const ALLOWED_DRAG_OUT_EFFECTS: DROPEFFECT = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);

fn hdrop_formatetc() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn matches_hdrop_format(pformatetc: *const FORMATETC) -> std::result::Result<(), HRESULT> {
    if pformatetc.is_null() {
        return Err(E_INVALIDARG);
    }
    let fmt = unsafe { &*pformatetc };
    if fmt.cfFormat != CF_HDROP.0 {
        return Err(DV_E_FORMATETC);
    }
    if fmt.dwAspect != DVASPECT_CONTENT.0 {
        return Err(DV_E_DVASPECT);
    }
    if fmt.lindex != -1 {
        return Err(DV_E_LINDEX);
    }
    if (fmt.tymed & (TYMED_HGLOBAL.0 as u32)) == 0 {
        return Err(DV_E_TYMED);
    }
    Ok(())
}

fn emit_and_wake(tx: &Sender<AppEvent>, hwnd: HWND, event: AppEvent) {
    let _ = tx.send(event);
    if !hwnd.0.is_null() {
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_APP_WAKE, WPARAM(0), LPARAM(0));
        }
    }
}

/// RAII guard that always releases a `STGMEDIUM` acquired from `IDataObject::GetData`.
struct StgMediumGuard(STGMEDIUM);

impl Drop for StgMediumGuard {
    fn drop(&mut self) {
        unsafe {
            ReleaseStgMedium(&mut self.0);
        }
    }
}

/// RAII guard that frees an `HGLOBAL` unless ownership has been transferred into `STGMEDIUM`.
struct GlobalFreeGuard(Option<HGLOBAL>);

impl Drop for GlobalFreeGuard {
    fn drop(&mut self) {
        if let Some(hglobal) = self.0.take() {
            unsafe {
                let _ = GlobalFree(Some(hglobal));
            }
        }
    }
}

fn extract_paths_from_hdrop(hdrop: HDROP) -> Vec<PathBuf> {
    let count = unsafe { DragQueryFileW(hdrop, u32::MAX, None) };
    let mut paths = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = unsafe { DragQueryFileW(hdrop, i, None) };
        if len == 0 {
            continue;
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = unsafe { DragQueryFileW(hdrop, i, Some(&mut buf)) };
        if copied > 0 {
            paths.push(PathBuf::from(OsString::from_wide(&buf[..copied as usize])));
        }
    }
    paths
}

fn extract_hdrop_paths(data_obj: Option<&IDataObject>) -> Vec<PathBuf> {
    let Some(data_obj) = data_obj else {
        return Vec::new();
    };
    let Ok(medium) = (unsafe { data_obj.GetData(&hdrop_formatetc()) }) else {
        return Vec::new();
    };
    let guard = StgMediumGuard(medium);
    if guard.0.tymed != TYMED_HGLOBAL.0 as u32 {
        return Vec::new();
    }
    let hglobal = unsafe { guard.0.u.hGlobal };
    if hglobal.0.is_null() {
        return Vec::new();
    }
    extract_paths_from_hdrop(HDROP(hglobal.0))
}

/// Packs file paths into a Win32 `CF_HDROP` payload: a `DROPFILES` header
/// (`fWide = TRUE`) followed by UTF-16LE NUL-terminated strings and a final
/// extra UTF-16 NUL terminator.
pub fn pack_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8> {
    let header_size = size_of::<DROPFILES>();
    let header = DROPFILES {
        pFiles: header_size as u32,
        pt: POINT { x: 0, y: 0 },
        fNC: FALSE,
        fWide: TRUE,
    };

    let estimated_units: usize = paths.iter().map(|p| p.as_os_str().len() + 1).sum::<usize>() + 2;
    let mut bytes = Vec::with_capacity(header_size + estimated_units * size_of::<u16>());

    // SAFETY: DROPFILES consists of five initialized 4-byte scalar fields with no padding.
    let header_bytes = unsafe {
        std::slice::from_raw_parts((&header as *const DROPFILES).cast::<u8>(), header_size)
    };
    bytes.extend_from_slice(header_bytes);

    let mut wrote_any = false;
    for path in paths {
        if path.as_os_str().is_empty() {
            continue;
        }
        for unit in path.as_os_str().encode_wide() {
            if unit != 0 {
                bytes.extend_from_slice(&unit.to_le_bytes());
            }
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
        wrote_any = true;
    }

    if !wrote_any {
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    bytes
}

/// Unpacks a Win32 Unicode `CF_HDROP` (`DROPFILES` with `fWide = TRUE`) buffer
/// back into `PathBuf` entries.
pub fn unpack_hdrop_bytes(bytes: &[u8]) -> Vec<PathBuf> {
    let header_size = size_of::<DROPFILES>();
    if bytes.len() < header_size {
        return Vec::new();
    }

    // SAFETY: Checked that `bytes.len() >= size_of::<DROPFILES>()`.
    let header = unsafe { std::ptr::read_unaligned(bytes.as_ptr().cast::<DROPFILES>()) };
    if !header.fWide.as_bool() {
        return Vec::new();
    }

    let start = header.pFiles as usize;
    if start >= bytes.len() {
        return Vec::new();
    }

    let mut paths = Vec::new();
    let mut current = Vec::new();
    for chunk in bytes[start..].as_chunks::<2>().0 {
        let unit = u16::from_le_bytes([chunk[0], chunk[1]]);
        if unit == 0 {
            if current.is_empty() {
                break;
            }
            paths.push(PathBuf::from(OsString::from_wide(&current)));
            current.clear();
        } else {
            current.push(unit);
        }
    }
    paths
}

fn resolved_drop_effect(accepted: bool, allowed: DROPEFFECT) -> DROPEFFECT {
    if accepted && (allowed.0 & DROPEFFECT_COPY.0) != 0 {
        DROPEFFECT_COPY
    } else {
        DROPEFFECT_NONE
    }
}

#[implement(IDropTarget)]
struct NotchDropTarget {
    hwnd: HWND,
    tx: Sender<AppEvent>,
    accepted: Cell<bool>,
    in_drag_out: Arc<AtomicBool>,
}

impl IDropTarget_Impl for NotchDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        if self.in_drag_out.load(Ordering::Acquire) {
            self.accepted.set(false);
            if !pdweffect.is_null() {
                unsafe {
                    *pdweffect = DROPEFFECT_NONE;
                }
            }
            return Ok(());
        }
        let allowed = if pdweffect.is_null() {
            DROPEFFECT_NONE
        } else {
            unsafe { *pdweffect }
        };
        let has_hdrop = pdataobj
            .as_ref()
            .is_some_and(|obj| unsafe { obj.QueryGetData(&hdrop_formatetc()) }.is_ok());
        let effect = resolved_drop_effect(has_hdrop, allowed);
        let accepted = effect == DROPEFFECT_COPY;
        self.accepted.set(accepted);

        if accepted {
            emit_and_wake(&self.tx, self.hwnd, AppEvent::DragEnter);
        }
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = effect;
            }
        }
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = resolved_drop_effect(self.accepted.get(), *pdweffect);
            }
        }
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if self.accepted.replace(false) {
            emit_and_wake(&self.tx, self.hwnd, AppEvent::DragLeave);
        }
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        if self.in_drag_out.load(Ordering::Acquire) {
            self.accepted.set(false);
            if !pdweffect.is_null() {
                unsafe {
                    *pdweffect = DROPEFFECT_NONE;
                }
            }
            return Ok(());
        }
        let was_accepted = self.accepted.replace(false);
        let allowed = if pdweffect.is_null() {
            DROPEFFECT_NONE
        } else {
            unsafe { *pdweffect }
        };
        let mut out_effect = DROPEFFECT_NONE;

        if resolved_drop_effect(true, allowed) == DROPEFFECT_COPY {
            let paths = extract_hdrop_paths(pdataobj.as_ref());
            if !paths.is_empty() {
                emit_and_wake(&self.tx, self.hwnd, AppEvent::FilesDropped(paths));
                out_effect = DROPEFFECT_COPY;
            } else if was_accepted {
                emit_and_wake(&self.tx, self.hwnd, AppEvent::DragLeave);
            }
        } else if was_accepted {
            emit_and_wake(&self.tx, self.hwnd, AppEvent::DragLeave);
        }

        if !pdweffect.is_null() {
            unsafe {
                *pdweffect = out_effect;
            }
        }
        Ok(())
    }
}

/// RAII registration guard that revokes `IDropTarget` from `hwnd` when dropped.
pub struct DropTargetGuard {
    hwnd: HWND,
    in_drag_out: Arc<AtomicBool>,
    _target: IDropTarget,
}

impl DropTargetGuard {
    /// Marks whether an outbound Shelf drag is active so self-drops are rejected.
    pub fn set_in_drag_out(&self, active: bool) {
        self.in_drag_out.store(active, Ordering::Release);
    }
}

impl Drop for DropTargetGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = RevokeDragDrop(self.hwnd);
        }
    }
}

/// Registers an OLE `IDropTarget` accepting `CF_HDROP` (`TYMED_HGLOBAL`) file drops on `hwnd`.
/// The caller must have initialized OLE on the current thread (e.g. `OleInitialize`).
pub fn register_drop_target(hwnd: HWND, tx: Sender<AppEvent>) -> Result<DropTargetGuard> {
    let in_drag_out = Arc::new(AtomicBool::new(false));
    let target: IDropTarget = NotchDropTarget {
        hwnd,
        tx,
        accepted: Cell::new(false),
        in_drag_out: Arc::clone(&in_drag_out),
    }
    .into();
    unsafe { RegisterDragDrop(hwnd, &target)? };
    Ok(DropTargetGuard {
        hwnd,
        in_drag_out,
        _target: target,
    })
}

#[implement(IDataObject)]
struct FileDataObject {
    hdrop_bytes: Vec<u8>,
}

impl IDataObject_Impl for FileDataObject_Impl {
    fn GetData(&self, pformatetcin: *const FORMATETC) -> Result<STGMEDIUM> {
        matches_hdrop_format(pformatetcin).map_err(Error::from_hresult)?;

        // Allocate a fresh HGLOBAL per GetData call so each caller's ReleaseStgMedium
        // owns and frees its own copy without risking a double-free.
        let hglobal = unsafe { GlobalAlloc(GHND, self.hdrop_bytes.len())? };
        let mut free_guard = GlobalFreeGuard(Some(hglobal));

        let dst = unsafe { GlobalLock(hglobal) };
        if dst.is_null() {
            return Err(Error::from_hresult(E_OUTOFMEMORY));
        }

        unsafe {
            std::ptr::copy_nonoverlapping(
                self.hdrop_bytes.as_ptr(),
                dst.cast::<u8>(),
                self.hdrop_bytes.len(),
            );
            // GlobalUnlock returns FALSE with NO_ERROR when the lock count reaches 0.
            let _ = GlobalUnlock(hglobal);
        }

        free_guard.0 = None;
        Ok(STGMEDIUM {
            tymed: TYMED_HGLOBAL.0 as u32,
            u: STGMEDIUM_0 { hGlobal: hglobal },
            pUnkForRelease: ManuallyDrop::new(None),
        })
    }

    fn GetDataHere(&self, _pformatetc: *const FORMATETC, _pmedium: *mut STGMEDIUM) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn QueryGetData(&self, pformatetc: *const FORMATETC) -> HRESULT {
        match matches_hdrop_format(pformatetc) {
            Ok(()) => S_OK,
            Err(hr) => hr,
        }
    }

    fn GetCanonicalFormatEtc(
        &self,
        pformatectin: *const FORMATETC,
        pformatetcout: *mut FORMATETC,
    ) -> HRESULT {
        if pformatectin.is_null() || pformatetcout.is_null() {
            return E_INVALIDARG;
        }
        unsafe {
            *pformatetcout = *pformatectin;
            (*pformatetcout).ptd = std::ptr::null_mut();
        }
        DATA_S_SAMEFORMATETC
    }

    fn SetData(
        &self,
        _pformatetc: *const FORMATETC,
        _pmedium: *const STGMEDIUM,
        _frelease: BOOL,
    ) -> Result<()> {
        Err(Error::from_hresult(E_NOTIMPL))
    }

    fn EnumFormatEtc(&self, dwdirection: u32) -> Result<IEnumFORMATETC> {
        if dwdirection != DATADIR_GET.0 as u32 {
            return Err(Error::from_hresult(E_NOTIMPL));
        }
        unsafe { SHCreateStdEnumFmtEtc(&[hdrop_formatetc()]) }
    }

    fn DAdvise(
        &self,
        _pformatetc: *const FORMATETC,
        _advf: u32,
        _padvsink: Ref<IAdviseSink>,
    ) -> Result<u32> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn DUnadvise(&self, _dwconnection: u32) -> Result<()> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }

    fn EnumDAdvise(&self) -> Result<IEnumSTATDATA> {
        Err(Error::from_hresult(OLE_E_ADVISENOTSUPPORTED))
    }
}

#[implement(IDropSource)]
struct FileDropSource;

impl IDropSource_Impl for FileDropSource_Impl {
    fn QueryContinueDrag(&self, fescapepressed: BOOL, grfkeystate: MODIFIERKEYS_FLAGS) -> HRESULT {
        if fescapepressed.as_bool() {
            DRAGDROP_S_CANCEL
        } else if (grfkeystate.0 & MK_LBUTTON.0) == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _dweffect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Starts an outbound OLE drag operation for `paths` allowing only
/// `DROPEFFECT_COPY | DROPEFFECT_LINK` (never `DROPEFFECT_MOVE`).
/// Returns `Ok(0)` immediately when `paths` is empty without invoking `DoDragDrop`.
pub fn start_file_drag_out(paths: &[PathBuf]) -> Result<u32> {
    if paths.is_empty() || paths.iter().all(|p| p.as_os_str().is_empty()) {
        return Ok(0);
    }

    let hdrop_bytes = pack_hdrop_bytes(paths);
    let data_object: IDataObject = FileDataObject { hdrop_bytes }.into();
    let drop_source: IDropSource = FileDropSource.into();
    let mut effect = DROPEFFECT_NONE;

    let hr = unsafe {
        DoDragDrop(
            &data_object,
            &drop_source,
            ALLOWED_DRAG_OUT_EFFECTS,
            &mut effect,
        )
    };
    if hr.is_err() {
        return Err(Error::from_hresult(hr));
    }
    Ok(effect.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    #[test]
    fn hdrop_round_trips_multiple_unicode_and_emoji_paths() {
        let paths = vec![
            PathBuf::from(r"C:\Users\user\Downloads\Materi_ドキュメント.pdf"),
            PathBuf::from(r"D:\Photos\🎉_Capture001.png"),
        ];
        let bytes = pack_hdrop_bytes(&paths);
        assert_eq!(size_of::<DROPFILES>(), 20);
        assert_eq!(unpack_hdrop_bytes(&bytes), paths);
    }

    #[test]
    fn hdrop_handles_empty_and_malformed_buffers() {
        let empty = pack_hdrop_bytes(&[]);
        assert!(empty.len() >= 22);
        assert!(unpack_hdrop_bytes(&empty).is_empty());
        assert!(unpack_hdrop_bytes(&[]).is_empty());
        assert!(unpack_hdrop_bytes(&[0u8; 10]).is_empty());
    }

    #[test]
    fn hdrop_skips_empty_entries_and_embedded_nuls() {
        let mut with_nul: Vec<u16> = r"C:\Temp\a".encode_utf16().collect();
        with_nul.push(0);
        with_nul.extend(r".txt".encode_utf16());
        let paths = vec![
            PathBuf::from(""),
            PathBuf::from(OsString::from_wide(&with_nul)),
            PathBuf::from(""),
            PathBuf::from(r"C:\Temp\b.txt"),
        ];
        let bytes = pack_hdrop_bytes(&paths);
        assert_eq!(
            unpack_hdrop_bytes(&bytes),
            vec![
                PathBuf::from(r"C:\Temp\a.txt"),
                PathBuf::from(r"C:\Temp\b.txt")
            ]
        );
    }

    #[test]
    fn start_file_drag_out_rejects_empty_paths_safely() {
        let res = start_file_drag_out(&[]);
        assert!(res.is_ok());
        assert_eq!(res.unwrap(), 0);
    }

    #[test]
    fn file_data_object_returns_distinct_hglobal_copies_and_enumerates_hdrop() {
        let paths = vec![PathBuf::from(r"C:\Temp\テスト_🎉.txt")];
        let data_object: IDataObject = FileDataObject {
            hdrop_bytes: pack_hdrop_bytes(&paths),
        }
        .into();

        let fmt = hdrop_formatetc();
        assert_eq!(unsafe { data_object.QueryGetData(&fmt) }, S_OK);

        let mut bad_fmt = fmt;
        bad_fmt.cfFormat = 1; // CF_TEXT
        assert_eq!(
            unsafe { data_object.QueryGetData(&bad_fmt) },
            DV_E_FORMATETC
        );

        let m1 = StgMediumGuard(unsafe { data_object.GetData(&fmt) }.expect("first GetData"));
        let m2 = StgMediumGuard(unsafe { data_object.GetData(&fmt) }.expect("second GetData"));
        let h1 = unsafe { m1.0.u.hGlobal };
        let h2 = unsafe { m2.0.u.hGlobal };
        assert_ne!(h1.0, h2.0, "each GetData must allocate its own HGLOBAL");

        let mut canonical = FORMATETC::default();
        assert_eq!(
            unsafe { data_object.GetCanonicalFormatEtc(&fmt, &mut canonical) },
            DATA_S_SAMEFORMATETC
        );
        assert!(canonical.ptd.is_null());

        let enum_fmt = unsafe { data_object.EnumFormatEtc(DATADIR_GET.0 as u32) }
            .expect("EnumFormatEtc should succeed");
        let mut fetched = 0u32;
        let mut out = [FORMATETC::default(); 1];
        let hr = unsafe { enum_fmt.Next(&mut out, Some(&mut fetched)) };
        assert_eq!(hr, S_OK);
        assert_eq!(fetched, 1);
        assert_eq!(out[0].cfFormat, CF_HDROP.0);
    }

    #[test]
    fn drop_source_cancels_on_escape_and_drops_on_release() {
        let src: IDropSource = FileDropSource.into();
        assert_eq!(
            unsafe { src.QueryContinueDrag(true, MK_LBUTTON) },
            DRAGDROP_S_CANCEL
        );
        assert_eq!(
            unsafe { src.QueryContinueDrag(false, MODIFIERKEYS_FLAGS(0)) },
            DRAGDROP_S_DROP
        );
        assert_eq!(unsafe { src.QueryContinueDrag(false, MK_LBUTTON) }, S_OK);
        assert_eq!(
            unsafe { src.GiveFeedback(DROPEFFECT_COPY) },
            DRAGDROP_S_USEDEFAULTCURSORS
        );
    }

    #[test]
    fn drop_target_handles_enter_over_leave_and_drop_events() {
        let (tx, rx) = mpsc::channel();
        let target: IDropTarget = NotchDropTarget {
            hwnd: HWND::default(),
            tx,
            accepted: Cell::new(false),
            in_drag_out: Arc::new(AtomicBool::new(false)),
        }
        .into();

        let paths = vec![PathBuf::from(r"C:\Temp\sample_ドキュメント.pdf")];
        let data_object: IDataObject = FileDataObject {
            hdrop_bytes: pack_hdrop_bytes(&paths),
        }
        .into();

        let mut effect = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
        let pt = POINTL { x: 0, y: 0 };
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragEnter);

        effect = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
        unsafe {
            target.DragOver(MK_LBUTTON, pt, &mut effect).unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);

        unsafe {
            target.DragLeave().unwrap();
        }
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragLeave);

        effect = DROPEFFECT_COPY;
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
            effect = DROPEFFECT_COPY;
            target
                .Drop(&data_object, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragEnter);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::FilesDropped(paths));
    }

    #[test]
    fn drop_target_respects_incoming_allowed_effect_mask() {
        const DROPEFFECT_MOVE_FLAG: DROPEFFECT = DROPEFFECT(2);
        let (tx, rx) = mpsc::channel();
        let target: IDropTarget = NotchDropTarget {
            hwnd: HWND::default(),
            tx,
            accepted: Cell::new(false),
            in_drag_out: Arc::new(AtomicBool::new(false)),
        }
        .into();

        let paths = vec![PathBuf::from(r"C:\Temp\move_only.txt")];
        let data_object: IDataObject = FileDataObject {
            hdrop_bytes: pack_hdrop_bytes(&paths),
        }
        .into();

        let pt = POINTL { x: 0, y: 0 };
        let mut effect = DROPEFFECT_MOVE_FLAG;
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(rx.try_recv().is_err());

        effect = DROPEFFECT_LINK;
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(rx.try_recv().is_err());

        // Accepted DragEnter followed by disallowed DragOver and Drop must emit DragLeave.
        effect = DROPEFFECT_COPY;
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragEnter);

        effect = DROPEFFECT_MOVE_FLAG;
        unsafe {
            target.DragOver(MK_LBUTTON, pt, &mut effect).unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);

        effect = DROPEFFECT_MOVE_FLAG;
        unsafe {
            target
                .Drop(&data_object, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragLeave);
    }

    #[test]
    fn get_canonical_format_etc_rejects_null_pointers() {
        let data_object: IDataObject = FileDataObject {
            hdrop_bytes: pack_hdrop_bytes(&[]),
        }
        .into();
        let fmt = hdrop_formatetc();
        let mut out = FORMATETC::default();

        assert_eq!(
            unsafe { data_object.GetCanonicalFormatEtc(std::ptr::null(), &mut out) },
            E_INVALIDARG
        );
        assert_eq!(
            unsafe { data_object.GetCanonicalFormatEtc(&fmt, std::ptr::null_mut()) },
            E_INVALIDARG
        );
    }

    #[test]
    fn drop_target_rejects_self_drag_when_in_drag_out_is_active() {
        let (tx, rx) = mpsc::channel();
        let in_drag_out = Arc::new(AtomicBool::new(true));
        let target: IDropTarget = NotchDropTarget {
            hwnd: HWND::default(),
            tx,
            accepted: Cell::new(false),
            in_drag_out: Arc::clone(&in_drag_out),
        }
        .into();

        let paths = vec![PathBuf::from(r"C:\Temp\self_drag.txt")];
        let data_object: IDataObject = FileDataObject {
            hdrop_bytes: pack_hdrop_bytes(&paths),
        }
        .into();

        let pt = POINTL { x: 0, y: 0 };
        let mut effect = DROPEFFECT(DROPEFFECT_COPY.0 | DROPEFFECT_LINK.0);
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(rx.try_recv().is_err());

        effect = DROPEFFECT_COPY;
        unsafe {
            target.DragOver(MK_LBUTTON, pt, &mut effect).unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);

        effect = DROPEFFECT_COPY;
        unsafe {
            target
                .Drop(&data_object, MODIFIERKEYS_FLAGS(0), pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_NONE);
        assert!(rx.try_recv().is_err());

        // Once outbound drag ends, normal external drops are accepted again.
        in_drag_out.store(false, Ordering::Release);
        effect = DROPEFFECT_COPY;
        unsafe {
            target
                .DragEnter(&data_object, MK_LBUTTON, pt, &mut effect)
                .unwrap();
        }
        assert_eq!(effect, DROPEFFECT_COPY);
        assert_eq!(rx.try_recv().unwrap(), AppEvent::DragEnter);
    }
}
