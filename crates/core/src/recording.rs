//! The on-disk format of a raw recording.
//!
//! A recording is a folder holding:
//! * `meta.json`: capture size and duration
//! * `screen.mp4` (or whatever `meta.json` names): the captured screen, *without* the mouse cursor
//! * `events.jsonl`: one [`TimedEvent`] per line, positions in captured pixels
//!
//! Keeping the cursor out of the video is what makes smoothing, resizing and
//! zoom decisions possible after the fact.

use std::{fs, path::Path};

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Meta {
    pub width: u32,
    pub height: u32,
    /// Nominal frame rate of `screen.mp4`.
    pub fps: f64,
    /// Seconds.
    pub duration: f64,
    /// Display scaling, e.g. 1.5 for Windows at 150%. Only affects cursor size.
    #[serde(default = "one")]
    pub ui_scale: f64,
    #[serde(default = "default_video")]
    pub video: String,
    #[serde(default)]
    pub audio: Vec<AudioTrack>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AudioKind {
    Microphone,
    System,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AudioTrack {
    pub kind: AudioKind,
    /// WAV file inside the recording folder.
    pub file: String,
    /// When the audio starts, in seconds after the first video frame. Usually
    /// slightly negative, because the microphone opens first.
    pub offset: f64,
}

fn one() -> f64 {
    1.0
}

fn default_video() -> String {
    "screen.mp4".into()
}

impl Default for Meta {
    fn default() -> Self {
        Self {
            width: 1920,
            height: 1080,
            fps: 60.0,
            duration: 1.0,
            ui_scale: 1.0,
            video: default_video(),
            audio: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CursorShape {
    #[default]
    Arrow,
    Hand,
    Text,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Event {
    Move {
        x: f64,
        y: f64,
    },
    Down {
        x: f64,
        y: f64,
    },
    Up {
        x: f64,
        y: f64,
    },
    /// A key was pressed. Which one is deliberately never recorded.
    Key,
    Scroll,
    Cursor {
        shape: CursorShape,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TimedEvent {
    /// Seconds since the first video frame.
    pub t: f64,
    #[serde(flatten)]
    pub event: Event,
}

#[derive(Debug, Clone)]
pub struct Recording {
    pub meta: Meta,
    pub events: Vec<TimedEvent>,
}

/// Recordings get shared, so one must not be able to name a file elsewhere on
/// the computer or on the network. Checked the same way on every system.
fn is_plain_name(name: &str) -> bool {
    !matches!(name, "" | "." | "..") && !name.contains(['/', '\\', ':'])
}

impl Recording {
    pub fn load(dir: &Path) -> Result<Self> {
        let read = |name: &str| {
            let path = dir.join(name);
            fs::read_to_string(&path).with_context(|| format!("reading {}", path.display()))
        };
        let meta: Meta = serde_json::from_str(&read("meta.json")?).context("parsing meta.json")?;
        anyhow::ensure!(
            meta.width > 0 && meta.height > 0 && meta.fps > 0.0 && meta.duration > 0.0,
            "meta.json: width, height, fps and duration must all be positive"
        );
        for name in meta.audio.iter().map(|a| &a.file).chain([&meta.video]) {
            anyhow::ensure!(
                is_plain_name(name),
                "meta.json: {name:?} is not a file inside the recording"
            );
        }
        let events = read("events.jsonl")?
            .lines()
            .enumerate()
            .filter(|(_, l)| !l.trim().is_empty())
            .map(|(i, l)| {
                serde_json::from_str(l).with_context(|| format!("events.jsonl line {}", i + 1))
            })
            .collect::<Result<Vec<TimedEvent>>>()?;
        Ok(Self::new(meta, events))
    }

    /// Events can arrive slightly out of order from separate OS hooks.
    pub fn new(meta: Meta, mut events: Vec<TimedEvent>) -> Self {
        events.retain(|e| e.t.is_finite());
        events.sort_by(|a, b| a.t.total_cmp(&b.t));
        Self { meta, events }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_files_inside_the_recording_are_allowed() {
        for good in ["screen.mkv", "system.wav", "my video..mp4"] {
            assert!(is_plain_name(good), "{good}");
        }
        for bad in [
            "",
            "..",
            "../x.mp4",
            "/etc/x",
            "a/b.mp4",
            r"C:\x.mp4",
            "C:x.mp4",
            r"\\server\share\x.mp4",
            "http://x/y.mp4",
        ] {
            assert!(!is_plain_name(bad), "{bad}");
        }
    }
}
