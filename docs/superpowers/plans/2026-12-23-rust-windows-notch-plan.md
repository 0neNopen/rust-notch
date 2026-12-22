# Native Rust Windows 11 Dynamic Notch & File Shelf Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Build a lean (< 35 MB idle working set), pure-native Rust Windows 11 Dynamic Notch & persisted two-way OLE File Shelf daily-driver utility (`rust-notch`) replacing Nusa, with SMTC music controls, compact system stats, primary-monitor fullscreen auto-hide, and a modular core ready for v2 shell modules.

**Architecture:** Single-threaded Win32 UI owner (`OleInitialize` STA, fixed max-bounds `WS_EX_NOREDIRECTIONBITMAP` DirectComposition overlay, tight rectangular `SetWindowRgn` synced to animated notch bounds, expanded-only `RIDEV_INPUTSINK` Raw Input for outside-click collapse) paired with `taffy` Flexbox layout and Direct2D/DirectWrite hardware rendering. Background worker threads handle WinRT SMTC events, lazy file icon extraction, and smart-polled system/fullscreen state, waking the UI via `std::sync::mpsc` + `PostMessageW(WM_APP_WAKE)`.

**Tech Stack:** Rust (2021/2024 edition, MSVC toolchain), `windows` (`0.62`, official `windows-rs` Win32/WinRT/COM/D3D11/D2D1/DWrite/DComp bindings), `taffy` (`0.7+` Flexbox/Grid), `serde` + `serde_json` + `toml`, `tracing` + `tracing-subscriber`.

**Spec:** [2026-12-23-rust-windows-notch-design.md](file:///C:/Users/user/.gemini/antigravity/brain/b90ace64-aecc-475f-8226-877999f46435/2026-12-23-rust-windows-notch-design.md)

---

## Global Constraints

- **Target OS & Hardware:** Windows 11 (26H2 x86_64), primary monitor only in v1 (`1920×1200` on Acer Aspire A514-56P, Intel Iris Xe, 8 GB RAM), `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`.
- **Resource Ceiling:** Zero WebView2/Chromium; target idle Working Set RAM `< 35 MB`; idle CPU `~0%`; zero GPU frame commits when animations are settled (`GetMessageW` idle blocking).
- **Project Location:** New git repo at `D:\rust-notch` on feature branch `feat/v1-notch` (workspace crate `rust-notch`, library modules in `src/lib.rs` for unit testing, binary entrypoint in `src/main.rs`).
- **Anti-AI-Slop Visual Craft (Reference-Faithful to Nusa, Aya Notch & Yadokari):**
  - Palette strictly locked to obsidian `#09090B`, card `#141417`, hover `#1E1E23`, 1px hairline border `rgba(255,255,255,0.08)`, primary text `#F5F5F7`, secondary `#8E8E93`, tertiary `#636366`, active/charging green `#30D158`, destructive hover red `#FF453A`.
  - Zero neon gradients, zero glowing drop-shadows, zero rainbow bars, zero Unicode emoji in UI chrome (all icons drawn as crisp Direct2D vectors or monochrome Segoe Fluent Icons glyphs), `Segoe UI Variable` typography with tabular numbers, critically damped spring (zero cartoon bounce).
- **Non-Destructive File Shelf:** Path references only (zero file duplication); removing/clearing items never touches files on disk; OLE drag-out allows `DROPEFFECT_COPY | DROPEFFECT_LINK` only (never `DROPEFFECT_MOVE`).
- **Strict State/Config Separation:** Human-edited settings live in `%APPDATA%\rust-notch\config.toml`; machine-managed Shelf persistence lives in `%APPDATA%\rust-notch\shelf.json` with atomic write (`.tmp` + rename).
- **No Global Hooks & No Focus Stealing:** Never install `WH_MOUSE_LL`; keep `WS_EX_NOACTIVATE` on the overlay; never hide or modify the Windows taskbar in v1.
- **TDD & Clean Modules:** Pure Rust logic (`config`, `shelf_store`, `core/*`, `ui/geometry`, `ui/layout`, `platform` binary/math helpers) must be unit-tested via `cargo test` before wiring unsafe Win32 calls.

## Review Focus

1. **Corrupted or hand-broken `config.toml` / `shelf.json`:** Must fall back cleanly to defaults / empty shelf without panicking, and must never overwrite a user's syntactically invalid `config.toml` (tested in Task 1 & Task 2).
2. **Adversarial File Shelf contents (long Unicode/emoji filenames, folders, 0-byte files, 25+ dropped items) across 100%/125%/150% DPI:** Header tabs (`Shelf`, `Music`, `Stats`) and action buttons (`Select`, `Clear`) must never overlap or clip outside the notch width, and cards must stay bounded inside the panel body (tested in Task 3).
3. **Missing/deleted files between restarts or mid-session before drag-out:** Startup must auto-prune nonexistent paths without touching disk; pre-drag validation must exclude newly vanished files and refuse to launch an empty `DoDragDrop` (tested in Task 2 & Task 6).
4. **Top-edge cursor pass-through jitter & drag transitions:** Brief cursor brush (< `120ms`) must not expand the notch; brief exit (< `250ms`) or active OLE drag must not collapse it; `RIDEV_INPUTSINK` Raw Input must stay active strictly while expanded (tested in Task 2).
5. **Desktop shell windows vs real primary-monitor fullscreen apps:** Full-screen `Progman` / `WorkerW` / `Shell_TrayWnd` or own overlay HWND must never trigger fullscreen auto-hide, while borderless fullscreen browsers or D3D games covering the primary monitor must hide the notch cleanly (tested in Task 8).

---

## File Structure Map

```text
D:\rust-notch\
├── Cargo.toml
├── .gitignore
├── src/
│   ├── lib.rs                 # Exports testable modules (config, shelf_store, core, ui, platform)
│   ├── main.rs                # Win32 entrypoint, single-instance mutex, thread & message loop wiring
│   ├── config.rs              # AppConfig TOML load/default (never clobbers broken user file)
│   ├── shelf_store.rs         # Atomic shelf.json persistence, dedup, startup prune, pre-drag validation
│   ├── core/
│   │   ├── mod.rs
│   │   ├── events.rs          # AppEvent (worker -> UI) & UiAction (UI -> platform) enums
│   │   ├── animation.rs       # Spring1D critically damped spring with epsilon settle detection
│   │   └── state.rs           # NotchStateMachine, ShelfItem, MediaState, StatsState
│   ├── ui/
│   │   ├── mod.rs
│   │   ├── theme.rs           # Color, radius, spacing, font tokens in logical DIPs
│   │   ├── geometry.rs        # Flush top-edge concave Bezier notch outline & SetWindowRgn bounds
│   │   ├── layout.rs          # taffy Flexbox/Grid builder -> LayoutSnapshot + HitTarget rects
│   │   └── renderer.rs        # D3D11 + DXGI SwapChain + DirectComposition + Direct2D + DirectWrite
│   └── platform/
│       ├── mod.rs
│       ├── window.rs          # PerMonitorV2 HWND, tight SetWindowRgn, expanded-only RIDEV_INPUTSINK
│       ├── drag_drop.rs       # COM IDropTarget, IDataObject (CF_HDROP), IDropSource, DoDragDrop
│       ├── icons.rs           # Lazy IShellItemImageFactory / SHGetFileInfoW BGRA thumbnail loader
│       ├── media.rs           # Background WinRT SMTC listener & playback commands
│       ├── system.rs          # Win32 CPU/RAM/Battery + primary-monitor fullscreen detector
│       └── tray.rs            # Shell_NotifyIconW menu + HKCU Run startup registry toggle
```

---

### Task 1: Toolchain Setup, Project Scaffold & TOML Config (`src/config.rs`)

**Files:**
- Create: `D:\rust-notch\Cargo.toml`
- Create: `D:\rust-notch\.gitignore`
- Create: `D:\rust-notch\src\lib.rs`
- Create: `D:\rust-notch\src\main.rs`
- Create: `D:\rust-notch\src\config.rs`

**Interfaces:**
- Consumes: None (foundation task).
- Produces:
  - `config::AppConfig` (fields: `scale: f32`, `hover_delay_ms: u64`, `collapse_delay_ms: u64`, `hide_in_fullscreen: bool`, `opacity: f32`, `default_tab: String`, `debug_log: bool`)
  - `config::ConfigLoadOutcome { config: AppConfig, parse_warning: Option<String> }`
  - `config::load_config_from_path(path: &Path) -> ConfigLoadOutcome`
  - `config::default_app_data_dir() -> PathBuf` (`%APPDATA%\rust-notch`)

- [ ] **Step 1: Install Rust (`rustup`) and verify MSVC C++ Build Tools**

Check if `rustup` / `cargo` and MSVC `link.exe` are available; if missing, install via `winget`:
- `winget install --id Rustlang.Rustup -e --accept-source-agreements --accept-package-agreements`
- If MSVC `link.exe` / Windows 11 SDK is absent, install `Microsoft.VisualStudio.2022.BuildTools` with `--override "--wait --quiet --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`.
- Verify in a fresh shell: `rustc --version; cargo --version` prints stable `x86_64-pc-windows-msvc` toolchain.

- [ ] **Step 2: Initialize git repo and scaffold `Cargo.toml` + `src/lib.rs` + `src/main.rs`**

Initialize `git init -b main` in `D:\rust-notch` (with initial root commit of `.gitignore` and `docs/`, then branch `git checkout -b feat/v1-notch`). Create `.gitignore` (`/target`, `*.log`, `.superpowers/`).
Create `Cargo.toml` with dependencies: `windows = { version = "0.62", features = [...] }` (Win32 Foundation, System_Com, System_Ole, System_Memory, System_Power, System_Registry, System_SystemInformation, System_Threading, Graphics_Direct2D, Graphics_Direct2D_Common, Graphics_Direct3D, Graphics_Direct3D11, Graphics_DirectComposition, Graphics_DirectWrite, Graphics_Dxgi, Graphics_Dxgi_Common, Graphics_Gdi, Graphics_Imaging, UI_WindowsAndMessaging, UI_Shell, UI_Input, UI_HiDpi, Media_Control, Storage_Streams, Foundation, Foundation_Collections), `taffy = "0.7"`, `serde = { version = "1", features = ["derive"] }`, `serde_json = "1"`, `toml = "0.8"`, `tracing = "0.1"`, `tracing-subscriber = "0.3"`. Add `dev-dependencies`: `tempfile = "3"`.

- [ ] **Step 3: Write failing unit tests in `src/config.rs`**

```rust
#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn missing_config_writes_default_and_returns_defaults() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let out = load_config_from_path(&path);
        assert!(out.parse_warning.is_none());
        assert_eq!(out.config.hover_delay_ms, 120);
        assert_eq!(out.config.collapse_delay_ms, 250);
        assert!(out.config.hide_in_fullscreen);
        assert!(path.exists());
    }

    #[test]
    fn corrupted_config_falls_back_without_overwriting_user_file() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        let broken = "# user comment\nhover_delay_ms = [invalid\n";
        std::fs::write(&path, broken).unwrap();

        let out = load_config_from_path(&path);
        assert!(out.parse_warning.is_some());
        assert_eq!(out.config.hover_delay_ms, 120);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
    }

    #[test]
    fn out_of_range_scale_and_opacity_are_clamped() {
        let dir = tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, "scale = 9.0\nopacity = -1.0\n").unwrap();
        let out = load_config_from_path(&path);
        assert!((out.config.scale - 1.5).abs() < f32::EPSILON);
        assert!((out.config.opacity - 0.5).abs() < f32::EPSILON);
    }
}
```

- [ ] **Step 4: Run test to verify it fails**

Run: `cargo test config::tests`
Expected: FAIL (module/functions not yet implemented).

- [ ] **Step 5: Implement `src/config.rs`**

Implement `AppConfig` (`Default`, `Serialize`, `Deserialize` with `#[serde(default)]`), `ConfigLoadOutcome`, `load_config_from_path(path: &Path) -> ConfigLoadOutcome`, and `default_app_data_dir() -> PathBuf`.
Clamp `scale` to `0.85..=1.5` and `opacity` to `0.5..=1.0`. If `path` does not exist, create parent dir and write a clean commented default `config.toml`; if parsing fails, return `AppConfig::default()` with `parse_warning = Some(...)` and never overwrite `path`.

- [ ] **Step 6: Run test to verify it passes and commit**

Run: `cargo test config::tests`
Expected: 3 passed, 0 failed.
Commit: `git add -A; git commit -m "feat: scaffold rust-notch project and TOML config"`

---

### Task 2: Persisted File Shelf Store (`src/shelf_store.rs`) & Core State Machine (`src/core/*`)

**Files:**
- Create: `src/shelf_store.rs`
- Create: `src/core/mod.rs`
- Create: `src/core/events.rs`
- Create: `src/core/animation.rs`
- Create: `src/core/state.rs`
- Modify: `src/lib.rs` (export `shelf_store` and `core`)

**Interfaces:**
- Consumes: `config::AppConfig`
- Produces:
  - `shelf_store::ShelfEntry { path: PathBuf, display_name: String, size_bytes: Option<u64>, is_dir: bool, selected: bool, icon_loaded: bool, missing: bool }`
  - `shelf_store::ShelfStore::load_and_prune(path: &Path) -> (Self, Option<String>)`
  - `shelf_store::ShelfStore::add_paths(&mut self, paths: &[PathBuf]) -> Vec<PathBuf>` (returns newly added paths for icon loading; deduplicates by canonical/case-insensitive Windows path)
  - `shelf_store::ShelfStore::remove_at(&mut self, idx: usize)` / `clear(&mut self)` / `toggle_select(&mut self, idx: usize)` / `paths_for_drag(&mut self, dragged_idx: usize) -> Vec<PathBuf>`
  - `shelf_store::ShelfStore::save_atomic(&self) -> std::io::Result<()>`
  - `core::animation::Spring1D { value: f32, target: f32, velocity: f32 }` with `step(&mut self, dt_secs: f32) -> bool` and `is_settled(&self) -> bool`
  - `core::events::{AppEvent, UiAction, MediaCommand}`
  - `core::state::{ActiveTab, NotchPhase, MediaState, StatsState, NotchState}` with `handle_event(&mut self, event: AppEvent, now_ms: u64) -> Vec<UiAction>`, `raw_input_should_be_active(&self) -> bool`, `needs_animation_tick(&self) -> bool`

- [ ] **Step 1: Write failing unit tests for `ShelfStore` in `src/shelf_store.rs`**

Pin Review Focus #1 (corrupted `shelf.json`) and Review Focus #3 (missing paths pruned on startup & excluded on pre-drag validation; zero files deleted on disk):
```rust
#[test]
fn load_and_prune_removes_missing_files_and_keeps_existing() {
    let dir = tempdir().unwrap();
    let keep = dir.path().join("keep.txt");
    let gone = dir.path().join("gone.txt");
    std::fs::write(&keep, b"hello").unwrap();
    let shelf_path = dir.path().join("shelf.json");
    std::fs::write(&shelf_path, serde_json::to_string(&vec![&keep, &gone]).unwrap()).unwrap();

    let (store, warn) = ShelfStore::load_and_prune(&shelf_path);
    assert!(warn.is_none());
    assert_eq!(store.entries().len(), 1);
    assert_eq!(store.entries()[0].path, keep);
    assert!(keep.exists());
}

#[test]
fn corrupted_shelf_json_falls_back_to_empty_without_panic() {
    let dir = tempdir().unwrap();
    let shelf_path = dir.path().join("shelf.json");
    std::fs::write(&shelf_path, "{broken json").unwrap();
    let (store, warn) = ShelfStore::load_and_prune(&shelf_path);
    assert!(warn.is_some());
    assert!(store.entries().is_empty());
}

#[test]
fn add_paths_deduplicates_case_insensitively_and_records_folders() {
    let dir = tempdir().unwrap();
    let file = dir.path().join("Doc.txt");
    let sub = dir.path().join("MyFolder");
    std::fs::write(&file, b"1234").unwrap();
    std::fs::create_dir(&sub).unwrap();
    let upper = PathBuf::from(file.to_string_lossy().to_uppercase());

    let (mut store, _) = ShelfStore::load_and_prune(&dir.path().join("shelf.json"));
    let added = store.add_paths(&[file.clone(), upper, sub.clone()]);
    assert_eq!(added.len(), 2);
    assert_eq!(store.entries().len(), 2);
    assert!(store.entries().iter().any(|e| e.is_dir && e.size_bytes.is_none()));
}

#[test]
fn paths_for_drag_uses_multi_selection_and_excludes_vanished_files() {
    let dir = tempdir().unwrap();
    let f1 = dir.path().join("a.png");
    let f2 = dir.path().join("b.png");
    std::fs::write(&f1, b"a").unwrap();
    std::fs::write(&f2, b"b").unwrap();

    let (mut store, _) = ShelfStore::load_and_prune(&dir.path().join("shelf.json"));
    store.add_paths(&[f1.clone(), f2.clone()]);
    store.toggle_select(0);
    store.toggle_select(1);
    std::fs::remove_file(&f2).unwrap();

    let drag_paths = store.paths_for_drag(0);
    assert_eq!(drag_paths, vec![f1.clone()]);
    store.clear();
    assert!(store.entries().is_empty());
    assert!(f1.exists()); // Clear NEVER deletes original disk files
}
```

- [ ] **Step 2: Write failing unit tests for `Spring1D` and `NotchState` in `src/core/`**

Pin Review Focus #4 (hover-intent `< 120ms`, collapse debounce `< 250ms`, active drag keeps expanded, Raw Input strictly active only while expanded):
```rust
#[test]
fn spring_converges_and_reports_settled() {
    let mut s = Spring1D::new(0.0);
    s.set_target(1.0);
    for _ in 0..120 { s.step(1.0 / 60.0); }
    assert!(s.is_settled());
    assert!((s.value - 1.0).abs() < 0.01);
}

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
    assert!(actions.iter().any(|a| matches!(a, UiAction::LoadShelfIcons(p) if !p.is_empty())));
}

#[test]
fn drag_enter_expands_immediately_to_shelf_and_blocks_collapse_during_drag() {
    let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
    state.handle_event(AppEvent::DragEnter, 0);
    assert_eq!(state.phase(), NotchPhase::Expanded);
    assert_eq!(state.active_tab(), ActiveTab::Shelf);
    state.handle_event(AppEvent::PointerLeave, 50);
    state.handle_event(AppEvent::Tick, 500);
    assert_eq!(state.phase(), NotchPhase::Expanded);
}

#[test]
fn fullscreen_hides_notch_and_disables_raw_input() {
    let mut state = NotchState::new(AppConfig::default(), ShelfStore::empty_in_memory());
    state.handle_event(AppEvent::DragEnter, 0);
    state.handle_event(AppEvent::FullscreenChanged(true), 100);
    assert_eq!(state.phase(), NotchPhase::Hidden);
    assert!(!state.raw_input_should_be_active());
    state.handle_event(AppEvent::FullscreenChanged(false), 200);
    assert_eq!(state.phase(), NotchPhase::Compact);
}
```

- [ ] **Step 3: Run tests to verify they fail**

Run: `cargo test shelf_store core`
Expected: FAIL.

- [ ] **Step 4: Implement `src/shelf_store.rs` and `src/core/{mod,events,animation,state}.rs`**

- `ShelfStore::save_atomic` writes to `shelf.json.tmp` in the same directory then `std::fs::rename` over `shelf.json`.
- `NotchState` tracks `icons_requested: bool` so the first time `ActiveTab::Shelf` is shown while expanded with unloaded entries, it emits `UiAction::LoadShelfIcons(paths)` (enforcing lazy icon loading).
- `NotchState` tracks `pending_hover_since: Option<u64>` and `pending_collapse_since: Option<u64>` against `config.hover_delay_ms` (default `120`) and `config.collapse_delay_ms` (default `250`).

- [ ] **Step 5: Run tests to verify they pass and commit**

Run: `cargo test shelf_store core`
Expected: All unit tests PASS.
Commit: `git add src/shelf_store.rs src/core src/lib.rs; git commit -m "feat: add persisted ShelfStore, spring animation, and NotchStateMachine"`

---

### Task 3: Concave Top-Edge Notch Geometry (`src/ui/geometry.rs`) & `taffy` Flexbox Layout (`src/ui/layout.rs`, `src/ui/theme.rs`)

**Files:**
- Create: `src/ui/mod.rs`
- Create: `src/ui/theme.rs`
- Create: `src/ui/geometry.rs`
- Create: `src/ui/layout.rs`
- Modify: `src/lib.rs` (export `ui`)

**Interfaces:**
- Consumes: `core::state::{NotchState, ActiveTab, NotchPhase}`, `shelf_store::ShelfEntry`
- Produces:
  - `ui::theme::Theme` (logical DIP constants: `MAX_CANVAS_W = 560.0`, `MAX_CANVAS_H = 240.0`, `COMPACT_W = 290.0`, `COMPACT_H = 34.0`, `EXPANDED_W = 520.0`, `EXPANDED_H = 210.0`, `EAR_RADIUS = 12.0`, `BOTTOM_RADIUS = 20.0`; strict anti-AI-slop palette: `#09090B` obsidian fill, `#141417` card surface, `#1E1E23` hover surface, `#FFFFFF14` 1px hairline border, `#F5F5F7` primary text, `#8E8E93` secondary text, `#636366` tertiary text, `#30D158` semantic green, `#FF453A` destructive red; zero neon gradients or emoji UI chrome)
  - `ui::geometry::NotchOutline { canvas_w: f32, body_left: f32, body_right: f32, body_height: f32, ear_radius: f32, bottom_radius: f32 }`
  - `ui::geometry::NotchOutline::from_progress(canvas_w: f32, expand_t: f32, scale: f32) -> Self`
  - `ui::geometry::NotchOutline::outer_bounds_px(&self, dpi_scale: f32) -> (i32, i32, i32, i32)` (`(left, top=0, right, bottom)` for `CreateRectRgn`)
  - `ui::layout::{RectDip, HitTarget, LayoutItem, LayoutSnapshot}`
  - `ui::layout::compute_layout(state: &NotchState, outline: &NotchOutline, scale: f32) -> LayoutSnapshot`
  - `ui::layout::hit_test(snapshot: &LayoutSnapshot, x_dip: f32, y_dip: f32) -> Option<HitTarget>`
  - `ui::layout::format_file_size(bytes: Option<u64>, is_dir: bool) -> String`

- [ ] **Step 1: Write failing unit tests in `src/ui/geometry.rs` and `src/ui/layout.rs`**

Pin Review Focus #2 (zero header overlap across 100%/125%/150% DPI & 25 long Unicode/emoji filenames + folders):
```rust
#[test]
fn notch_outline_is_flush_top_and_centered_with_ears_inside_outer_bounds() {
    let o = NotchOutline::from_progress(560.0, 0.0, 1.0);
    let (l, t, r, b) = o.outer_bounds_px(1.25);
    assert_eq!(t, 0);
    assert!(l >= 0 && r <= (560.0 * 1.25) as i32);
    assert!(b > 0);
}

#[test]
fn expanded_shelf_header_never_overlaps_across_dpi_and_scales() {
    for scale in [0.85_f32, 1.0, 1.25, 1.5] {
        let state = NotchState::fixture_expanded_shelf_with_25_long_unicode_items();
        let outline = NotchOutline::from_progress(Theme::MAX_CANVAS_W * scale, 1.0, scale);
        let snap = compute_layout(&state, &outline, scale);
        let header: Vec<RectDip> = snap.header_hit_rects();
        assert_eq!(header.len(), 5); // Shelf, Music, Stats, Select, Clear
        for (i, r) in header.iter().enumerate() {
            assert!(r.w > 0.0 && r.h > 0.0);
            assert!(r.x >= outline.body_left && r.x + r.w <= outline.body_right);
            for other in &header[i + 1..] {
                assert!(!r.overlaps(other), "header overlap at scale {scale}: {r:?} vs {other:?}");
            }
        }
    }
}

#[test]
fn shelf_cards_stay_within_panel_clip_and_format_folders_and_zero_bytes() {
    assert_eq!(format_file_size(None, true), "Folder");
    assert_eq!(format_file_size(Some(0), false), "0 B");
    assert_eq!(format_file_size(Some(1_887_436), false), "1.8 MB");
}
```

- [ ] **Step 2: Run tests to verify they fail**

Run: `cargo test ui::`
Expected: FAIL.

- [ ] **Step 3: Implement `src/ui/theme.rs`, `src/ui/geometry.rs`, and `src/ui/layout.rs`**

- `geometry.rs`: Computes centered body `[body_left, body_right]` plus outward concave ear spans `[body_left - ear_radius, body_right + ear_radius]` so `outer_bounds_px` encloses the full concave curve cleanly without clipping anti-aliased pixels.
- `layout.rs`: Uses `taffy::TaffyTree` with a root column inside `[body_left + pad, body_right - pad]`:
  - Row 1 (Header): `flex_direction: Row`, `justify_content: SpaceBetween`, `align_items: Center`, left group (`gap: 6px`: `Shelf`, `Music`, `Stats`), right group (`gap: 6px`: `Select`, `Clear`).
  - Row 2 (Body): `flex_grow: 1.0`, `overflow: Hidden` — builds `Shelf` grid (scroll offset supported via `state.shelf_scroll_y`), `Music` horizontal row (album art + metadata + Prev/Play/Next), or `Stats` vertical cards.

- [ ] **Step 4: Run tests to verify they pass and commit**

Run: `cargo test ui::`
Expected: All geometry & anti-overlap layout tests PASS.
Commit: `git add src/ui src/lib.rs; git commit -m "feat: add concave notch geometry and taffy flexbox layout engine"`

---

### Task 4: Win32 Transparent Overlay Window, Tight `SetWindowRgn` & Expanded-Only Raw Input (`src/platform/window.rs`)

**Files:**
- Create: `src/platform/mod.rs`
- Create: `src/platform/window.rs`
- Modify: `src/lib.rs` (export `platform`)

**Interfaces:**
- Consumes: `core::events::AppEvent`, `ui::geometry::NotchOutline`
- Produces:
  - `platform::window::WM_APP_WAKE: u32`
  - `platform::window::PrimaryMonitorInfo { left: i32, top: i32, width: i32, height: i32, dpi: u32 }`
  - `platform::window::compute_overlay_window_rect(mon: PrimaryMonitorInfo, max_w_dip: f32, max_h_dip: f32) -> (i32, i32, i32, i32)`
  - `platform::window::OverlayWindow::create(tx: Sender<AppEvent>, max_w_dip: f32, max_h_dip: f32) -> windows::core::Result<Self>`
  - `platform::window::OverlayWindow::hwnd(&self) -> HWND`
  - `platform::window::OverlayWindow::dpi_scale(&self) -> f32`
  - `platform::window::OverlayWindow::apply_region(&self, rect_px: (i32, i32, i32, i32))` (calls `CreateRectRgn` + `SetWindowRgn(..., FALSE)`)
  - `platform::window::OverlayWindow::set_visible(&self, visible: bool)` (`SW_SHOWNOACTIVATE` / `SW_HIDE`)
  - `platform::window::OverlayWindow::set_raw_input_enabled(&self, enabled: bool)` (registers/unregisters `RIDEV_INPUTSINK` mouse device strictly when expanded)
  - `platform::window::OverlayWindow::set_frame_timer(&self, active: bool)` (`SetTimer` 16ms when animating / `KillTimer` when settled)
  - `platform::window::acquire_single_instance_mutex() -> Option<HANDLE>`

- [ ] **Step 1: Write failing unit tests for pure window math in `src/platform/window.rs`**

```rust
#[test]
fn overlay_rect_centers_on_primary_monitor_at_top_edge_across_dpi() {
    let mon = PrimaryMonitorInfo { left: 0, top: 0, width: 1920, height: 1200, dpi: 120 }; // 125%
    let (x, y, w, h) = compute_overlay_window_rect(mon, 560.0, 240.0);
    assert_eq!(y, 0);
    assert_eq!(w, 700);
    assert_eq!(h, 300);
    assert_eq!(x, (1920 - 700) / 2);
}

#[test]
fn point_inside_region_check_detects_outside_click() {
    assert!(!is_screen_point_inside_notch((100, 500), (610, 0), (140, 0, 560, 260)));
    assert!(is_screen_point_inside_notch((900, 100), (610, 0), (140, 0, 560, 260)));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test platform::window::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/platform/window.rs`**

- Call `SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2)` before window creation.
- Create window with `WS_POPUP` and `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`.
- Handle `WM_MOUSEMOVE` + `TrackMouseEvent(TME_LEAVE)` → `AppEvent::PointerMove` / `AppEvent::PointerLeave`; `WM_LBUTTONDOWN` / `WM_LBUTTONUP` → pointer down/up for click & drag-threshold detection; `WM_MOUSEWHEEL` → shelf scroll; `WM_INPUT` → check `RI_MOUSE_LEFT_BUTTON_DOWN | RI_MOUSE_RIGHT_BUTTON_DOWN` and cursor pos via `GetCursorPos` to emit `AppEvent::OutsideClick` when outside current region; `WM_DPICHANGED` & `WM_DISPLAYCHANGE` → recenter on primary monitor and emit `AppEvent::DisplayChanged(dpi_scale)`.
- Keep `apply_region` skipping redundant `SetWindowRgn` calls when `(l, t, r, b)` hasn't changed.

- [ ] **Step 4: Run test to verify it passes and commit**

Run: `cargo test platform::window::tests`
Expected: PASS.
Commit: `git add src/platform src/lib.rs; git commit -m "feat: add Win32 DirectComposition overlay window with tight SetWindowRgn and Raw Input"`

---

### Task 5: Direct3D11 + Direct2D + DirectWrite + DirectComposition Renderer (`src/ui/renderer.rs`)

**Files:**
- Create: `src/ui/renderer.rs`
- Modify: `src/ui/mod.rs` (export `renderer`)

**Interfaces:**
- Consumes: `ui::geometry::NotchOutline`, `ui::layout::LayoutSnapshot`, `ui::theme::Theme`, `core::state::NotchState`
- Produces:
  - `ui::renderer::Renderer::new(hwnd: HWND, width_px: u32, height_px: u32, dpi_scale: f32) -> windows::core::Result<Self>`
  - `ui::renderer::Renderer::resize(&mut self, width_px: u32, height_px: u32, dpi_scale: f32) -> windows::core::Result<()>`
  - `ui::renderer::Renderer::upload_rgba_bitmap(&mut self, key: &str, width: u32, height: u32, bgra_premul: &[u8])` (LRU-capped cache for file icons & album art)
  - `ui::renderer::Renderer::render(&mut self, state: &NotchState, outline: &NotchOutline, layout: &LayoutSnapshot) -> windows::core::Result<()>`

- [ ] **Step 1: Write failing unit tests for concave Bezier path vertices and bitmap LRU eviction in `src/ui/renderer.rs`**

```rust
#[test]
fn icon_cache_evicts_oldest_when_over_capacity() {
    let mut cache = IconCacheTracker::new(2);
    cache.touch("a"); cache.touch("b"); cache.touch("c");
    assert!(!cache.contains("a"));
    assert!(cache.contains("b") && cache.contains("c"));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test ui::renderer::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/ui/renderer.rs`**

- Initialize `D3D11CreateDevice` (`D3D11_CREATE_DEVICE_BGRA_SUPPORT`), `CreateSwapChainForComposition` (`DXGI_FORMAT_B8G8R8A8_UNORM`, `DXGI_ALPHA_MODE_PREMULTIPLIED`, `BufferCount: 2`, `DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL`), `DCompositionCreateDevice` + `CreateTargetForHwnd(hwnd, true)` + root visual `SetContent(&swap_chain)`.
- Create `ID2D1Factory1`, `ID2D1DeviceContext` bound to the swap chain backbuffer, and `IDWriteFactory` (`Segoe UI Variable` with `Segoe UI` fallback + `CreateEllipsisTrimmingSign` so long filenames truncate cleanly with `…`).
- Build the seamless top-edge `ID2D1PathGeometry` from `NotchOutline`: start `(body_left - ear, 0)` → top-left concave Bezier down to `(body_left, ear)` → vertical line to bottom-left arc → bottom edge → bottom-right arc → vertical line up to `(body_right, ear)` → top-right concave Bezier out to `(body_right + ear, 0)` → close flush along `y = 0`.
- Render obsidian fill (`#09090B`) + razor-thin 1px hairline border (`rgba(255,255,255,0.08)`), clip contents to notch geometry (`PushLayer`), draw compact pill or expanded header + active tab (`Shelf` with clean dashed drop-zone highlight, icon bitmaps, ellipsis truncation, subtle selection ring, crisp vector `×`; `Music` with rounded album art & Direct2D vector prev/play/pause/next glyphs; `Stats` with clean monochrome/semantic progress bars and tabular figures). Zero Unicode emoji chrome, zero neon gradients, zero glowing shadows.
- Call `swap_chain.Present(1, 0)` and `dcomp_device.Commit()` ONLY inside `render()`. Handle `DXGI_ERROR_DEVICE_REMOVED` by recreating device resources cleanly.

- [ ] **Step 4: Run tests and verify compilation**

Run: `cargo test ui::renderer::tests; cargo check`
Expected: PASS and clean build.
Commit: `git add src/ui/renderer.rs src/ui/mod.rs; git commit -m "feat: implement DirectComposition + Direct2D/DirectWrite notch renderer"`

---

### Task 6: Two-Way Windows OLE Drag-and-Drop (`src/platform/drag_drop.rs`) & Lazy Icon Loader (`src/platform/icons.rs`)

**Files:**
- Create: `src/platform/drag_drop.rs`
- Create: `src/platform/icons.rs`
- Modify: `src/platform/mod.rs` (export `drag_drop`, `icons`)

**Interfaces:**
- Consumes: `core::events::AppEvent`, `shelf_store::ShelfStore::paths_for_drag`
- Produces:
  - `platform::drag_drop::pack_hdrop_bytes(paths: &[PathBuf]) -> Vec<u8>` (pure-Rust `DROPFILES` + UTF-16 double-NUL encoder)
  - `platform::drag_drop::unpack_hdrop_bytes(bytes: &[u8]) -> Vec<PathBuf>` (pure-Rust decoder for test round-trips)
  - `platform::drag_drop::DropTargetGuard` (`register_drop_target(hwnd: HWND, tx: Sender<AppEvent>) -> Result<DropTargetGuard>`, revokes on `Drop`)
  - `platform::drag_drop::start_file_drag_out(paths: &[PathBuf]) -> windows::core::Result<u32>` (builds `#[implement(IDataObject)]` + `#[implement(IDropSource)]`, calls `DoDragDrop` with `DROPEFFECT_COPY | DROPEFFECT_LINK`)
  - `platform::icons::IconWorker::spawn(hwnd: HWND, tx: Sender<AppEvent>) -> Self` with `request_icons(&self, paths: Vec<PathBuf>)` (extracts 48×48 premultiplied BGRA via `IShellItemImageFactory` with `SHGetFileInfoW` fallback on background COM thread)

- [ ] **Step 1: Write failing unit tests for `CF_HDROP` `DROPFILES` packing/unpacking in `src/platform/drag_drop.rs`**

Pin Review Focus #2 (Unicode/emoji paths) and Review Focus #3 (empty path list guard):
```rust
#[test]
fn hdrop_round_trips_multiple_unicode_and_emoji_paths() {
    let paths = vec![
        PathBuf::from(r"C:\Users\user\Downloads\Materi_ドキュメント.pdf"),
        PathBuf::from(r"D:\Photos\🎉_Capture001.png"),
    ];
    let bytes = pack_hdrop_bytes(&paths);
    assert_eq!(unpack_hdrop_bytes(&bytes), paths);
}

#[test]
fn start_file_drag_out_rejects_empty_paths_safely() {
    let res = start_file_drag_out(&[]);
    assert!(res.is_ok());
    assert_eq!(res.unwrap(), 0); // DROPEFFECT_NONE, never calls DoDragDrop on empty payload
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test platform::drag_drop::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/platform/drag_drop.rs` and `src/platform/icons.rs`**

- Use modern `windows-rs` `#[implement(IDropTarget)]` + `impl IDropTarget_Impl for NotchDropTarget_Impl` (remember `Ref<IDataObject>` parameter pattern!).
- On `DragEnter`: query `IDataObject::QueryGetData` for `CF_HDROP` (`TYMED_HGLOBAL`). If present, send `AppEvent::DragEnter` + `PostMessageW(WM_APP_WAKE)` and return `DROPEFFECT_COPY`.
- On `Drop`: extract file paths via `DragQueryFileW`, send `AppEvent::FilesDropped(paths)` + `PostMessageW(WM_APP_WAKE)`.
- On `start_file_drag_out`: if `paths.is_empty()`, return `Ok(0)` immediately; otherwise allocate `GlobalAlloc(GHND, bytes.len())` with `pack_hdrop_bytes(paths)`, serve it from `#[implement(IDataObject)]` (`GetData`, `QueryGetData`, `EnumFormatEtc` via `SHCreateStdEnumFmtEtc`), implement `#[implement(IDropSource)]` (`QueryContinueDrag`, `GiveFeedback`), and invoke `DoDragDrop(..., DROPEFFECT_COPY | DROPEFFECT_LINK)`.
- In `icons.rs`: spawn background worker calling `CoInitializeEx(COINIT_APARTMENTTHREADED)`, convert each path via `SHCreateItemFromParsingName` -> `IShellItemImageFactory::GetImage((48,48), SIIGBF_RESIZETOFIT)` -> `GetDIBits` 32-bit premultiplied BGRA (fallback `SHGetFileInfoW`), and send `AppEvent::IconLoaded { path, width, height, bgra }` back to UI.

- [ ] **Step 4: Run tests to verify pass and commit**

Run: `cargo test platform::drag_drop::tests; cargo check`
Expected: PASS.
Commit: `git add src/platform/drag_drop.rs src/platform/icons.rs src/platform/mod.rs; git commit -m "feat: add two-way OLE drag-and-drop and lazy Windows file icon loader"`

---

### Task 7: Windows SMTC Music Controller (`src/platform/media.rs`)

**Files:**
- Create: `src/platform/media.rs`
- Modify: `src/platform/mod.rs` (export `media`)

**Interfaces:**
- Consumes: `core::events::{AppEvent, MediaCommand}`, `core::state::MediaState`
- Produces:
  - `platform::media::MediaWorker::spawn(hwnd: HWND, tx: Sender<AppEvent>) -> Self`
  - `platform::media::MediaWorker::send_command(&self, cmd: MediaCommand)`
  - `platform::media::format_compact_track(title: &str, artist: &str, max_chars: usize) -> String`

- [ ] **Step 1: Write failing unit tests for track label formatting in `src/platform/media.rs`**

```rust
#[test]
fn compact_track_handles_unicode_and_missing_artist() {
    assert_eq!(format_compact_track("Uptown Funk", "Mark Ronson", 16), "Uptown Funk — M…");
    assert_eq!(format_compact_track("Lofi Beats", "", 20), "Lofi Beats");
    assert_eq!(format_compact_track("", "", 20), "");
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test platform::media::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/platform/media.rs`**

- Background worker thread calls `RoInitialize(RO_INIT_MULTITHREADED)` (or `CoInitializeEx(COINIT_MULTITHREADED)`), awaits `GlobalSystemMediaTransportControlsSessionManager::RequestAsync()`, binds `CurrentSessionChanged`, `MediaPropertiesChanged`, and `PlaybackInfoChanged` TypedEventHandlers.
- Reads title, artist, source app ID, playback status (`Playing`/`Paused`), and decodes `Thumbnail` `IRandomAccessStreamReference` via WinRT `BitmapDecoder` (`BitmapPixelFormat::Bgra8`, `BitmapAlphaMode::Premultiplied`) so Direct2D can upload it directly.
- Handles `MediaCommand::{TogglePlayPause, Next, Previous}` via `TryTogglePlayPauseAsync`, `TrySkipNextAsync`, `TrySkipPreviousAsync` (ignoring errors gracefully when no session is active).

- [ ] **Step 4: Run tests and verify compilation**

Run: `cargo test platform::media::tests; cargo check`
Expected: PASS.
Commit: `git add src/platform/media.rs src/platform/mod.rs; git commit -m "feat: add WinRT SMTC background music listener and controls"`

---

### Task 8: Pure Win32 System Stats, Primary-Monitor Fullscreen Auto-Hide & System Tray (`src/platform/system.rs`, `src/platform/tray.rs`)

**Files:**
- Create: `src/platform/system.rs`
- Create: `src/platform/tray.rs`
- Modify: `src/platform/mod.rs` (export `system`, `tray`)

**Interfaces:**
- Consumes: `core::events::AppEvent`, `core::state::StatsState`
- Produces:
  - `platform::system::compute_cpu_percent(prev_idle: u64, prev_kernel: u64, prev_user: u64, cur_idle: u64, cur_kernel: u64, cur_user: u64) -> f32`
  - `platform::system::is_window_fullscreen_candidate(class_name: &str, win_rect: (i32,i32,i32,i32), primary_rect: (i32,i32,i32,i32), is_own_hwnd: bool, is_visible: bool) -> bool`
  - `platform::system::SystemWorker::spawn(hwnd: HWND, tx: Sender<AppEvent>, stats_active: Arc<AtomicBool>, hide_in_fullscreen: Arc<AtomicBool>) -> Self`
  - `platform::tray::{TrayIcon, TrayCommand, WM_APP_TRAY}` (`TrayIcon::create(hwnd)`, `show_context_menu`, `is_autostart_enabled()`, `set_autostart_enabled(bool)`)

- [ ] **Step 1: Write failing unit tests in `src/platform/system.rs`**

Pin Review Focus #5 (desktop shell windows never trigger fullscreen; real borderless fullscreen browser/game covering primary monitor does):
```rust
#[test]
fn cpu_percent_computes_delta_and_handles_zero_elapsed() {
    assert_eq!(compute_cpu_percent(100, 200, 100, 100, 200, 100), 0.0);
    // total = (kernel-prev_kernel)+(user-prev_user) = 100+100=200; idle delta=50 => busy=150/200=75%
    assert!((compute_cpu_percent(0, 0, 0, 50, 100, 100) - 75.0).abs() < 0.01);
}

#[test]
fn fullscreen_candidate_ignores_desktop_shell_and_own_window() {
    let mon = (0, 0, 1920, 1200);
    assert!(!is_window_fullscreen_candidate("Progman", mon, mon, false, true));
    assert!(!is_window_fullscreen_candidate("WorkerW", mon, mon, false, true));
    assert!(!is_window_fullscreen_candidate("Shell_TrayWnd", mon, mon, false, true));
    assert!(!is_window_fullscreen_candidate("Chrome_WidgetWin_1", mon, mon, true, true));
    assert!(is_window_fullscreen_candidate("Chrome_WidgetWin_1", mon, mon, false, true));
    assert!(!is_window_fullscreen_candidate("Chrome_WidgetWin_1", (0, 0, 1920, 1152), mon, false, true));
}
```

- [ ] **Step 2: Run test to verify it fails**

Run: `cargo test platform::system::tests`
Expected: FAIL.

- [ ] **Step 3: Implement `src/platform/system.rs` and `src/platform/tray.rs`**

- `system.rs`: Uses `GetSystemTimes`, `GlobalMemoryStatusEx`, `GetSystemPowerStatus`, and primary-monitor fullscreen detection (`SHQueryUserNotificationState` + foreground HWND rect vs primary monitor rect filtered by `is_window_fullscreen_candidate`). Polls fullscreen every `750ms`, clock/battery every `5s` (or minute boundary), and CPU/RAM every `1.5s` **only when `stats_active` atomic flag is true**.
- `tray.rs`: Registers `Shell_NotifyIconW` with tooltip `"Rust Notch"`, popup menu (`Show / Hide Notch`, `Start with Windows` checked toggle, `Open Config`, `Exit`), and reads/writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RustNotch`. Removes tray icon cleanly in `Drop`.

- [ ] **Step 4: Run tests and verify compilation**

Run: `cargo test platform::system::tests; cargo check`
Expected: PASS.
Commit: `git add src/platform/system.rs src/platform/tray.rs src/platform/mod.rs; git commit -m "feat: add Win32 stats, primary fullscreen detector, and system tray"`

---

### Task 9: End-to-End Wiring (`src/main.rs`), Release Tuning & Daily-Driver Verification

**Files:**
- Modify: `src/main.rs`
- Modify: `Cargo.toml` (add `[profile.release]` tuning)

**Interfaces:**
- Consumes: All modules from Tasks 1–8 (`config`, `shelf_store`, `core`, `ui`, `platform`).
- Produces: Final release binary `target\release\rust-notch.exe`.

- [ ] **Step 1: Configure `[profile.release]` in `Cargo.toml`**

Add:
```toml
[profile.release]
lto = true
codegen-units = 1
strip = true
opt-level = "s"
panic = "abort"
```

- [ ] **Step 2: Wire complete application lifecycle in `src/main.rs`**

- Enforce single instance via `acquire_single_instance_mutex()` (exit cleanly if already running).
- Initialize optional `tracing` logger (to `%LOCALAPPDATA%\rust-notch\debug.log` only when `config.debug_log == true`).
- Load `config.toml` and `shelf.json` (`ShelfStore::load_and_prune`).
- Call `OleInitialize(None)`, create `OverlayWindow`, `Renderer`, `TrayIcon`, `register_drop_target`, and spawn `MediaWorker`, `IconWorker`, and `SystemWorker`.
- Run Win32 message loop (`GetMessageW` / `TranslateMessage` / `DispatchMessageW`):
  - Drain `AppEvent` channel on `WM_APP_WAKE`, feed `NotchState::handle_event`, execute returned `UiAction`s (`LoadShelfIcons`, `SendMediaCommand`, `StartDragOut`, `ToggleRawInput`, `SetWindowVisible`, `OpenConfig`, `ToggleAutostart`, `Exit`).
  - Sync `OverlayWindow::set_frame_timer(state.needs_animation_tick())`, `apply_region(outline.outer_bounds_px(dpi_scale))`, and invoke `renderer.render(...)` strictly on dirty state or active animation ticks.
  - Ensure `OleUninitialize()` and `Drop` guards cleanly release COM/tray handles on exit.

- [ ] **Step 3: Run full test suite, clippy, and release build**

Run:
```powershell
cargo test; cargo clippy -- -D warnings; cargo build --release
```
Expected: All tests PASS, zero clippy warnings, `target\release\rust-notch.exe` builds cleanly (~2–5 MB).

- [ ] **Step 4: Live verification on this Windows 11 laptop**

Temporarily close `nusa.exe` (if running) so notches don't collide, launch `target\release\rust-notch.exe`, and measure + verify:
1. **RAM & CPU Check:** Inspect `WorkingSet64` and idle CPU via PowerShell `Get-Process rust-notch` after 10 seconds idle → Expected: **Working Set `< 35 MB`**, **0% idle CPU**, **zero `msedgewebview2` child processes**.
2. **Visual & Anti-AI-Slop Screenshot Check:** Capture desktop screenshots of the rendered notch (both Compact idle pill and Expanded Shelf/Music/Stats tabs) and visually inspect them to verify flush `y = 0` concave ears, restrained obsidian/monochrome Nusa+Yadokari craft (zero neon/emoji AI-slop), crisp text truncation, zero `Shelf`/`Select` overlap, and cross-process click-through on Brave tabs directly beside the idle pill without stealing focus.
3. **File Shelf End-to-End Check:** Drag a file from Explorer onto the top notch → auto-expands to `Shelf` tab with real icon, zero `Shelf`/`Select` text overlap; drag file *out* into Explorer or Brave; restart `rust-notch.exe` → parked file persists and lazy-loads icon on expand; click `Clear` → list clears while original file on disk remains untouched.
4. **Music, Stats, Fullscreen & Tray Check:** Play/pause media in Brave/Spotify via `Music` tab; verify `Stats` shows live CPU/RAM/battery; make YouTube/Brave fullscreen → notch hides and restores cleanly on exit; exit cleanly via tray menu.

- [ ] **Step 5: Final commit**

Commit: `git add -A; git commit -m "feat: wire end-to-end rust-notch v1 daily driver and release profile"`
