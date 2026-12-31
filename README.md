# The Magic Box

A lightweight, native **Pure Rust** desktop application (zero WebView, zero Electron) designed as an anti-procrastination course video player for learning communities.

Students import opaque, AES-256-GCM encrypted **`FL1:`** Session Codes without ever seeing raw video URLs, while instructors manage encrypted links, screen-capture protection, and live private-link expiration monitoring.

---

## Features

- **Encrypted Session Vault (`FL1:` Codes):**
  - AES-256-GCM + URL-safe Base64 Session Codes (`FL1:...`) using a portable, cross-device key path (no machine/DB binding) plus an optional **Cohort Passphrase**.
  - Raw video URLs are never shown in the UI, never stored in plaintext in SQLite, never logged, and never passed as command-line arguments.
- **Native `mpv` Playback (Zero WebView):**
  - Streams unlisted YouTube or direct video URLs via native `mpv` + `yt-dlp` over a private Windows named pipe (`loadfile` JSON IPC) with `CREATE_NO_WINDOW`.
  - Uses `mpv`'s native on-screen controls (`--osc=yes`) and hotkeys (`Space` play/pause, `Left`/`Right` ±10s seek).
  - Hardened with `--load-stats-overlay=no`, restricted `input.conf` (disables `i`/`I`/`Shift+i`/`TAB`/`Ctrl+v`), `--force-media-title`, and URL metadata sanitization so right-click **File info** never leaks raw URLs or channel metadata.
  - Includes a single-session guard to prevent duplicate `mpv` launches.
- **Live Private-Link Auto-Lock & Auto-Unlock:**
  - Startup availability sweep checks every session in the Library on launch.
  - Periodic 60-second background checks (`yt-dlp --simulate --no-warnings`) distinguish **offline/network errors** (non-destructive warning, does not lock) from **Private/deleted/expired videos** (stops playback and marks `Locked` in SQLite).
  - Locked cards show a **`Reload`** button to re-check availability and automatically transition back to `Unlocked` if the video becomes accessible again.
- **Windows Screen-Capture Shield:**
  - Applies `SetWindowDisplayAffinity(WDA_EXCLUDEFROMCAPTURE)` to both the main window and active `mpv` window on Windows, with a graceful fallback.
  - Controlled strictly via the **Temp Share** toggle inside PIN-gated Admin Mode.
- **Clean, Minimal UI:**
  - **Library** is the only direct view on launch: Paste & import `FL1:` codes (with case-insensitive duplicate-name protection — shows `already imported`), minimal session cards (**Title**, status badge, **Play** / **Reload**, **Copy Code**, **Delete**).
  - Click **`The Magic Box`** in the top bar to toggle PIN-gated **Admin Mode** (salted SHA-256 hash in SQLite, changeable inside Admin Mode, optional JSON catalog manifest export/import).
- **Graceful Demo Mode:**
  - Launches cleanly even if `mpv` or `yt-dlp` is missing, displaying the exact `winget install` commands in a non-blocking banner.

---

## Windows Setup

### 1. Prerequisites
- **Rust toolchain** (edition 2024; `rustc` 1.95+ recommended).
  - If you use MinGW GCC instead of MSVC Build Tools:
    ```powershell
    rustup toolchain install stable-x86_64-pc-windows-gnu --profile minimal
    rustup default stable-x86_64-pc-windows-gnu
    ```
- **External media tools (`mpv` & `yt-dlp`):**
  ```powershell
  winget install -e --id yt-dlp.yt-dlp
  winget install -e --id mpv-player.mpv
  ```
  *(Alternatively, place `mpv.exe` and `yt-dlp.exe` inside a `bin/` folder next to `the-magic-box.exe` for a portable setup. The app checks `./bin/` first, then falls back to system `PATH`.)*

### 2. Run & Test
```powershell
# Check & run unit tests (crypto, SQLite, lock/unlock, monitor, IPC, metadata sanitizer)
cargo check
cargo test

# Run in development mode
cargo run

# Build optimized release binary
cargo build --release
```

### 3. Isolated Profiles (Optional)
Use `--profile <name>` or set `MAGICBOX_PROFILE` (also accepts legacy `LIFETV_PROFILE` / `FOCUSLOCK_PROFILE`) to launch with a separate SQLite database:
```powershell
.\target\release\the-magic-box.exe --profile demo
```

---

## Usage Overview

1. **Students (Library):**
   - Click **Paste** next to the Session Code input and press **Import Session**.
   - If the code requires a Cohort Passphrase, enter it when prompted.
   - Click **Play** to launch native `mpv` playback (`Space` to pause/resume, `←`/`→` to seek ±10s).
   - If a session is `Locked`, click **Reload** later to re-check if the instructor reopened it.
2. **Instructors (Admin Mode):**
   - Click **`The Magic Box`** in the top bar and enter the instructor PIN (stored as a salted SHA-256 hash in SQLite and changeable inside Admin Mode).
   - Enter a title, paste an unlisted video URL, optionally set a UTC deadline or Cohort Passphrase, and click **Encrypt & Generate Code** (or **Generate + Add to Library**).
   - Use **Temp Share** to temporarily toggle `WDA_EXCLUDEFROMCAPTURE` off/on when presenting or recording.
   - Optionally export/import `exports/the-magic-box-catalog.json` (contains only opaque `FL1:` codes).

---

## Project Structure

```text
├── Cargo.toml           # Crate metadata & Pure Rust dependencies
├── .gitignore           # Excludes /target/, /dist/, /bin/*.exe, *.db, /exports/
├── README.md            # Setup & usage guide
└── src/
    ├── main.rs          # Entry point, window title, profile DB routing, capture shield
    ├── app.rs           # Application state, eframe::App, monitor/sweep polling, catalog I/O
    ├── models.rs        # Session, SessionStatus, SessionPayload, AppTab, Note
    ├── db.rs            # Embedded SQLite (rusqlite bundled), CRUD, lock/unlock, PIN hashing
    ├── crypto.rs        # AES-256-GCM + Base64 FL1: codes, passphrase KDF, salted SHA-256 PIN
    ├── player.rs        # Portable ./bin/ resolver, mpv IPC, stats hardening, capture affinity
    ├── monitor.rs       # Startup sweep, 60s link monitor, offline vs. private classification
    └── ui/
        ├── mod.rs       # Dark slate theme, clipboard helper (arboard), shared widgets
        ├── library.rs   # Import bar, dependency banner, minimal session cards
        └── admin.rs     # PIN gate, FL1: generator, Temp Share, PIN change, JSON manifest
```

---

## Security Notes & Honest Limitations

- **No Plaintext URLs at Rest or in CLI:** SQLite stores only encrypted `FL1:` codes; `mpv` launches in `--idle=yes` mode and receives the URL over a private Windows named pipe via `loadfile`.
- **Client-Side Symmetric Key:** Plug-and-play `FL1:` codes (without a passphrase) use a compiled-in key seed so any copy of the app can decrypt offline. For stricter cohort isolation, use an **Instructor Passphrase** — and for zero-key distribution at scale, a server-side token broker is required.
- **Analog Capture:** Windows `WDA_EXCLUDEFROMCAPTURE` blocks OS-level screen-capture APIs, but cannot block external cameras or hardware capture devices.
- **SQLite Encryption:** Session codes inside SQLite are encrypted; local profile files live under `%LOCALAPPDATA%\TheMagicBox\`.

---

## License

MIT
