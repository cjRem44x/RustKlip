# 🔥 RustKlip

RUSTKLIP! A Wayland screen recorder and animated GIF/WebP exporter written in Rust.  
Records any monitor or window via the XDG Screencast portal, then gives you a full frame editor to trim, splice, and export — all wrapped in a Doom-fire UI.

---

## 📸 Screenshots

| Launcher | Preview & Editor |
|----------|-----------------|
| ![Launcher window](res/assets/readme_snip1.png) | ![Preview window](res/assets/readme_snip2.png) |

---

## ✨ Features

- 🖥️ **Wayland-native recording** — uses the XDG Screencast portal (works on GNOME, KDE Plasma, and any PipeWire-backed compositor)
- ⚡ **Hardware or software H.264 encoding** — auto-detects VA-API (`vah264enc`), falls back to `x264enc`
- 📂 **Load existing frames** — open any folder of JPEG/PNG images directly, no recording required
- ✂️ **Frame editor**
  - Trim left / Trim right of current position
  - Delete individual frames
  - Halve frame count (keeps parity from current position)
  - Append-reverse (bounce/ping-pong loop) and full reverse
  - Hold frame (duplicate the current frame)
  - Full undo/redo (up to 200 steps) covering frame edits, Color FX, transforms and text/stickers
- 🎛️ **Color FX** — non-destructive and live in the preview, baked into exports
  - 20 LUT presets: Blue, Cyanotype, Teal & Orange, Warm, Mono, Noir, Sepia, Vintage, Faded, Bleach Bypass, Vivid, Golden Hour, Arctic, Cyberpunk, Synthwave, Matrix, Night Vision, Thermal, Infrared, Invert
  - Adjust: brightness, contrast, saturation, hue, temperature
  - Channels: R/G/B/A shifts and RGB split (chromatic aberration)
  - Stylize: vignette, film grain, posterize, pixelate
- 📐 **Transform** — drag-to-crop on the preview, rotate 90°, flip horizontal/vertical
- 💬 **Text & stickers** — captions in any system font with fill/outline colour, one-click emoji stickers, and image stickers (PNG/JPEG/WebP/GIF — animated GIFs keep animating); drag them on the preview and limit each to a frame range
- ⏩ **Speed control** — slow down or speed up playback (0.1× – 8×); the speed is applied to GIF/WebP export too
- 🔪 **Splicer** — mark split points to create named segments; navigate, delete, or export segments independently
- 🎨 **High-quality GIF export** — two-pass ffmpeg palettegen + `sierra2_4a` dithering, per-frame exact timing
- 🌐 **Animated WebP export** — single-pass libwebp, smaller files than GIF
- ⏱️ **Configurable delay** — per-format delay spinner with a tunable step unit
- 🚀 **GPU-cached playback** — all frames preloaded as GDK textures for smooth scrubbing
- 🔥 **Doom-fire background** — 80×45 particle simulation running at ~30fps on every window

---

## 📦 Requirements

RustKlip shells out to external tools at runtime. You need:

| Tool | Version | Notes |
|------|---------|-------|
| `gst-launch-1.0` | 1.20+ | GStreamer base tools |
| `gst-inspect-1.0` | 1.20+ | Used at startup to detect the best encoder |
| GStreamer plugins | — | `pipewiresrc`, `videoconvert`, `videorate`, `matroskamux`, and either `vah264enc` (VA-API) or `x264enc` (libx264) |
| `ffmpeg` | 5+ | Frame extraction, palette generation, GIF/WebP encoding |
| Wayland compositor | — | Must support the XDG Screencast portal (GNOME 41+, KDE 5.25+) |
| PipeWire | 0.3+ | Screen sharing back-end |

On Arch / CachyOS:
```
sudo pacman -S gstreamer gst-plugins-base gst-plugins-good gst-plugins-bad \
               gst-plugin-pipewire ffmpeg
```

On Ubuntu / Debian:
```
sudo apt install gstreamer1.0-tools gstreamer1.0-plugins-base \
                 gstreamer1.0-plugins-good gstreamer1.0-plugins-bad \
                 gstreamer1.0-pipewire ffmpeg
```

---

## 🔨 Build

```
cargo build --release
```

The binary lands at `target/release/rustklip`.

**Rust toolchain:** 2024 edition — requires Rust 1.85+.

---

## 🎬 Usage

### 🔴 Recording a new clip

1. Launch `rustklip`.
2. Set the desired framerate (default 30 fps).
3. Click **Record rectangle** — the system screen picker appears.
4. Select a monitor or window and confirm.
5. The button changes to **Stop recording**. Record your content.
6. Click **Stop recording** — frames are extracted automatically, then the preview window opens.

### 📁 Loading existing frames

Click **Choose folder…** and select a directory containing JPEG or PNG files (sorted by filename).

### 🖼️ Preview window

The preview window shows your frames with a scrubber and segment strip across the top.

#### ▶️ Playback

| Key | Action |
|-----|--------|
| `Space` | Play / Pause |
| `,` or `←` | Step back one frame |
| `.` or `→` | Step forward one frame |
| `-` or `<` | Slower (0.1× · 0.25× · 0.5× · 0.75× · **1×** · 1.25× · 1.5× · 2× · 3× · 4× · 8×) |
| `+` / `=` or `>` | Faster |
| `Backspace` | Reset speed to 1× |

Playback runs at the GIF delay divided by the speed, so what you see is what gets exported. On export the delay is divided by the speed; if that would go below 20 ms (the fastest delay browsers honour), frames are dropped instead.

#### 🎛️ Color FX

Effects are non-destructive: they are applied on top of the frames in the preview and baked in on export.

| Key | Control | Action |
|-----|---------|--------|
| `B` / `Shift+B` | LUT | Next / previous LUT preset |
| `F` | FX On/Off | Bypass colour effects (before/after compare; bypassed effects are not exported) |
| `V` | Reset FX | Reset all colour effect controls |

Sliders (double-click any slider to reset just that one):

| Group | Control | Range |
|-------|---------|-------|
| — | LUT % | LUT strength, 0 – 100 |
| Adjust | Brightness / Contrast | −100 … 100 |
| Adjust | Saturation % | 0 (greyscale) – 200 |
| Adjust | Hue ° | −180 … 180 |
| Adjust | Temp | −100 (cool) … 100 (warm) |
| Channels | R / G / B | Add/subtract from each colour channel, −255 … 255 |
| Channels | A % | Opacity — GIF gets on/off transparency, WebP keeps full alpha |
| Channels | RGB split px | Horizontal red/blue channel offset (chromatic aberration) |
| Stylize | Vignette | Darken the edges, 0 – 100 |
| Stylize | Grain | Animated film grain, 0 – 100 |
| Stylize | Posterize | Colour levels per channel (0 = off) |
| Stylize | Pixelate px | Block size (0 = off) |

#### 📐 Transform

Crop, rotate and flip are edits rather than effects, so they still apply when FX are bypassed.

| Key | Button | Action |
|-----|--------|--------|
| `X` | Crop | Enter crop mode, then drag a rectangle on the preview (`Esc` cancels) |
| — | Clear crop | Remove the crop |
| `R` | Rotate 90° | Rotate clockwise |
| `H` | Flip H | Mirror left ↔ right |
| `U` | Flip V | Mirror top ↔ bottom |
| — | Reset transform | Clear crop, rotation and flips |

The preview stays pinned at the top; drag the divider to resize it, and scroll the panels below.

#### 💬 Text & Stickers

Overlays are drawn on top of the Color FX, so a LUT never tints your captions.

| Key | Action |
|-----|--------|
| `A` | Add a caption and start typing it (`Enter` or `Esc` when done) |
| `Del` | Delete the selected overlay |
| — | Click an emoji button to add it as a sticker |
| — | **Image / GIF sticker…** loads a PNG, JPEG, WebP or GIF; animated GIFs loop on top of the clip |
| — | Click an overlay on the preview to select it, drag to move it |

For the selected overlay: font (any installed font), fill and outline colour, size, opacity, outline thickness, **Bring to front**, and **Show from this frame / …until this frame / All frames** to limit when it appears.

While a text or number field has focus, keys go to that field instead of shortcuts; press `Esc` (or click the preview) to get shortcuts back.

Emoji use your system's colour emoji font (e.g. Noto Color Emoji).

#### 🛠️ Frame tools

| Key | Button | Action |
|-----|--------|--------|
| `1` | Trim left of | Delete all frames before current |
| `2` | Trim right of | Delete all frames after current |
| `3` | Delete frame | Remove current frame |
| `4` | Halve frames | Keep every other frame |
| `5` | Append Reverse | Append the reversed sequence (bounce loop) |
| `6` | Reset cuts | Restore original loaded frames |
| `7` | Reverse | Play the whole clip backwards |
| `8` | Hold frame | Duplicate the current frame (press again for a longer hold) |
| `Ctrl+Z` | Undo | Undo last edit — frame tools, splits, Color FX, crop/rotate/flip, or text/stickers |
| `Ctrl+Y` | Redo | Redo last undone edit |

Undo is one shared history, so it steps back through every kind of edit in the order you made them. A continuous change to one control — dragging a slider, typing a caption, moving a sticker — is a single step. The FX On/Off compare toggle (`F`) and speed are view settings and aren't recorded.

#### 🔪 Splicer

Split the timeline into segments to export or delete sections independently.

| Key | Button | Action |
|-----|--------|--------|
| `T` | Split here | Add a split point at the current frame |
| `Tab` | Next Seg | Jump to the start of the next segment |
| `D` | Delete Seg | Delete all frames in the current segment |
| `C` | Clear splits | Remove all split points |

#### 💾 Export

Both GIF and WebP export open a file-save dialog. Progress shows in a bar pinned to the top of the window, so you don't have to scroll down to the export panel to follow it. GIF and WebP can encode at the same time, each with its own row. Click ✕ on a running export to cancel it. Exports are written to a temporary file and only moved into place when they finish, so cancelling or a failure never leaves a broken file behind or overwrites an existing one. A finished export shows the file name and size and clears itself after a few seconds. A failed one stays, in red, with ffmpeg's error, until you close it with ✕.

| Key | Action |
|-----|--------|
| `P` | Save GIF |
| `L` | Save WebP |
| `[` / `]` | Decrease / increase GIF delay by the delay unit |
| `;` / `'` | Decrease / increase WebP delay by the delay unit |
| `J` / `K` | Decrease / increase the delay unit step (ms) |

---

## 🏗️ Architecture

```
src/
├── main.rs              — GTK app entry, global CSS theme, Tokio runtime setup
├── capture.rs           — Portal handshake, GStreamer pipeline, ffmpeg frame extraction
├── export.rs            — GIF (two-pass palettegen) and WebP export via ffmpeg
├── fx.rs                — Effects: LUT presets, adjustments, stylize, crop/rotate/flip
├── overlay.rs           — Text (Pango) and sticker rendering + compositing
└── ui/
    ├── mod.rs           — Module re-exports
    ├── load_window.rs   — Launcher window: record button + folder picker
    ├── preview_window.rs — Frame editor, splicer, playback, export UI
    ├── overlay_panel.rs — Text & Stickers panel, on-preview drawing and dragging
    ├── history.rs       — Undo/redo stack with coalescing for slider drags and typing
    ├── task_bar.rs      — Progress strip at the top of the window for running exports
    └── fire.rs          — Doom-fire particle simulation (GTK DrawingArea overlay)
```

---

## 📄 License

MIT — see [LICENSE](LICENSE).
