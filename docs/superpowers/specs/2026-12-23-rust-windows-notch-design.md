# Design Document: Native Rust Windows 11 Dynamic Notch & File Shelf

**Date:** 2026-12-23  
**Status:** Approved & In Implementation  
**Project Directory:** `D:\rust-notch`  
**Project Size:** Full Project (Modular Core + v1 Daily-Driver Notch, expandable to v2 Shell Modules)

---

## 1. Intent & The Why

Build a personal **daily-driver Windows 11 desktop utility** in **Rust**, serving two equal goals:

1. **Practical daily driver on constrained hardware:** Replace **Nusa** (`nusa.exe`, currently running on the user's laptop at ~18 MB working set RAM) without paywalled PRO features and without UI layout defects (such as Nusa's `Shelf` title colliding with its `Select` button).
2. **Hands-on learning vehicle for Rust + Windows internals:** Learn real Win32, COM, OLE Drag-and-Drop, DirectComposition, Direct2D/DirectWrite, and WinRT APIs through a genuine desktop tool used every day.

### Inspiration & Reference Context
- **Nusa (`nusa.exe` v1.3.2):** Seamless top-edge screen notch aesthetic (flush with the top bezel) and temporary **File Shelf** drag-and-drop workflow, plus proof that native DirectComposition + Direct2D stays around ~18 MB RAM on Windows 11.
- **Aya Notch:** Compact music controls, live system stats, and rich notch panels.
- **Yadokari (v2 aspiration):** macOS-style translucent Glass Dock, Top Menu Bar, Spotlight launcher, Control Center, and AirPods battery card.

---

## 2. Target Environment & Constraints

- **Machine:** Acer Aspire A514-56P, Windows 11 Home Single Language (26H2) x86_64.
- **Display (v1 Scope):** **Primary monitor only** (1920×1200, 16:10 on this laptop), resilient to DPI scaling changes (100%, 125%, 150%), resolution changes, and primary-monitor switches (`WM_DISPLAYCHANGE`, `WM_DPICHANGED`).
- **Hardware Budget:** Intel Core i5-1335U, Intel Iris Xe integrated GPU, **8 GB total RAM (~7.9 GB usable, typically 7.1–7.4 GB already occupied during normal work)**.
- **Strict Performance Constraint:** No WebView2/Chromium/Electron runtime. Idle RAM working set must stay lean (target **< 35 MB**), idle CPU near **0%**, and **zero GPU frame commits** when animations are settled.
- **Toolchain Constraint:** Rust (`rustup`, `rustc`, `cargo`) and MSVC C++ Build Tools are not yet installed on this machine; installing them is Phase 0 before building.
- **Distribution Constraint:** Personal daily driver first (no Microsoft Store submission, MSIX packaging, or commercial code signing required in v1).

---

## 3. Goals, Non-Goals, and Anti-Goals

### Goals (v1 — Complete Daily-Driver Replacement for Nusa)
1. **Seamless Top-Edge Dynamic Notch (Primary Monitor):** Anchored flush to `y = 0` at top-center of the primary monitor, with outward concave top-corner curves ("ears") merging visually into the laptop's top bezel and smoothly rounded bottom corners.
2. **Fluid, Non-Intrusive Interaction:** Compact idle pill expands smoothly on hover (with brief hover-intent delay so moving to browser tabs doesn't constantly trigger it) or click, and collapses smoothly on mouse leave or outside click.
3. **Two-Way Persisted Windows OLE File Shelf:**
   - Drag single or multiple files/folders *from* Windows Explorer (or desktop) onto the top notch → notch auto-expands on drag-hover to reveal the Shelf drop zone → stores path references with real Windows file icons/thumbnails, truncated names, and formatted file sizes.
   - Responsive Flexbox/Grid layout (`taffy`) guaranteeing header labels, tabs, and action buttons (`Select`, `Clear`) never overlap at any DPI or width.
   - Multi-select mode (`Select`), individual removal, and `Clear all`.
   - Drag single or multiple selected files *out* of the Shelf via Windows OLE (`DoDragDrop`) directly into Explorer, browsers (e.g., WhatsApp Web upload), or other desktop apps.
   - **Persists across restarts/reboots** in a dedicated state file (`shelf.json`), automatically pruning missing paths on startup and lazy-loading file icons on first Shelf expand.
4. **Music Controls (Windows SMTC):** Display currently playing media (Spotify, Brave/Chrome, etc.) — album art, track title, artist, playback status — with working Play/Pause, Previous, and Next controls.
5. **Compact System & Time Info:** Live clock/date, battery level + charging indicator, CPU% and RAM% readout (summary in idle pill and detailed view in `Stats` tab).
6. **Fullscreen Auto-Hide (Primary Monitor):** Automatically hide the notch when a fullscreen game, video, or presentation is active on the primary monitor, and restore it when fullscreen ends.
7. **System Tray Control & Clean Lifecycle:** Minimal Win32 system tray icon (`Shell_NotifyIconW`) offering Show/Hide, Start with Windows toggle (`HKCU\...\Run`), Open Config, and Exit.
8. **Modular Core Ready for v2:** Clean architectural boundaries separating Windows platform services, application state, layout, and rendering so future v2 modules (Glass Dock, Control Center, Spotlight, Lyrics, etc.) can plug in cleanly.

### Non-Goals (Deferred to v2+)
- Multi-monitor notch instances or user-selectable secondary monitor targeting.
- Glass Dock / Windows Taskbar hiding or replacement (`Shell_TrayWnd`, `SHAppBarMessage`, `DwmRegisterThumbnail`).
- Top Menu Bar, Spotlight launcher, Control Center flyout (Wi-Fi/BT/Volume/Brightness).
- Synchronized live lyrics (LRCLIB), Pomodoro timer, prayer times, water reminder, clipboard history, teleprompter, AI chat, depth-effect desktop clock, or AirPods BLE popup.
- Windows notification interception (`UserNotificationListener`, which requires MSIX/Sparse Package identity).
- Custom DXGI desktop-duplication "Liquid Glass" refraction shaders.
- Dedicated GUI Settings window (v1 uses a human-editable `config.toml` + system tray toggles; GUI Settings window is v2).
- Cross-platform support (Windows 11 only).

### Anti-Goals (Failure Modes to Actively Prevent)
- **RAM / GPU bloat:** Never embed WebView2/Chromium, and never run an unconditional 60 FPS render loop when nothing is animating.
- **Click or drag hijacking:** Never block cross-process mouse clicks or Explorer drags over browser tabs, window titlebars, or content outside the active notch bounds.
- **Global input hooks / anti-cheat friction:** Never install a permanent system-wide `WH_MOUSE_LL` hook that can stall the desktop cursor or conflict with game anti-cheat.
- **Focus stealing:** Passive hover, media button clicks, or dragging into the notch must not steal keyboard focus from the user's active window (`WS_EX_NOACTIVATE`).
- **Layout collisions:** Zero hand-coded overlapping text/button coordinates across DPI scales.
- **Destructive File Shelf behavior:** Never copy large files to temp storage, and **never** delete or move original files on disk when removing/clearing items or dragging them out (default drag-out effect is Copy/Link, never destructive Move).
- **Destructive OS state:** Never leave taskbar or desktop unusable if the process crashes or exits unexpectedly (v1 does not touch taskbar visibility).

---

## 4. Approaches Considered

Two approaches were eliminated early:
- **Tauri / WebView2:** Rejected because persistent WebView2 processes add ~150–300+ MB RAM on an 8 GB machine already near capacity, and hide Windows graphics/windowing internals behind HTML/CSS.
- **GPUI (Zed):** Rejected because its API is tightly coupled to Zed's editor architecture and poorly suited for custom Win32 overlays and COM OLE drag-and-drop.

Three viable native Rust approaches were evaluated:

| Approach | Idle RAM (Est.) | Key Strengths | Key Trade-Offs |
| :--- | :--- | :--- | :--- |
| **1. Pure Native Windows: `windows-rs` (Win32 + DirectComposition + Direct2D/DirectWrite) + `taffy` [PICKED]** | **~15–30 MB** | Matches `nusa.exe`'s native graphics stack (`dcomp` + `d2d1` + `ole32`); direct control over `WndProc` for kernel-level region hit-testing and two-way OLE `IDropTarget`/`DoDragDrop`; Flexbox layout via `taffy` eliminates overlap bugs; maximum Windows internals learning; clean path to v2 DWM/D3D11 features. | Must build lightweight custom UI primitives (buttons, cards, hover/press states, spring animation) rather than using off-the-shelf widgets. |
| **2. Slint (`.slint`) + `windows-rs`** | ~25–45 MB | Fast declarative UI authoring, easy to build complex Settings/Control Center later, free for personal/open-source use (GPLv3/royalty-free). | Requires Win32 `SetWindowSubclass` over `winit` to handle dynamic click-through and OLE `IDropTarget`/`DoDragDrop`, risking event-routing friction with `winit`. |
| **3. Iced (`wgpu`) + `windows-rs`** | ~35–55 MB | 100% pure Rust (Elm MVU), MIT license, ready for custom WGSL shaders in v2. | Same `winit` Win32 subclassing friction for hit-testing & OLE drag-and-drop; slightly higher GPU/VRAM overhead than Direct2D. |

**Decision (Approved by User):** **Approach 1 — Pure Native Windows (`windows-rs` + DirectComposition + Direct2D/DirectWrite + `taffy`)**.

---

## 5. System Architecture & Behavior

### 5.1 Windowing, Geometry, Cross-Process Hit-Testing & Outside Clicks
*(Note: The `SetWindowRgn` + expanded-only `RIDEV_INPUTSINK` strategy below is an Architect Call made to resolve Win32's cross-process `WM_NCHITTEST` and `WS_EX_NOACTIVATE` constraints cleanly under DirectComposition.)*

- **Fixed-Bounds DirectComposition Overlay:** Create a single borderless, transparent, topmost Win32 window (`WS_POPUP`, extended styles `WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP`) positioned at top-center (`y = 0`) of the primary monitor, sized to the maximum expanded logical bounds (e.g., ~560×240 DIPs, DPI-scaled), bound to `IDCompositionTarget`.
  - Keeping the HWND and DirectComposition surface at fixed max bounds prevents swapchain resize flicker/jitter during expand/collapse animations.
- **Cross-Process Click-Through & OLE Routing (`SetWindowRgn`):**
  - Why not `WM_NCHITTEST` returning `HTTRANSPARENT`? In Win32, `HTTRANSPARENT` only bubbles to *same-thread* windows and is ignored by cross-process mouse clicks and cross-process OLE `RegisterDragDrop`.
  - Instead, on every animation tick (and state transition), update the HWND's kernel window region with a **tight rectangular `HRGN` (`CreateRectRgn` via `SetWindowRgn(..., FALSE)`)** matching the outer bounding box of the *current* animated notch (e.g., `~280 × 34` DIPs when idle; expanding smoothly up to `~520 × 210` DIPs when expanded).
  - **Result:** Everything outside the active notch rectangle is excluded by the Windows kernel itself — cross-process clicks (browser tabs, window controls) and Explorer drag-and-drop pass natively to underlying windows with zero global mouse hook! And because the rectangle *encloses* (never slices through) the Bezier path, the Direct2D anti-aliased concave ears and rounded bottom corners stay 100% smooth.
  - **Accepted minor trade-off:** The small ~12–20 DIP transparent corner triangles right next to the concave ears and bottom rounded corners sit inside the tight bounding rect and absorb clicks (imperceptible in normal top-center use).
- **Outside-Click Collapse under `WS_EX_NOACTIVATE` (`RIDEV_INPUTSINK`):**
  - Because `WS_EX_NOACTIVATE` windows never receive `WM_ACTIVATE(WA_INACTIVE)` / `WM_KILLFOCUS`, register **Win32 Raw Input (`RegisterRawInputDevices` with `RIDEV_INPUTSINK` for mouse)** **only while the notch is in `Expanded` state** (unregistering immediately upon returning to `Compact` or `Hidden`).
  - When a `WM_INPUT` mouse-button-down event arrives with cursor coordinates outside the expanded notch rect (and not during an active OLE `DoDragDrop`), collapse the notch immediately. Zero global `WH_MOUSE_LL` hook, zero cursor stall risk, zero anti-cheat conflict.
- **Seamless Top-Edge Silhouette & Anti-AI-Slop Visual Craft:** Drawn via `ID2D1PathGeometry`:
  - Flush top edge along `y = 0`.
  - Outward concave cubic Bezier corners ("ears") at top-left and top-right seamlessly merging into the laptop's upper bezel (matching Nusa / MacBook notch precision).
  - Smooth rounded bottom corners (`r ≈ 20 DIPs`), consistent inner radii (`12 DIPs` cards, `8 DIPs` pill controls).
  - **Strict Anti-AI-Slop Rules (Reference-Faithful to Nusa, Aya Notch & Yadokari):**
    - Palette: True obsidian `#09090B`, card surface `#141417`, elevated hover `#1E1E23`, razor-thin 1px hairline border `rgba(255,255,255,0.08)`, Apple-style monochrome text hierarchy (`#F5F5F7` primary, `#8E8E93` secondary, `#636366` tertiary), restrained semantic accents ONLY where functionally meaningful (`#30D158` active playback/charging dot, `#FF453A` destructive clear/remove hover).
    - **Banned:** Zero neon cyan/purple/pink gradients, zero glowing halos, zero rainbow progress bars, zero Unicode emoji as UI chrome (all chrome icons drawn via crisp Direct2D vector geometry or monochrome Segoe Fluent Icons glyphs), zero cluttered decorative badges.
    - **Typography & Motion:** `Segoe UI Variable` with tabular numerals for clock/percentages/sizes; critically damped spring motion (smooth natural deceleration, zero bouncy cartoon overshoot).
- **DPI & Display Resilience:** Declare `DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2`. Handle `WM_DPICHANGED` and `WM_DISPLAYCHANGE` to re-query the primary monitor (`MonitorFromPoint((0,0), MONITOR_DEFAULTTOPRIMARY)`), recenter the overlay at `y = 0`, rescale DIPs, and recreate DPI-dependent Direct2D targets.

### 5.2 Notch State Machine & Interaction Flow

```text
[Hidden]  <──(Primary Fullscreen / Tray Hide)──>  [Compact Idle Pill]
                                                        │   ▲
                (Hover >= 120ms / Click / DragEnter)    │   │  (Mouse leave >= 250ms
                                                        ▼   │   & not dragging /
                                                   [Expanded Panel]  outside click via Raw Input)
                                                   ├── Tab: Shelf  (auto-selected on DragEnter)
                                                   ├── Tab: Music  (SMTC controls + cover art)
                                                   └── Tab: Stats  (Clock, Battery, CPU/RAM)
```

- **Compact Idle Pill (~260–320 × 34 DIPs):**
  - Left: Compact media indicator (mini album thumbnail or play icon + short truncated track label when playing; subtle status dot or Shelf file count badge when files are parked and no media is playing).
  - Right: Current time (`HH:MM`) + battery percentage/charging indicator.
- **Expanded Panel (~520 × 210 DIPs):**
  - **Header Row (`taffy` flex row, `justify-content: space-between`, explicit gap):**
    - Left cluster: Tab pills (`Shelf` with item count badge, `Music`, `Stats`).
    - Right cluster: Contextual controls — on `Shelf` tab: `Select` (toggles multi-select mode) and `Clear` (visible when shelf is non-empty); on other tabs: compact time/battery status.
  - **Body Area (`taffy` flex container, clipped cleanly inside rounded bottom bounds):**
    - **Shelf Tab:** Wrapping or horizontal-scroll grid of file cards (real Windows icon/thumbnail, truncated filename, formatted size, hover `×` remove button, checkbox highlight in `Select` mode) plus an empty/drop-hint state when empty or while dragging files over.
    - **Music Tab:** Square album art, track title & artist, Previous / Play-Pause / Next buttons, source app indicator.
    - **Stats Tab:** Full date & clock, Battery (% + charging/remaining state), CPU usage bar + %, RAM usage bar + used/total GB.

### 5.3 File Shelf, Persistence & Two-Way OLE Drag-and-Drop
- **Initialization:** Main UI thread initializes COM in STA mode via `OleInitialize(None)` (mandatory for `RegisterDragDrop` and `DoDragDrop`).
- **Drag-In (`IDropTarget` registered on the overlay `HWND`):**
  - Because `SetWindowRgn` tightly matches the idle pill (`~280 × 34` DIPs), dragging a file from Explorer onto the top-center idle pill immediately triggers `IDropTarget::DragEnter`.
  - `DragEnter`: Inspect `IDataObject` for `CF_HDROP`. If present, immediately expand notch to `Expanded (Shelf tab)` (expanding `SetWindowRgn` to full panel bounds) with drop-zone highlight and return `DROPEFFECT_COPY`.
  - `DragOver` / `DragLeave`: Maintain drop-zone highlight while over the panel; clear highlight and start collapse debounce on leave.
  - `Drop`: Extract all dropped file/folder paths via `DragQueryFileW`, deduplicate against existing Shelf entries, query metadata (file size / folder flag), persist updated list atomically to `shelf.json`, and enqueue async icon/thumbnail extraction on a background worker thread.
- **Drag-Out (`IDropSource` + `IDataObject` + `DoDragDrop`):**
  - Pointer down + drag threshold (~6 DIPs movement) on a Shelf card initiates `DoDragDrop`:
    - If `Select` mode has 1+ checked items and user drags a checked item, package **all checked valid paths** into a standard `CF_HDROP` `IDataObject`.
    - Otherwise, package the single dragged card's path.
  - Allowed effects: `DROPEFFECT_COPY | DROPEFFECT_LINK` (never `DROPEFFECT_MOVE`, preventing accidental deletion/move of original files).
  - Pre-drag validation: Verify paths still exist on disk before starting `DoDragDrop`; prune/flag missing paths gracefully and exclude them from the drag payload.
- **Persistence & Lazy Icon Loading (Decided with User + Architect Call):**
  - Shelf items are stored strictly as **path references** (zero file duplication) in a dedicated machine-managed file: `%APPDATA%/<app-name>/shelf.json`, written atomically (write `.tmp` + rename) on every drop/remove/clear.
  - Kept strictly separate from human-edited `%APPDATA%/<app-name>/config.toml` so manual config comments and formatting are never overwritten.
  - **Startup reconciliation:** On app launch, load `shelf.json` and automatically prune any paths that no longer exist on disk (writing back cleanly if pruned).
  - **Lazy icon loading:** Do **not** extract Windows icons/thumbnails for persisted Shelf files at startup; defer extraction to the background worker on the **first time the user expands the Shelf tab**, keeping cold startup instant and idle RAM strictly `< 35 MB`.
  - Removing or clearing items only updates `ShelfStore` and `shelf.json`; never deletes files on disk.

### 5.4 Windows System Services (Platform Layer)
- **Media (`media.rs`):** WinRT `GlobalSystemMediaTransportControlsSessionManager::RequestAsync()`. Subscribes to `CurrentSessionChanged`, `MediaPropertiesChanged`, and `PlaybackInfoChanged` events on a dedicated background worker so UI never polls or blocks. Extracts album thumbnail stream into RGBA bytes for Direct2D bitmap upload.
- **System Stats (`system.rs`):**
  - Battery: Win32 `GetSystemPowerStatus`.
  - CPU & RAM: Win32 `GetSystemTimes` + `GlobalMemoryStatusEx` (pure Win32, minimal overhead).
  - Smart polling: Poll CPU/RAM every ~1.5s **only when expanded on Stats tab** (and low-frequency clock/battery refresh when compact); pause entirely when hidden.
- **Primary-Monitor Fullscreen Detection (`fullscreen.rs`):**
  - Check `SHQueryUserNotificationState` (`QUNS_BUSY`, `QUNS_RUNNING_D3D_FULL_SCREEN`, `QUNS_PRESENTATION_MODE`) combined with verifying whether the foreground window resides on the **primary monitor** and covers the primary monitor's full rect (excluding desktop `Progman`/`WorkerW` and shell windows). This catches both exclusive D3D games and borderless fullscreen videos (e.g., YouTube in Brave) on the primary display.
- **System Tray (`tray.rs`):** Win32 `Shell_NotifyIconW` with context menu (`Show / Hide Notch`, `Start with Windows`, `Open Config File`, `Exit`). Startup toggle reads/writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.

### 5.5 Threading, Event-Driven Rendering & Resource Discipline
- **Single-Threaded UI Ownership:** Main thread owns `HWND`, Win32 message loop, COM STA (`OleInitialize`), Direct3D11/Direct2D/DirectComposition devices, `taffy` layout tree, and UI state.
- **Background Workers:** Dedicated worker thread(s) handle WinRT SMTC callbacks, async file icon/thumbnail extraction (`IShellItemImageFactory` with `SHGetFileInfoW` fallback), and low-frequency system/fullscreen checks. Updates are sent over `std::sync::mpsc` and wake the UI thread via `PostMessageW(hwnd, WM_APP_WAKE, 0, 0)`.
- **Zero-Idle-Cost Rendering:**
  - DirectComposition + Direct2D renders **only on state change or active animation**.
  - When a spring/ease transition is active, a frame timer (~60 Hz / monitor refresh) ticks until velocity & delta fall below epsilon, then **stops completely**.
  - At idle, the app blocks in `GetMessageW` consuming ~0% CPU and 0 GPU frames.

### 5.6 Modular Crate / Module Layout (Ready for v2)
```text
src/
├── main.rs               # Entry point, single-instance mutex, thread wiring
├── config.rs             # Human-edited TOML config (%APPDATA%/<app>/config.toml)
├── shelf_store.rs        # Machine-managed atomic persistence (%APPDATA%/<app>/shelf.json)
├── core/                 # Pure Rust, OS-agnostic app state & animation
│   ├── state.rs          # NotchState, ShelfItem, MediaState, StatsState
│   ├── animation.rs      # Critically damped spring / cubic easing
│   └── events.rs         # Unified AppEvent & UiAction enums
├── platform/             # Isolated unsafe Win32 / WinRT / COM adapters
│   ├── window.rs         # HWND, DPI, WndProc, tight SetWindowRgn, expanded-only Raw Input
│   ├── drag_drop.rs      # COM IDropTarget, IDataObject, IDropSource, DoDragDrop
│   ├── icons.rs          # Lazy IShellItemImageFactory / SHGetFileInfoW thumbnail loader
│   ├── media.rs          # WinRT SMTC listener & playback commands
│   ├── system.rs         # GetSystemTimes, GlobalMemoryStatusEx, battery, primary fullscreen
│   └── tray.rs           # Shell_NotifyIconW + HKCU Run startup registry
└── ui/                   # Layout & Direct2D / DirectComposition rendering
    ├── layout.rs         # taffy Flexbox/Grid builder + hit-region mapping
    ├── geometry.rs       # Concave top-edge notch Bezier path generator
    ├── renderer.rs       # D3D11 + D2D1 + DirectWrite + DirectComposition pipeline
    └── theme.rs          # Colors, radii, typography tokens (DPI-independent DIPs)
```
Future v2 modules (e.g., `modules/dock`, `modules/spotlight`, `modules/control_center`) can plug into `core/` and `platform/` while sharing the same D3D11/DirectComposition device and event bus.

---

## 6. Decisions Made & What Is Left to the Builder

### Decided with the User
- **Goal & Audience:** Personal daily driver on Aspire A514-56P (8 GB RAM, Windows 11 26H2) + learning Rust & Windows internals.
- **Replacement Strategy:** All-in-one native Rust replacement for Nusa (Option B), starting with v1 Notch + File Shelf + Music + compact Stats; v2 adds Glass Dock / Spotlight / Control Center / extra widgets.
- **Architecture:** Pure Native Windows — Rust + `windows-rs` (Win32 + DirectComposition + Direct2D/DirectWrite) + `taffy` Flexbox layout.
- **Notch Visual Style:** Flush top-edge screen notch with seamless concave top corners (like Nusa/MacBook notch), anti-overlap layout, and fullscreen auto-hide.
- **Monitor Scope (v1):** Primary monitor only (surviving display/DPI/primary changes; multi-monitor deferred to v2).
- **File Shelf Persistence:** Persisted across app restarts/reboots (with auto-prune of missing files on startup).

### Architect Calls Made During Technical Review *(for user verification)*
1. **Cross-Process Hit-Testing & Outside-Click Collapse:** Use fixed max-bounds `WS_EX_NOREDIRECTIONBITMAP` + DirectComposition with a **tight rectangular `SetWindowRgn`** tracking the animated notch bounds (giving native cross-process click-through & OLE drag routing outside the active pill/panel while keeping Bezier curves 100% smooth and avoiding global mouse hooks), paired with **expanded-only Raw Input (`RIDEV_INPUTSINK`)** to collapse on outside clicks under `WS_EX_NOACTIVATE`.
2. **Separated `shelf.json` + Lazy Icon Loading:** Persist File Shelf entries atomically in `%APPDATA%/<app>/shelf.json` separate from human-edited `config.toml`, auto-pruning missing files on startup and deferring icon/thumbnail loading until the Shelf tab is first expanded.
3. **Config-File + Tray Setup in v1:** Use `config.toml` + Win32 tray menu in v1 (deferring a GUI Settings window to v2) so daily-driver v1 stays focused and fast to ship.

### Left to the Builder (Implementation-Time Decisions)
- Project folder & binary name: `D:\rust-notch` (`rust-notch.exe`).
- Exact crate versions (`windows`, `taffy`, `serde`, `serde_json`, `toml`, etc.) verified at planning time.
- Exact spring/easing parameters, icon bitmap LRU cache sizing, and DirectWrite font fallback order (`Segoe UI Variable` → `Segoe UI`).
- Single-instance enforcement (named Win32 mutex) and optional diagnostic logging (`tracing` to `%LOCALAPPDATA%`).
- Exact hover-intent delay (~120ms), collapse debounce (~250ms), and dark-theme accent tokens.
