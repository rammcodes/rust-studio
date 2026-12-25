# Notes for developers

Rust Studio is a Rust workspace. The app itself is in `crates/app`.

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

## Release

The zip holds one `Rust Studio` folder with `RustStudio.exe`, `ffmpeg.exe`, a
`sample-recording`, a `README.txt` and a `licences` folder. The licences are
required. Write the ones for the Rust libraries with:

    python3 scripts/licences.py "Rust Studio/licences/RUST-LIBRARIES.txt"

Add the GPL version 3 for ffmpeg and the Inter font's licence from
`crates/app/assets`.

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
