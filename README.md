# filemgr

[中文](README.zh-CN.md)

`filemgr` is a Windows 11-style multi-tab file manager written in Rust with [`rustmp`](../rustmp). It aims to be fast, predictable and pleasant to use, with state kept in one model and side effects handled explicitly.

### Features

- Multi-tab browsing with draggable tabs, per-tab state, and back/forward history
- Home, Quick access, Recent locations, This PC and drive volumes
- Details, List, Large icon and Medium icon views; sorting, filtering and hidden files
- Preview pane, Quick Look (`Space`) and a full properties dialog
- Copy / cut / paste, rename (long names wrap and center in grid views), new folder / text file, undo / redo and an in-app recycle bin with restore
- In-view drag and drop: drop onto a folder or a directory in the left navigation tree to move it there, hold `Ctrl` to copy; target highlight, cursor ghost and hint are supported, including multi-select
- Search with recursive search (`F3`) and type-ahead navigation
- "Open with" dialog with system defaults, saved defaults, MIME-aware ranking and app search
- Right-click **Checksum** submenu to compute MD5 / SHA-256 for selected files
- Light / dark themes, accent themes, Liquid Glass effect and editable `zh_CN` / `en_US` translations
- Custom frameless window shell on Windows and Linux; native title bar on macOS
- System tray with show / hide / quit actions (left-click restores the window)

### Screenshots

<p align="center">
  <img src="screen/img.png" alt="Large icon view with the liquid glass theme" width="800">
</p>

<p align="center">
  <img src="screen/img_1.png" alt="Context menu with the Open with submenu" width="800">
</p>

### Requirements

- Rust 1.85+ (edition 2024)
- The UI is built on the sibling `../rustmp` workspace (rustmp-material3 for widgets, rustmp-extra for compound controls, rustmp-desktop for the window shell). Other dependencies come from crates.io.

### Platform notes

- Config and the in-app recycle bin follow each OS convention; the recycle bin is application-local and does not interoperate with the system trash.
- The address bar supports `~`, `~/…`, `$VAR`, `${VAR}` and `%VAR%`; path comparison is case-insensitive on Windows/macOS.
- Linux supports both X11 and Wayland clipboards and enumerates mounts under `/media`, `/run/media/<user>/<label>`, `/mnt` and `/Volumes`.

### Build and run

```bash
cd filemgr
cargo run --bin filemgr
```

Open a folder directly:

```bash
cargo run --bin filemgr -- /path/to/folder
```

Run tests:

```bash
cargo test --bin filemgr
```

### Release packages

`.github/workflows/release.yml` builds and publishes installers for Linux, macOS and Windows:

| Platform | Artifacts |
| --- | --- |
| Linux | `.deb` (amd64) and a generic `.tar.gz` |
| macOS | unsigned `.dmg` for x86_64 and Apple Silicon |
| Windows | x64 per-machine `.msi` (installs under Program Files) and a portable `.zip` |

Push a `v*` tag to trigger the workflow and attach the packages to a GitHub Release. The same workflow runs on `main`, pull requests and manual dispatch, uploading artifacts without creating a release.

The app icon is generated from `packaging/icons/generate.py`; PNG, ICO and ICNS outputs are checked in and used by Linux, Windows and macOS packages respectively.

### Architecture

The app follows a small MVI loop:

```text
Intent -> reducer -> Model + Effect -> store -> UI
```

- `src/mvi/intent.rs` — all user intentions
- `src/mvi/reducer.rs` — pure state transitions and regression tests
- `src/mvi/effect.rs` / `src/mvi/store.rs` — side effects such as scanning and file operations
- `src/state.rs` — the central `Model` and read-only snapshots used by the UI
- `src/ui/` — shell, list, menus, dialogs, preview and input handling
- `src/fs/` — scanning, places, file operations, formatting and "open with" discovery

Global UI state (menus, dialogs, preview, hidden files) is model-driven; background work is passed explicitly through effects.

### Keyboard shortcuts

On macOS, `Command` is treated as `Ctrl`.

| Shortcut | Action |
| --- | --- |
| `Ctrl+T` / `Ctrl+W` | New tab / close tab |
| `Ctrl+Shift+N` | New folder |
| `Ctrl+L` / `Ctrl+D` | Focus address bar |
| `Ctrl+F` | Focus search box |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` | Copy / cut / paste |
| `Ctrl+Z` / `Ctrl+Y` | Undo / redo |
| `Ctrl+A` / `Ctrl+I` | Select all / invert selection |
| `Ctrl+R` / `Ctrl+P` / `Ctrl+E` | Refresh / preview pane / dark theme |
| `Ctrl+0` | Switch to Details view |
| `Ctrl+Backspace` | Go to parent folder |
| `Alt+Left` / `Alt+Right` | Back / forward |
| `Alt+Up` / `Alt+Down` | Parent / open focused item |
| `Alt+Enter` | Properties |
| `Alt+1`–`Alt+4` | Switch tab |
| `F2` / `F3` / `F5` / `F6` / `F9` | Rename / recursive search / refresh / hidden files / properties |
| `Space` / `Enter` | Quick Look / open |
| `Delete` / `Shift+Delete` | Delete / delete permanently |
| `Esc` | Close one layer at a time |
| Arrow keys / `Home` / `End` | Move focus |
| Letters and digits | Type-ahead jump |

### Language

The UI ships with Chinese and English. On first run it writes editable `zh_CN.ini` and `en_US.ini` files into the app data directory; the active language is stored in the `lang` config key.

### License

MIT. See [LICENSE](LICENSE).
