# rust-notch

A lightweight, pure-native **Windows 11 Dynamic Notch & persisted File Shelf** written in Rust — built directly on Win32, DirectComposition, Direct2D/DirectWrite, Windows OLE Drag-and-Drop, WinRT SMTC, and `taffy` Flexbox layout (zero WebView2 / Chromium / Electron).

## Highlights (v1)

- **Seamless Top-Edge Notch:** Flush at `y = 0` on the primary monitor with smooth concave top corners ("ears"), critically damped spring expand/collapse, dynamic tight `SetWindowRgn` cross-process click-through, and expanded-only Raw Input (`RIDEV_INPUTSINK`) outside-click dismissal (no global `WH_MOUSE_LL` hooks).
- **Two-Way Persisted File Shelf:**
  - Drag single or multiple files/folders from Explorer onto the top notch (auto-expands on drag-hover).
  - Drag single or multi-selected items back out (`DROPEFFECT_COPY | DROPEFFECT_LINK`, never destructive move) into Explorer, browsers, or desktop apps.
  - Reference-only storage persisted atomically in `%APPDATA%\rust-notch\shelf.json` (original files on disk are never copied, moved, or deleted), with startup auto-pruning of missing paths and lazy Windows Shell icon loading.
- **Music Controls (Windows SMTC):** Displays active media track metadata and album art (Spotify, browsers, etc.) with Play/Pause, Previous, and Next controls.
- **Compact System Stats:** Live clock/date, battery & charging status, and smart-polled CPU/RAM readouts (CPU/RAM polled only while the `Stats` tab is open).
- **Primary-Monitor Fullscreen Auto-Hide:** Automatically hides during fullscreen games, videos, or presentations on the primary display while ignoring desktop shell windows and decorated maximized windows.
- **System Tray & Autostart:** Win32 tray menu (`Hide / Show Notch`, `Start with Windows` via `HKCU\...\Run`, `Open Config`, `Exit`).

## Measured Footprint (Windows 11 26H2, Intel Iris Xe)

- **Release Binary:** ~0.79 MB (`target\release\rust-notch.exe`)
- **Idle Memory:** ~8.5 MB Working Set (~2.5 MB Task Manager Private Working Set)
- **Idle CPU:** 0% (event-driven `GetMessageW` loop; frame timer stops once animations settle)
- **Child / WebView2 Processes:** 0

## Build & Run

### Prerequisites
- Windows 10/11 (x86_64)
- Rust stable (`x86_64-pc-windows-msvc`) + Visual Studio Build Tools (C++ workload + Windows 10/11 SDK)

### Commands (PowerShell)

```powershell
# Run unit tests
cargo test

# Run linter
cargo clippy --all-targets -- -D warnings

# Build optimized release binary
cargo build --release

# Launch release binary
Start-Process .\target\release\rust-notch.exe
```

## Configuration & Data Paths

- **Settings (human-edited):** `%APPDATA%\rust-notch\config.toml` (auto-created on first run; invalid edits safely fall back to defaults without overwriting your file).
- **File Shelf state (machine-managed):** `%APPDATA%\rust-notch\shelf.json`.
- **Optional debug log:** `%LOCALAPPDATA%\rust-notch\debug.log` (created only when `debug_log = true` in `config.toml`).

## Architecture Overview

```text
src/
├── main.rs               # Entry point, single-instance mutex, Win32 loop & LIFO teardown
├── config.rs             # TOML config loader/clamping
├── shelf_store.rs        # Atomic shelf.json persistence & pre-drag validation
├── core/                 # Pure-Rust state machine, spring physics & event/action enums
├── ui/                   # Theme tokens, concave Bezier geometry, taffy Flexbox & Direct2D/DComp renderer
└── platform/             # Win32 window/Raw Input, OLE drag-drop, Shell icons, WinRT SMTC, stats & tray
```

Design spec and implementation plan live under [`docs/superpowers/`](docs/superpowers/).
