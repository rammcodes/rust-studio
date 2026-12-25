//! Turns the raw, shaky mouse log into a smooth path.
//!
//! We have the whole recording up front, so instead of a filter that trails
//! behind the hand we use a symmetric Gaussian, which adds no lag. The path is
//! then nudged so it passes exactly through every press and release: a smooth
//! cursor that misses the button it is clicking looks broken.

use crate::{
    math::{smoothstep, Vec2},
    project::CursorSettings,
    recording::{CursorShape, Event, Recording},
};

/// Internal sampling rate. High enough that linear interpolation between
/// samples is invisible, even in slow motion.
pub const RATE: f64 = 240.0;

/// A mouse log only has entries while the mouse moves. A gap longer than this
/// means the hand was still, not that it was gliding slowly.
const STILL_GAP: f64 = 0.040;
/// Movement (captured pixels) while held down that counts as a drag.
const DRAG_DISTANCE: f64 = 6.0;

#[derive(Debug, Clone, Copy)]
pub struct Press {
    pub down: f64,
    pub up: f64,
    pub at: Vec2,
    drag: bool,
}

#[derive(Debug)]
pub struct CursorTrack {
    path: Vec<Vec2>,
    pub presses: Vec<Press>,
    shapes: Vec<(f64, CursorShape)>,
}

impl CursorTrack {
    pub fn new(rec: &Recording, settings: &CursorSettings) -> Self {
        let mut points: Vec<(f64, Vec2)> = Vec::new();
        let mut shapes = Vec::new();
        for e in &rec.events {
            match e.event {
                Event::Move { x, y } | Event::Down { x, y } | Event::Up { x, y } => {
                    points.push((e.t, Vec2::new(x, y)));
                }
                Event::Cursor { shape } => shapes.push((e.t, shape)),
                Event::Key | Event::Scroll => {}
            }
        }
        if points.is_empty() {
            let centre = Vec2::new(rec.meta.width as f64 / 2.0, rec.meta.height as f64 / 2.0);
            points.push((0.0, centre));
        }

        let presses = find_presses(rec, &points);
        let n = (rec.meta.duration * RATE).ceil() as usize + 1;
        let raw = resample(&points, n);
        let mut path = gaussian(&raw, settings.smoothing * RATE);

        // Drags (drawing, selecting text) need to stay close to the hand.
        if presses.iter().any(|p| p.drag) {
            let light = gaussian(&raw, settings.smoothing * RATE * 0.3);
            for (i, p) in path.iter_mut().enumerate() {
                let w = drag_weight(&presses, i as f64 / RATE);
                *p = p.lerp(light[i], w);
            }
        }
        pin_to_presses(&mut path, &presses, &points, settings.smoothing);
        Self {
            path,
            presses,
            shapes,
        }
    }

    /// Position in captured pixels.
    pub fn at(&self, t: f64) -> Vec2 {
        sample(&self.path, t)
    }

    pub fn shape_at(&self, t: f64) -> CursorShape {
        let i = self.shapes.partition_point(|s| s.0 <= t);
        if i == 0 {
            CursorShape::default()
        } else {
            self.shapes[i - 1].1
        }
    }

    /// How "pressed" the cursor looks: 0 at rest, 1 fully pressed, dipping
    /// slightly below 0 on release so it springs back rather than just stopping.
    pub fn press_at(&self, t: f64) -> f64 {
        const LEAD: f64 = 0.05;
        const PRESS: f64 = 0.09;
        const RELEASE: f64 = 0.38;
        // Quick taps still need to be long enough to see.
        const MIN_HOLD: f64 = 0.10;
        let i = self.presses.partition_point(|p| p.down - LEAD <= t);
        if i == 0 {
            return 0.0;
        }
        let p = &self.presses[i - 1];
        let down = smoothstep((t - (p.down - LEAD)) / PRESS);
        let since_up = t - p.up.max(p.down + MIN_HOLD);
        if since_up <= 0.0 {
            return down;
        }
        let x = since_up / RELEASE;
        if x >= 1.0 {
            0.0
        } else {
            (1.0 - x).powi(2) * (x * 1.5 * std::f64::consts::PI).cos()
        }
    }
}

fn find_presses(rec: &Recording, points: &[(f64, Vec2)]) -> Vec<Press> {
    let mut out: Vec<Press> = Vec::new();
    let mut held: Option<Press> = None;
    for e in &rec.events {
        match e.event {
            Event::Down { x, y } => {
                // A lost release (e.g. focus switch) must not swallow the next click.
                out.extend(held.take());
                held = Some(Press {
                    down: e.t,
                    up: e.t,
                    at: Vec2::new(x, y),
                    drag: false,
                });
            }
            Event::Up { .. } => {
                if let Some(mut p) = held.take() {
                    p.up = e.t;
                    out.push(p);
                }
            }
            _ => {}
        }
    }
    out.extend(held);
    for p in &mut out {
        let from = points.partition_point(|q| q.0 < p.down);
        p.drag = points[from..]
            .iter()
            .take_while(|q| q.0 <= p.up)
            .any(|q| (q.1 - p.at).length() > DRAG_DISTANCE);
    }
    out
}

fn raw_at(points: &[(f64, Vec2)], t: f64) -> Vec2 {
    let i = points.partition_point(|p| p.0 <= t);
    if i == 0 {
        return points[0].1;
    }
    let (t0, a) = points[i - 1];
    let Some(&(t1, b)) = points.get(i) else {
        return a;
    };
    let t0 = if t1 - t0 > STILL_GAP {
        t1 - STILL_GAP / 2.0
    } else {
        t0
    };
    if t <= t0 || t1 <= t0 {
        a
    } else {
        a.lerp(b, (t - t0) / (t1 - t0))
    }
}

fn resample(points: &[(f64, Vec2)], n: usize) -> Vec<Vec2> {
    (0..n).map(|i| raw_at(points, i as f64 / RATE)).collect()
}

fn gaussian(src: &[Vec2], sigma: f64) -> Vec<Vec2> {
    if sigma < 0.5 {
        return src.to_vec();
    }
    let r = (sigma * 3.0).ceil() as isize;
    let mut kernel: Vec<f64> = (-r..=r)
        .map(|k| (-0.5 * (k as f64 / sigma).powi(2)).exp())
        .collect();
    let sum: f64 = kernel.iter().sum();
    kernel.iter_mut().for_each(|k| *k /= sum);
    let last = src.len() as isize - 1;
    (0..src.len() as isize)
        .map(|i| {
            kernel.iter().zip(-r..=r).fold(Vec2::ZERO, |acc, (w, k)| {
                acc + src[(i + k).clamp(0, last) as usize] * *w
            })
        })
        .collect()
}

fn drag_weight(presses: &[Press], t: f64) -> f64 {
    const FADE: f64 = 0.15;
    presses
        .iter()
        .filter(|p| p.drag && t > p.down - FADE && t < p.up + FADE)
        .map(|p| smoothstep((t - p.down + FADE) / FADE).min(smoothstep((p.up + FADE - t) / FADE)))
        .fold(0.0, f64::max)
}

/// Adds a slowly varying offset that is exactly right at each press/release
/// and fades to nothing away from them.
fn pin_to_presses(path: &mut [Vec2], presses: &[Press], points: &[(f64, Vec2)], smoothing: f64) {
    let fade = (smoothing * 3.0).max(0.10);
    let mut pins: Vec<(f64, Vec2)> = Vec::new();
    for t in presses.iter().flat_map(|p| [p.down, p.up]) {
        if pins.last().is_none_or(|l| t > l.0) {
            pins.push((t, raw_at(points, t) - sample(path, t)));
        }
    }
    let mut next = 0;
    for (i, p) in path.iter_mut().enumerate() {
        let t = i as f64 / RATE;
        while next < pins.len() && pins[next].0 <= t {
            next += 1;
        }
        let before = next.checked_sub(1).map(|k| pins[k]);
        let after = pins.get(next).copied();
        *p = *p
            + match (before, after) {
                (Some(a), Some(b)) if b.0 - a.0 < 2.0 * fade => {
                    a.1.lerp(b.1, smoothstep((t - a.0) / (b.0 - a.0)))
                }
                _ => {
                    let a =
                        before.map_or(Vec2::ZERO, |a| a.1 * (1.0 - smoothstep((t - a.0) / fade)));
                    let b =
                        after.map_or(Vec2::ZERO, |b| b.1 * (1.0 - smoothstep((b.0 - t) / fade)));
                    a + b
                }
            };
    }
}

pub(crate) fn sample(path: &[Vec2], t: f64) -> Vec2 {
    let x = (t * RATE).clamp(0.0, (path.len() - 1) as f64);
    let i = x as usize;
    path[i].lerp(path[(i + 1).min(path.len() - 1)], x - i as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::recording::{Meta, TimedEvent};

    fn recording(events: Vec<(f64, Event)>) -> Recording {
        let meta = Meta {
            width: 1000,
            height: 1000,
            fps: 60.0,
            duration: 4.0,
            ..Default::default()
        };
        Recording::new(
            meta,
            events
                .into_iter()
                .map(|(t, event)| TimedEvent { t, event })
                .collect(),
        )
    }

    /// A fast sweep with 3px of shake, clicking while still moving.
    fn shaky() -> Recording {
        let mut ev = Vec::new();
        for i in 0..250 {
            let t = 0.5 + i as f64 * 0.008;
            let shake = if i % 2 == 0 { 3.0 } else { -3.0 };
            ev.push((
                t,
                Event::Move {
                    x: 100.0 + i as f64 * 3.0,
                    y: 500.0 + shake,
                },
            ));
        }
        ev.push((1.5, Event::Down { x: 478.0, y: 503.0 }));
        ev.push((1.58, Event::Up { x: 505.0, y: 497.0 }));
        recording(ev)
    }

    fn roughness(at: impl Fn(f64) -> Vec2) -> f64 {
        (0..200)
            .map(|i| {
                let t = 1.7 + i as f64 * 0.003;
                (at(t + 0.004) - at(t) * 2.0 + at(t - 0.004)).length()
            })
            .sum()
    }

    #[test]
    fn removes_shake() {
        let rec = shaky();
        let raw = CursorTrack::new(
            &rec,
            &CursorSettings {
                smoothing: 0.0,
                ..Default::default()
            },
        );
        let smooth = CursorTrack::new(&rec, &CursorSettings::default());
        assert!(roughness(|t| smooth.at(t)) < roughness(|t| raw.at(t)) * 0.02);
    }

    #[test]
    fn hits_every_press_and_release() {
        let track = CursorTrack::new(&shaky(), &CursorSettings::default());
        assert!((track.at(1.5) - Vec2::new(478.0, 503.0)).length() < 1.0);
        assert!((track.at(1.58) - Vec2::new(505.0, 497.0)).length() < 1.0);
    }

    #[test]
    fn stays_put_until_the_mouse_really_moves() {
        let rec = recording(vec![
            (0.0, Event::Move { x: 100.0, y: 100.0 }),
            (3.0, Event::Move { x: 900.0, y: 100.0 }),
        ]);
        let track = CursorTrack::new(&rec, &CursorSettings::default());
        assert!((track.at(2.5).x - 100.0).abs() < 0.01);
        assert!((track.at(3.5).x - 900.0).abs() < 0.01);
    }

    #[test]
    fn copes_with_no_mouse_at_all_and_a_lost_release() {
        let track = CursorTrack::new(&recording(vec![]), &CursorSettings::default());
        assert!((track.at(1.0) - Vec2::new(500.0, 500.0)).length() < 1e-6);
        let track = CursorTrack::new(
            &recording(vec![
                (1.0, Event::Down { x: 1.0, y: 1.0 }),
                (2.0, Event::Down { x: 2.0, y: 2.0 }),
                (2.1, Event::Up { x: 2.0, y: 2.0 }),
            ]),
            &CursorSettings::default(),
        );
        assert_eq!(track.presses.len(), 2);
    }

    #[test]
    fn press_animation_is_continuous() {
        let track = CursorTrack::new(&shaky(), &CursorSettings::default());
        let mut last = 0.0;
        for i in 0..4000 {
            let p = track.press_at(i as f64 * 0.001);
            assert!((p - last).abs() < 0.05, "jump at {}ms: {last} -> {p}", i);
            last = p;
        }
        assert!(track.press_at(1.56) > 0.95);
    }
}
