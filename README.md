# filemgr

[中文](README.zh-CN.md)

`filemgr` is a Windows 11-style multi-tab file manager written in Rust with `compose-rs`. It aims to be fast, predictable and pleasant to use, with state kept in one model and side effects handled explicitly.

### Features

- Multi-tab browsing with draggable tabs, per-tab state, and back/forward history
- Home, Quick access, Recent locations, This PC and drive volumes
- Details, List, Large icon and Medium icon views; sorting, filtering and hidden files
- Preview pane, Quick Look (`Space`) and a full properties dialog
- Copy / cut / paste, rename, new folder / text file, undo / redo and Recycle Bin with restore
- Search with recursive search (`F3`) and type-ahead navigation
- "Open with" dialog with system defaults, saved defaults, MIME-aware ranking and app search
- Light / dark themes, accent themes, Liquid Glass effect and editable `zh_CN` / `en_US` translations
- Custom frameless window shell on Windows and Linux; native title bar on macOS

### Requirements

- Rust 1.85+ (edition 2024)
- A sibling checkout of `compose-rs` at `../compose-rs`, which provides the `compose` and `compose-material` crates used by this project

Expected layout:

```text
workspace/
├── compose-rs/
└── filemgr/
```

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
| `Ctrl+0` | Reset zoom |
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
