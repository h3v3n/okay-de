# OKay DE

A standalone, modular Wayland Desktop Environment compositor written in **Rust** using the **Smithay** crate (`DRM/KMS + GBM + EGL/OpenGL ES + libseat + libinput + Wayland protocols`).

## Architecture

OKay DE is a 100% native Smithay-based Wayland compositor with zero external compositor or `wlroots` runtime dependencies:

- `src/main.rs`: Entry point, `calloop` event loop, Wayland socket setup (`WAYLAND_DISPLAY`), periodic 5s async panel status polling, native GLES screenshot trigger, and automatic backend selection:
  - **DRM/KMS + GBM + EGL/GLES + libseat + libinput** for bare-metal TTY sessions (`--drm`) with `udev` monitor hotplug (`Added` / `Changed` / `Removed`).
  - **Winit** nested backend (`--winit`) for rapid development and debugging inside an existing Wayland/X11 session.
- `src/state.rs`: Central `OkayState` holding Wayland protocol states, seat/input tracking, window registry, 9-workspace manager (`per_workspace_layouts`: `Floating`, `MasterStack` with adjustable `master_ratio`, `Dwindle`), snap zone detection (`SnapZone` halves, quarters, maximize), directional outer-border resize detection, titlebar actions, and `CompositorTheme`.
- `src/shell.rs`: `wl_compositor`, `wl_shm`, `xdg-shell` (toplevel, popup, maximize/fullscreen state preservation, server-side decoration negotiation), `wlr-layer-shell`, `wl_data_device`, and `wlr-data-control` clipboard handlers.
- `src/screencopy.rs`: Native `zwlr_screencopy_manager_v1` (`wlr-screencopy-unstable-v1`) implementation for `grim`, `slurp`, and `wf-recorder`, plus `capture_native_screenshot` (direct GLES framebuffer capture for full & area screenshots).
- `src/input.rs`: `libinput` / `winit` input handling (global keybindings, hardware `XF86Audio*` media keys, inline folder/rename editing, directional quadrant `Super+RMB` & outer-border resize, `Super+LMB` drag with top-bar boundary clamping and snap preview).
- `src/render.rs`: OpenGL ES rendering pipeline (`GlesRenderer` + `OutputDamageTracker`) with offscreen rounded-corner window clipping, window cache eviction on close, SDF drop shadows, and front-to-back layer composition.
- `src/desktop.rs`: Desktop wallpaper loader (`~/.config/okay-de/wallpaper.png`) with cover scaling and built-in aurora gradient fallback.
- `src/animation.rs`: 60+ FPS animations for window open/move, workspace sliding, parabolic Dock zoom (without overlapping neighbors), dock bounce, and `MagicLamp` / `ScaleGlide` minimize/restore targeting exact dock icons.
- `src/icons.rs`: XDG icon theme resolver (`Papirus`, `Adwaita`, `hicolor`, `pixmaps`) with non-blocking PNG/SVG (`rsvg-convert`) decoding and vector squircle fallbacks.
- `src/panel.rs`: Native top bar with interactive dropdown menus (`File`, `View`, `Window`, `Help`), floating Dock with hover tooltips and right-click Pin/Unpin context menu, Launchpad/macOS-style App Launcher (`Super+D`) with live search and power bar, server-side titlebars, and `~/.config/okay-de/config.toml` persistence (`autostart`, `lock_pin`, pinned apps).
- `src/settings.rs`: Built-in **OKay Settings** window with **9 tabs** (`Appearance & Anim`, `Displays`, `Wi-Fi & Network`, `Bluetooth`, `Sound`, `Mouse & Keyboard`, `Default Apps`, `System Info`, `Keybindings`) and smooth continuous drag sliders.
- `src/overlays.rs`: Notification toasts & drawer, leap-year calendar with month navigation, clipboard history (`Super+V`) with Delete/Clear All, expandable Control Center (Wi-Fi/Bluetooth lists & smooth 0–100% volume slider), live Window Overview (`Super+O`), OSD HUD pill, snap zone preview, interactive Area Screenshot selector (`Super+Shift+S`), `Alt+Tab` switcher with icons & workspace badges, PIN-aware Lock Screen, non-overlapping desktop grid (`New Folder`, `F2` inline rename, `Properties` modal), and Window Context Menu.
- `src/cursors.rs`: Cursor engine: vector cursor packs (`pack.conf` + SVG, recolourable fill), Xcursor themes, HiDPI rasterisation with shadows, animated wait cursor, and export of the active look as an Xcursor theme for clients.
- `src/screenshot.rs`: Post-capture flash → thumbnail morph that parks top-right (hover pauses dismissal) with Open Location / Copy / Dismiss actions.
- `src/context_menu.rs`: Context-aware right-click menus (desktop, desktop icons with Open With, windows, every topbar widget) with icons and shortcuts.
- `src/icon_set.rs`: The OKay icon language (line symbols on a 16-grid, gradient squircle app tiles, folders, documents) used by the topbar, settings and desktop, and exported to `icons/okay-icons`.
- `src/mimeapps.rs`: Shared freedesktop "Open With" support (MIME detection, `.desktop` associations, `Exec=` expansion) for the compositor and okay-files.
- `src/keychord.rs`: Parsing/recording of configurable shortcuts such as `Super+Shift+S`.
- `crates/okay-term`: The native terminal emulator (see below).
- `src/worker.rs`: Background worker thread connected via `calloop::channel::Channel` so icon rasterization, Wi-Fi/Bluetooth scans, system info, battery/audio/Wi-Fi polling, PNG screenshot encoding, clipboard pipes, and `grim` never block rendering or input.

## Dependencies (Arch Linux)

```bash
# Build & core runtime dependencies
sudo pacman -S --needed rust cargo systemd-libs libinput seatd mesa libdrm pixman libxkbcommon wayland

# Optional runtime tools for full DE integration
sudo pacman -S --needed librsvg grim slurp wf-recorder wl-clipboard networkmanager bluez-utils wireplumber foot udisks2
```

## Build & Install

```bash
# Recommended: build and install everything system-wide (binaries -> /usr/local/bin,
# session -> /usr/share/wayland-sessions, icons/cursors -> /usr/share/icons)
sudo ./install.sh                 # options: --prefix=DIR --destdir=DIR --no-build --uninstall
```

Manual steps:

```bash
# Build the compositor, okay-files and okay-term (debug or release)
cargo build --release --workspace

# Run nested inside an existing Wayland/X11 session (auto-detected or explicit)
cargo run -- --winit

# Run on bare-metal TTY via DRM/KMS + libseat
./target/release/okay-de --drm

# Install binary and Wayland display-manager session entry (SDDM / GDM / greetd)
sudo install -Dm755 target/release/okay-de /usr/local/bin/okay-de
sudo install -Dm644 okay-de.desktop /usr/share/wayland-sessions/okay-de.desktop

# Install okay-files (the native file manager) and make it the default folder handler
sudo install -Dm755 target/release/okay-files /usr/local/bin/okay-files
sudo install -Dm644 okay-files.desktop /usr/share/applications/okay-files.desktop
xdg-mime default okay-files.desktop inode/directory

# Install okay-term (the native terminal, default for the Dock, launcher and "Open in Terminal")
sudo install -Dm755 target/release/okay-term /usr/local/bin/okay-term
sudo install -Dm644 okay-term.desktop /usr/share/applications/okay-term.desktop
```

## okay-term

`okay-term` is OKay DE's GPU terminal (`crates/okay-term`: winit + wgpu + glyphon/cosmic-text for rendering,
`alacritty_terminal` for VT emulation, `portable-pty` for the PTY). It launches `/usr/bin/fish`, falling back to fish on
`$PATH`, `$SHELL`, bash, zsh and `/bin/sh` (`[shell] program` overrides this).

- **Background:** `blur` (translucent tint over the compositor's frosted wallpaper blur — OKay DE blurs behind
  `okay-term` windows automatically), `image` (any PNG/JPEG/WebP, cover-scaled, with a tint overlay) or `solid`;
  opacity and tint are adjustable.
- **Colours:** text, commands, flags, strings, paths, errors, selection and the full 16-colour ANSI palette, plus
  presets. With fish, the colours are pushed into fish's own syntax highlighter (`fish_color_*`); other shells and plain
  output get a built-in semantic highlighter (toggleable).
- **Cursor:** Block, Beam, Underline or Rounded Pill in any colour, with a spring-driven glide and smear trail.
- **Effects:** typing pop / fade-in on newly typed glyphs; backspace particles (Sparks, Pixel Dust, Ash/Dissolve or
  Off) emitted from the deleted glyph's actual pixels in its colour, with adjustable intensity.
- **Settings:** `Ctrl+Shift+,` (or `okay-term --settings`) opens the in-app panel; everything is saved live to
  `~/.config/okay-term/config.toml`, which is also hot-reloaded when edited by hand.

| Shortcut | Action |
|----------|--------|
| `Ctrl+Shift+C` / `Ctrl+Shift+V` | Copy selection / paste (selections also go to the primary clipboard) |
| `Ctrl+Shift+,` | Settings panel |
| `Ctrl+Shift+N` | New window in the current directory |
| `Ctrl+Shift+Plus` / `Minus` / `0` | Font size bigger / smaller / reset |
| `Shift+PageUp` / `PageDown` / `Home` / `End` | Scroll back |

Options: `-d DIR` (working directory), `-e CMD ARGS…`, `-T TITLE`, `--hold`, `--settings`.

## Personalization: cursors & screenshots

**Settings → Personalization** holds the cursor pack, colour and size, the screenshot shortcuts (click a shortcut and
press the new key combination), the optional topbar Screenshot button and the desktop icon glass.

Cursor packs are loaded from `~/.local/share/okay-de/cursors/<pack>/` (plus `cursors/packs/` in the repo and
`/usr/share/okay-de/cursors/`); installed Xcursor themes are listed too. A vector pack is a folder with SVGs and a
`pack.conf` (`cursor <shape> <file.svg> <hotspot-x> <hotspot-y> [frames delay-ms]`, `alias <shape> <other-names…>`); SVGs use
`{{fill}}` / `{{outline}}` so the pack can be recoloured. The built-in macOS pack ships with Black, Green, Blue, Purple,
Red and Pink variants and a custom colour; export it with `okay-de --export-cursor-pack <dir>`. The active look is also
written as the Xcursor theme `okay-active-cursors` for client apps (GTK apps pick up changes after a restart).

After a capture, the screen flashes and the shot shrinks into a thumbnail at the top right. Hovering it pauses the
dismiss timer and shows **Open Location** (okay-files with the file selected), **Copy** and **Dismiss**.

## okay-files

`okay-files` is OKay DE's native file manager (separate binary, `cargo run --bin okay-files -- [path]`). It is the default
`default_file_manager` and is used by the Home desktop icon, folder icons, the Dock, the App Launcher and the
topbar **Files** menu. Previous implicit defaults (`thunar`, `dolphin`) are migrated to `okay-files` on load.

| Shortcut | Action |
| :--- | :--- |
| `Enter` / double-click | Open folder, or open file with `xdg-open` |
| `Backspace`, `Alt + ←/→/↑` | Back, forward, enclosing folder |
| `Ctrl + H` | Show / hide hidden files |
| `Ctrl + F` | Search (scope bar: this folder / including subfolders) |
| `Ctrl + L`, `/`, `~` | Go to folder |
| `Ctrl + 1` / `Ctrl + 2` | Icon / list view |
| `Ctrl + C` / `X` / `V` | Copy / cut / paste (shared between okay-files windows; paths also go to `wl-copy`) |
| `Ctrl + Shift + N` | New folder |
| `F2` | Rename |
| `Delete` / `Shift + Delete` | Move to Trash (FreeDesktop spec) / delete permanently |
| `Ctrl + N`, middle-click | New window |
| `Ctrl + I` / `Space` | Show / hide the Info panel (preview, exact size, permissions, MIME type, dates) |
| Drag items | Move onto a folder, sidebar place or breadcrumb (`Ctrl` copies, the Trash trashes) |

Its view preferences live in `~/.config/okay-de/okay-files.toml`; colours follow `light_mode` and `accent_preset`
from `config.toml`.

- **Live updates:** the shown folder, the Trash and mount roots are watched with inotify (polling is only a fallback).
- **Thumbnails:** PNG, JPEG (EXIF-rotated) and WebP previews are generated in the background and shared through the
  FreeDesktop cache (`~/.cache/thumbnails/large`).
- **Sidebar:** *Add to Sidebar* in a folder's context menu pins it under Favorites (`pinned = "/path"` entries).

## Configuration & Autostart

Preferences are stored in `~/.config/okay-de/config.toml` (automatically updated by **OKay Settings**). You can also define background `autostart` commands, an optional Lock Screen PIN (`lock_pin`), and `~/.config/okay-de/autostart.sh` launched after `WAYLAND_DISPLAY` is initialized:

```toml
# ~/.config/okay-de/config.toml
autostart = "/usr/lib/polkit-gnome/polkit-gnome-authentication-agent-1"
autostart = "wl-paste --watch cliphist store"
lock_pin = ""
```

## Tiling Modes & Window Management

Each workspace remembers its own layout mode (`Super + T` cycles):
- **Floating (`FLT`)**: Freeform window placement with translucent drag-snap previews, outer-border/corner resize, `Super+LMB` move, `Super+RMB` directional resize, and double-click titlebar maximize.
- **Master-Stack (`TILE`)**: Primary master window on the left with stacked secondary windows on the right; adjust split with `Super + [ / ]` and swap windows with `Super + Shift + J / K`.
- **Dwindle (`DWND`)**: Binary space partitioning spiral layout.

## Default Keybindings & Pointer Controls

| Shortcut | Action |
| :--- | :--- |
| `Super + Return` | Spawn terminal (`okay-term`; falls back to `foot`, `kitty`, `alacritty`, `wezterm`, `xterm`) |
| `Super + D` | Toggle App Launcher / Launchpad (type to filter, right-click to pin) |
| `Super + O` | Toggle live Window Overview (Exposé) |
| `Super + I` | Toggle **OKay Settings** window (9 tabs incl. Keybindings) |
| `Super + V` | Toggle Clipboard History Manager (`Delete` item / `Clear All`) |
| `Super + L` | Lock Screen (supports optional `lock_pin` + `Return` / `BackSpace`) |
| `Super + S` / `Print` | Native GLES Full Screenshot (`~/Pictures/Screenshots/`); `Print` is rebindable in Settings → Personalization |
| `Super + Shift + S` | Interactive Area Screenshot (drag region, `Esc` / RMB to cancel); rebindable in Settings → Personalization |
| `Super + Q` | Close focused window |
| `Super + F` | Toggle fullscreen on focused window |
| `Super + T` | Cycle per-workspace layout (`Floating` / `MasterStack` / `Dwindle`) |
| `Super + A` | Toggle Always-on-Top for focused window |
| `Super + C` | Center focused window in work area |
| `Super + M` / `Super + Shift + M` | Minimize focused window / Restore last minimized |
| `Super + J / K` | Focus next / previous window |
| `Super + Shift + J / K` | Swap window order in tiled stack |
| `Super + [ / ]` (or `- / =`) | Decrease / increase Master-Stack split ratio |
| `Super + Left / Right / Up / Down` | Snap window (Left half / Right half / Maximize / Bottom half) |
| `Super + Tab` / `Alt + Tab` (+`Shift`) | Cycle window focus forward / backward with switcher overlay |
| `Super + 1..9` / `Super + Shift + Left / Right` | Switch workspace `1..9` or step previous / next workspace |
| `Super + Shift + 1..9` | Move focused window to workspace `1..9` |
| `XF86AudioRaise/Lower/Mute` | Adjust volume (`+/- 5%`) or mute with OSD feedback |
| `F2` | Rename currently selected Desktop icon inline |
| `Super + LMB` / `Super + RMB` | Drag window from anywhere / directional quadrant resize |
| `Titlebar 2xClick / MMB / RMB` | Maximize-Restore / Toggle Always-on-Top / Window Context Menu |
| `Super + Escape` | Exit compositor cleanly |
