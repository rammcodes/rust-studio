use std::{
    io::{ErrorKind, Read},
    path::Path,
    process::{Child, Stdio},
};

use anyhow::{Context, Result};
use studio_core::recording::Meta;

/// Decodes the screen video in order, holding the frame that is current.
pub struct Source {
    decoder: Child,
    buf: Vec<u8>,
    shown: Vec<u8>,
    fps: f64,
    /// Index of the frame the decoder will produce next.
    next: u64,
    ended: bool,
}

impl Source {
    /// Starts at `from` seconds, scaling frames to `size` at `fps`.
    pub fn open(dir: &Path, meta: &Meta, from: f64, size: (u32, u32), fps: f64) -> Result<Self> {
        let first = (from.max(0.0) * fps + 1e-6).floor() as u64;
        let mut filters = String::new();
        if fps != meta.fps {
            filters += &format!("fps={fps}:start_time=0:round=up,");
        }
        filters += &format!("scale={}:{}:flags=bilinear,format=rgba", size.0, size.1);
        let decoder = crate::ffmpeg()
            .args(["-loglevel", "error"])
            // Half a frame early, so rounding cannot skip the one we want.
            .args([
                "-ss",
                &format!("{:.6}", ((first as f64 - 0.5) / fps).max(0.0)),
            ])
            // Not playlists, which can point at other files.
            .args(["-format_whitelist", "matroska,mov"])
            .arg("-i")
            .arg(dir.join(&meta.video))
            .args(["-an", "-vf", &filters, "-f", "rawvideo", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .stdin(Stdio::null())
            .spawn()
            .context("could not start ffmpeg. Is ffmpeg.exe in the same folder as the app?")?;
        let buf = vec![0; size.0 as usize * size.1 as usize * 4];
        Ok(Self {
            decoder,
            buf,
            shown: Vec::new(),
            fps,
            next: first,
            ended: false,
        })
    }

    /// Time of the frame that would be decoded next.
    pub fn position(&self) -> f64 {
        self.next as f64 / self.fps
    }

    /// Moves forward to time `t`. Returns new pixels, or `None` if the frame
    /// already shown is still right.
    pub fn frame_at(&mut self, t: f64) -> Result<Option<&[u8]>> {
        let want = (t * self.fps + 1e-6).floor() as u64;
        let mut changed = false;
        while self.next <= want && !self.ended {
            let out = self.decoder.stdout.as_mut().expect("stdout is piped");
            match out.read_exact(&mut self.buf) {
                Ok(()) => {
                    self.next += 1;
                    changed = true;
                }
                // Hold the last frame if the video is a touch short.
                Err(e) if e.kind() == ErrorKind::UnexpectedEof => self.ended = true,
                Err(e) => return Err(e).context("decoding the recording"),
            }
        }
        // Screens are still most of the time; skip the upload when nothing moved.
        if !changed || self.buf == self.shown {
            return Ok(None);
        }
        self.shown.clone_from(&self.buf);
        Ok(Some(&self.shown))
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        let _ = self.decoder.kill();
        let _ = self.decoder.wait();
    }
}
