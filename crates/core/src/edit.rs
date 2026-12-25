//! Maps between time in the finished video and time in the recording, once
//! parts have been trimmed, cut out or sped up.

use crate::project::Clip;

/// Clips shorter than this are too short to see or grab.
pub const MIN_CLIP: f64 = 0.1;

#[derive(Debug, Clone, PartialEq)]
pub struct Edit {
    /// Never empty.
    pub clips: Vec<Clip>,
}

impl Edit {
    pub fn new(clips: &[Clip], duration: f64) -> Self {
        let mut clips: Vec<Clip> = clips
            .iter()
            .map(|c| Clip {
                start: c.start.clamp(0.0, duration),
                end: c.end.clamp(0.0, duration),
                speed: if c.speed.is_finite() {
                    c.speed.clamp(0.25, 16.0)
                } else {
                    1.0
                },
            })
            .filter(|c| c.end - c.start > 1e-3)
            .collect();
        if clips.is_empty() {
            clips.push(Clip {
                start: 0.0,
                end: duration,
                speed: 1.0,
            });
        }
        Self { clips }
    }

    pub fn duration(&self) -> f64 {
        self.clips.iter().map(length).sum()
    }

    /// Which clip is playing at output time `t`, and the recording time.
    pub fn to_source(&self, t: f64) -> (usize, f64) {
        let mut left = t.max(0.0);
        for (i, c) in self.clips.iter().enumerate() {
            let len = length(c);
            if left < len || i + 1 == self.clips.len() {
                return (i, (c.start + left * c.speed).min(c.end));
            }
            left -= len;
        }
        unreachable!("an edit always has a clip")
    }

    /// Output time at which clip `i` begins.
    pub fn clip_start(&self, i: usize) -> f64 {
        self.clips[..i].iter().map(length).sum()
    }

    /// Output time showing recording time `t`, or `None` if it was cut out.
    pub fn to_output(&self, t: f64) -> Option<f64> {
        let i = self.clips.iter().position(|c| c.start <= t && t <= c.end)?;
        Some(self.clip_start(i) + (t - self.clips[i].start) / self.clips[i].speed)
    }

    /// Like [`Self::to_output`], but times that were cut out give the nearest
    /// later moment that was kept.
    pub fn to_output_near(&self, t: f64) -> f64 {
        let mut out = 0.0;
        for c in &self.clips {
            if t <= c.end {
                return out + (t - c.start).max(0.0) / c.speed;
            }
            out += length(c);
        }
        out
    }

    /// Splits the clip under output time `t`. Returns false too near an edge.
    pub fn split(&mut self, t: f64) -> bool {
        let (i, at) = self.to_source(t);
        let c = self.clips[i];
        if at - c.start < MIN_CLIP || c.end - at < MIN_CLIP {
            return false;
        }
        self.clips[i].end = at;
        self.clips.insert(i + 1, Clip { start: at, ..c });
        true
    }
}

pub fn length(c: &Clip) -> f64 {
    (c.end - c.start) / c.speed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn clip(start: f64, end: f64, speed: f64) -> Clip {
        Clip { start, end, speed }
    }

    #[test]
    fn maps_there_and_back() {
        let e = Edit::new(&[clip(1.0, 3.0, 1.0), clip(5.0, 9.0, 2.0)], 10.0);
        assert_eq!(e.duration(), 4.0);
        assert_eq!(e.to_source(0.5), (0, 1.5));
        assert_eq!(e.to_source(3.0), (1, 7.0));
        assert_eq!(e.to_source(99.0), (1, 9.0));
        assert_eq!(e.to_output(7.0), Some(3.0));
        assert_eq!(e.to_output(4.0), None);
        assert_eq!(e.to_output_near(4.0), 2.0);
        assert_eq!(e.to_output_near(0.0), 0.0);
        assert_eq!(e.to_output_near(10.0), 4.0);
    }

    #[test]
    fn splitting_keeps_the_length_and_ignores_edges() {
        let mut e = Edit::new(&[], 10.0);
        assert!(e.split(4.0));
        assert!(!e.split(4.05));
        assert_eq!(e.clips.len(), 2);
        assert_eq!(e.duration(), 10.0);
    }

    #[test]
    fn bad_clips_fall_back_to_the_whole_recording() {
        let e = Edit::new(&[clip(8.0, 2.0, 1.0)], 10.0);
        assert_eq!(e.clips, [clip(0.0, 10.0, 1.0)]);
    }
}
