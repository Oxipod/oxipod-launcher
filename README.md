# oxipod-launcher

Controller-first `gpui` gaming launcher, modular game provider engine, and cold-hibernating session supervisor (`oxipod-session`) for **Oxipod**.

## Key Features

- **Unified Game Library**: Merges **Emulators** (declarative TOML profiles), **Steam** (`libraryfolders.vdf` + `appmanifest_*.acf`), **Epic Games** (`legendary`), and **Local / GOG** entries into one seamless library (`Home`, `Library`, `Collections`).
- **Cold-Hibernation (`0` MB RAM/VRAM while playing)**: On game launch, `oxipod-launcher` persists minimal UI state and exits completely; `oxipod-session` supervises the game's isolated process group and respawns `oxipod-launcher` when the game closes.
- **`launcher.sock` IPC**: Exposes `ListGames`, `GetActiveGame`, `LaunchGame`, `StopActiveGame`, and `RefreshLibrary`.

## Internal Dependencies

- `oxipod-core`
- `oxipod-sys`

## Build & Test

Requires X11/Vulkan runtime libraries (`libxcb`, `libxkbcommon-x11`, `libfreetype`, `libvulkan`).

```bash
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
```

## License

`GPL-3.0-only` — see [LICENSE](LICENSE).
