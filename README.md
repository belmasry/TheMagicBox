# The Magic Box

A minimalist, anti-procrastination Windows desktop course-video player built in Rust (`egui` / `eframe`, `rusqlite`), pairing native `mpv` playback and `yt-dlp` resolution with SQLite-backed session locking, encrypted `FL1:` session codes, and configurable Windows capture protection.

## Core Features

1. **Library-Only Distraction-Free Launch:** Opens directly into the Library view with minimal session cards (name, status, **Reload** when locked, **Copy Code**, **Delete**, and **Play**)—no top-level tab clutter.
2. **Native `mpv` Playback & Hotkeys:** Delegates playback to `mpv` with OSC controls and keyboard shortcuts (`Space` pause/resume, `Left`/`Right` seek), protected by a single-session guard to prevent duplicate windows.
3. **Portable `FL1:` Session Sharing:** Encrypts and imports session payloads using AES-256-GCM under the `FL1:` prefix, with duplicate-title detection (`already imported`), startup availability sweeps, and auto-unlock on **Reload**.
4. **Multi-Path Binary Resolution & Isolated Profiles:** Supports `--profile` (plus `MAGICBOX_PROFILE` / `FOCUSLOCK_PROFILE` aliases) and resolves `mpv.exe` and `yt-dlp.exe` across `<exe_dir>/bin/`, `./bin/`, profile/config paths, and `PATH` using `CREATE_NO_WINDOW`.

## Quick Start (Portable ZIP / Drive Bundle)

1. **Extract everything first:** Unzip the release bundle into a normal folder (for example `C:\Users\<Name>\Desktop\MagicBox`)—do not run `.exe` or shortcuts from inside Windows Explorer's zip view.
2. **Verify `bin/` layout:** Confirm `mpv.exe` and `yt-dlp.exe` sit directly inside `.\bin\` next to `the-magic-box.exe` (not nested an extra folder deep).
3. **Launch safely:** Double-click `Launch-Magic-Box.bat` (recommended, as it anchors the working directory to `%~dp0`) or `the-magic-box.exe`. If Windows SmartScreen appears, select **More info** -> **Run anyway**.
4. **Static shortcuts (`.lnk`):** Only use bundled `.lnk` shortcuts if their target/working directory matches your extraction path; otherwise recreate them or use `Launch-Magic-Box.bat`.

## Setup & Build From Source (Windows)

- **Prerequisites:** Stable Rust toolchain (`rustc`, `cargo`), internet access for `yt-dlp` stream resolution, and `mpv.exe` / `yt-dlp.exe` in `.\bin\` (or via `winget` fallback):
  ```powershell
  winget install -e --id mpv-player.mpv
  winget install -e --id yt-dlp.yt-dlp
