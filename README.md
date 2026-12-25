<img src="crates/app/assets/logo-large.png" width="128" alt="Rust Studio logo">

# Rust Studio

Turns raw screen recordings into polished videos: automatic zoom on clicks, a
smoothed cursor, motion blur, and a background with rounded corners and shadow.

A desktop app for Windows: record a screen or one window with microphone and
computer sound, edit on a timeline with live preview, export MP4 or GIF.

Not built yet: webcam overlay, picture backgrounds, captions.

## Layout

| Path | What it does |
|---|---|
| `crates/app` | The app: capture, sound, home screen, editor, export window (`egui`). |
| `crates/core` | Zoom engine: cursor smoothing, zoom planning, camera movement, clip editing. No graphics, nothing OS-specific. |
| `crates/render` | GPU renderer (`wgpu`), shared by preview and export. |
| `crates/media` | Reading and writing video and sound through `ffmpeg`. |
| `crates/cli` | `studio` command line tool for rendering without the app. |
| `demo` | A pretend app, and a script that records it with a shaky, human mouse path. |

## Build

    cargo build --release -p rust-studio        # target/release/RustStudio.exe

Put an `ffmpeg.exe` that has the `gfxcapture` filter next to the app. To
build for Windows from Linux, install mingw-w64 and add
`--target x86_64-pc-windows-gnu`. Linux builds work too, for testing on X11.

## Command line

    node demo/record.js                               # makes demo/recording (needs Playwright)
    cargo run --release -p studio-cli -- render demo/recording -o out/demo.mp4
    cargo run --release -p studio-cli -- frame demo/recording --time 3 -o out/frame.png

## Recording format

A folder with `meta.json`, `screen.mkv` or `screen.mp4` (no cursor in the picture) and
`events.jsonl` (mouse movement, clicks, cursor shape, and the *time* of key
presses, never which key), plus WAV files for sound. `project.json` holds the
edits. See `crates/core/src/recording.rs`.

## Tests

    cargo test --release

The renderer test needs a graphics driver. On Linux without a GPU, install
`mesa-vulkan-drivers`.
