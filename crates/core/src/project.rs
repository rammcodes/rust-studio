//! Everything the user can change about a video. Saved as `project.json`.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Project {
    pub background: Background,
    /// Space around the recording, as a fraction of the shorter output side.
    pub padding: f64,
    /// Corner radius, as a fraction of the shorter output side.
    pub corner_radius: f64,
    /// 0 = no shadow, 1 = strong.
    pub shadow: f64,
    /// 0 = off, 1 = a full 360 degree shutter.
    pub motion_blur: f64,
    pub cursor: CursorSettings,
    pub camera: CameraSettings,
    /// `None` means "work the zooms out from the clicks".
    pub zooms: Option<Vec<ZoomSegment>>,
    /// The parts of the recording to keep, in order. Empty keeps everything.
    pub clips: Vec<Clip>,
    pub aspect: Aspect,
    pub audio: AudioSettings,
}

impl Default for Project {
    fn default() -> Self {
        Self {
            background: Background::default(),
            padding: 0.07,
            corner_radius: 0.016,
            shadow: 0.6,
            motion_blur: 0.5,
            cursor: CursorSettings::default(),
            camera: CameraSettings::default(),
            zooms: None,
            clips: Vec::new(),
            aspect: Aspect::default(),
            audio: AudioSettings::default(),
        }
    }
}

/// Four corner colours (sRGB hex) blended into a soft mesh gradient.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Background {
    pub top_left: String,
    pub top_right: String,
    pub bottom_left: String,
    pub bottom_right: String,
}

impl Default for Background {
    fn default() -> Self {
        Self {
            top_left: "#1b2a6b".into(),
            top_right: "#6a4bd8".into(),
            bottom_left: "#e8698a".into(),
            bottom_right: "#ffb46b".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CursorSettings {
    pub visible: bool,
    /// Multiple of the normal system cursor size.
    pub size: f64,
    /// Seconds of smoothing. 0 keeps the raw hand movement.
    pub smoothing: f64,
    /// Shrink the cursor briefly on each press.
    pub press_effect: bool,
    /// Draw a soft expanding ring on each click.
    pub click_ring: bool,
}

impl Default for CursorSettings {
    fn default() -> Self {
        Self {
            visible: true,
            size: 1.7,
            smoothing: 0.075,
            press_effect: true,
            click_ring: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CameraSettings {
    /// Zoom used when all the action fits comfortably in view.
    pub max_zoom: f64,
    /// Zoom used when the action is spread over most of the screen.
    pub min_zoom: f64,
    /// Seconds for a camera move to (visually) finish.
    pub move_time: f64,
    /// Stay zoomed in this long after the last click or key press.
    pub hold: f64,
    /// Clicks closer together than this share one zoom.
    pub merge_gap: f64,
}

impl Default for CameraSettings {
    fn default() -> Self {
        Self {
            max_zoom: 2.0,
            min_zoom: 1.35,
            move_time: 1.0,
            hold: 1.3,
            merge_gap: 2.6,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ZoomSegment {
    /// Seconds.
    pub start: f64,
    pub end: f64,
    pub zoom: f64,
    /// Fixed spot to look at, as a fraction of the recording's width and
    /// height. `None` follows the clicks and the cursor.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub focus: Option<[f64; 2]>,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Clip {
    /// Seconds in the original recording.
    pub start: f64,
    pub end: f64,
    /// 2 plays twice as fast.
    pub speed: f64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum Aspect {
    #[default]
    #[serde(rename = "16:9")]
    Wide,
    #[serde(rename = "4:3")]
    Classic,
    #[serde(rename = "1:1")]
    Square,
    #[serde(rename = "4:5")]
    Portrait,
    #[serde(rename = "9:16")]
    Vertical,
    /// Same shape as the recording.
    #[serde(rename = "original")]
    Original,
}

impl Aspect {
    pub const ALL: [(Self, &'static str); 6] = [
        (Self::Wide, "Wide 16:9"),
        (Self::Classic, "Classic 4:3"),
        (Self::Square, "Square 1:1"),
        (Self::Portrait, "Portrait 4:5"),
        (Self::Vertical, "Vertical 9:16"),
        (Self::Original, "Same as recording"),
    ];

    /// Output size whose shorter side is `short` (both sides even, as video
    /// encoders require).
    pub fn size(self, short: u32, capture: (u32, u32)) -> (u32, u32) {
        let ratio = match self {
            Self::Wide => 16.0 / 9.0,
            Self::Classic => 4.0 / 3.0,
            Self::Square => 1.0,
            Self::Portrait => 4.0 / 5.0,
            Self::Vertical => 9.0 / 16.0,
            Self::Original => (capture.0 as f64 / capture.1 as f64).clamp(0.25, 4.0),
        };
        let even = |v: f64| ((v / 2.0).round() as u32 * 2).max(2);
        let s = short as f64;
        if ratio >= 1.0 {
            (even(s * ratio), even(s))
        } else {
            (even(s), even(s / ratio))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AudioSettings {
    /// 0 is silent, 1 is as recorded.
    pub microphone: f64,
    pub system: f64,
}

impl Default for AudioSettings {
    fn default() -> Self {
        Self {
            microphone: 1.0,
            system: 0.8,
        }
    }
}

/// Parses `#rrggbb` into 0..1 sRGB components.
pub fn parse_hex(s: &str) -> Option<[f32; 3]> {
    let h = s.strip_prefix('#').unwrap_or(s);
    if h.len() != 6 || !h.is_ascii() {
        return None;
    }
    let c = |i: usize| {
        u8::from_str_radix(&h[i..i + 2], 16)
            .ok()
            .map(|v| v as f32 / 255.0)
    };
    Some([c(0)?, c(2)?, c(4)?])
}
