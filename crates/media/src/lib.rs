//! Reading recordings and writing finished videos, using ffmpeg as a helper
//! program for the codecs.

mod export;
mod source;

use std::{path::PathBuf, process::Command};

pub use export::{export, ExportOptions, Format};
pub use source::Source;

/// ffmpeg, preferring the copy shipped next to the app.
pub fn ffmpeg() -> Command {
    let name = if cfg!(windows) {
        "ffmpeg.exe"
    } else {
        "ffmpeg"
    };
    let bundled = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(name)))
        .filter(|p| p.is_file());
    let mut command = Command::new(bundled.unwrap_or_else(|| PathBuf::from(name)));
    command.arg("-hide_banner");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        command.creation_flags(CREATE_NO_WINDOW);
    }
    command
}
