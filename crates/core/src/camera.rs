//! Decides where to zoom, and moves the camera there smoothly.
//!
//! The camera is a rectangle over the canvas (background + recording), stored
//! as a centre and a width, where width 1 shows everything and 0.5 is a 2x
//! zoom. All three numbers go through identical springs. That matters twice:
//! * zooms travel in a straight line towards a fixed point instead of swerving
//! * a critically damped spring outputs a weighted average of its past targets,
//!   so if every target keeps the view on the canvas, every frame does too.

use crate::{
    cursor::{CursorTrack, RATE},
    layout::Layout,
    math::{Spring, Vec2},
    project::{CameraSettings, ZoomSegment},
    recording::{Event, Recording},
};

/// The camera re-centres on a click further than this from the view centre
/// (as a fraction of the view).
const COMFORT: f64 = 0.27;
/// Between clicks, the cursor may wander this far before the camera follows.
const LEASH: f64 = 0.40;
/// Clicks must land within this distance of the view centre (0.5 = the edge).
const CLICK_EDGE: f64 = 0.44;
/// Fastest comfortable pan, in view widths per second.
const PAN_SPEED: f64 = 0.7;
/// How much of the background border to push out of view when zoomed in.
const BORDER_CROP: f64 = 1.5;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Camera {
    pub centre: Vec2,
    pub width: f64,
}

impl Camera {
    pub const FULL: Self = Self {
        centre: Vec2::new(0.5, 0.5),
        width: 1.0,
    };
}

/// Works out zoom segments from clicks and typing.
pub fn auto_zooms(rec: &Recording, layout: &Layout, cfg: &CameraSettings) -> Vec<ZoomSegment> {
    struct Group {
        first: f64,
        last: f64,
        zoom: f64,
        click: (f64, Vec2),
    }
    let mut groups: Vec<Group> = Vec::new();
    for e in &rec.events {
        let current = groups.last_mut().filter(|g| e.t - g.last <= cfg.merge_gap);
        match (&e.event, current) {
            (Event::Down { x, y }, current) => {
                let at = layout.to_canvas(Vec2::new(*x, *y));
                match current {
                    Some(g) => {
                        // Too far apart to share a view and too soon to pan
                        // comfortably? Then zoom in less.
                        let d = at - g.click.1;
                        let dist = d.x.abs().max(d.y.abs()).max(1e-6);
                        let fits = 2.0 * COMFORT / dist;
                        let pans = PAN_SPEED * (e.t - g.click.0) / dist;
                        g.zoom = g.zoom.min(fits.max(pans));
                        g.last = e.t;
                        g.click = (e.t, at);
                    }
                    None => groups.push(Group {
                        first: e.t,
                        last: e.t,
                        zoom: cfg.max_zoom,
                        click: (e.t, at),
                    }),
                }
            }
            // Typing keeps a zoom alive but never starts one: we would not
            // know where to look.
            (Event::Key, Some(g)) => g.last = e.t,
            _ => {}
        }
    }

    let mut out: Vec<ZoomSegment> = Vec::new();
    for g in groups {
        let seg = ZoomSegment {
            start: (g.first - lead(cfg)).max(0.0),
            end: (g.last + cfg.hold).min(rec.meta.duration),
            zoom: g.zoom.clamp(cfg.min_zoom.min(cfg.max_zoom), cfg.max_zoom),
            focus: None,
        };
        match out.last_mut() {
            // Zooming out only to dive straight back in is dizzying.
            Some(prev) if seg.start - prev.end < cfg.move_time * 0.5 => {
                prev.end = seg.end;
                prev.zoom = prev.zoom.min(seg.zoom);
            }
            _ => out.push(seg),
        }
    }
    out
}

/// Plans zooms automatically, then checks the resulting camera path and backs
/// off any zoom that would leave a click outside (or barely inside) the view.
pub fn plan(
    rec: &Recording,
    cursor: &CursorTrack,
    layout: &Layout,
    cfg: &CameraSettings,
) -> (Vec<ZoomSegment>, CameraTrack) {
    let mut zooms = auto_zooms(rec, layout, cfg);
    loop {
        let track = CameraTrack::new(&zooms, cursor, layout, cfg, rec.meta.duration);
        let mut too_tight: Vec<usize> = cursor
            .presses
            .iter()
            .filter(|p| {
                let view = track.at(p.down);
                let d = layout.to_canvas(p.at) - view.centre;
                d.x.abs().max(d.y.abs()) > CLICK_EDGE * view.width
            })
            .filter_map(|p| {
                zooms
                    .iter()
                    .position(|z| z.start <= p.down && p.down <= z.end)
            })
            .filter(|&z| zooms[z].zoom > 1.0)
            .collect();
        too_tight.dedup();
        if too_tight.is_empty() {
            return (zooms, track);
        }
        for z in too_tight {
            zooms[z].zoom = (zooms[z].zoom - 0.1).max(1.0);
        }
        // A barely-there zoom looks like a mistake.
        zooms
            .iter_mut()
            .filter(|z| z.zoom < 1.12)
            .for_each(|z| z.zoom = 1.0);
    }
}

/// How long before a click the camera sets off, so it has all but arrived.
fn lead(cfg: &CameraSettings) -> f64 {
    cfg.move_time * 0.8
}

#[derive(Debug)]
pub struct CameraTrack {
    samples: Vec<Camera>,
}

impl CameraTrack {
    pub fn new(
        zooms: &[ZoomSegment],
        cursor: &CursorTrack,
        layout: &Layout,
        cfg: &CameraSettings,
        duration: f64,
    ) -> Self {
        let n = (duration * RATE).ceil() as usize + 1;
        let omega = 5.4 / cfg.move_time.max(0.05);
        let lead = lead(cfg);
        let clicks: Vec<(f64, Vec2)> = cursor
            .presses
            .iter()
            .map(|p| (p.down, layout.to_canvas(p.at)))
            .collect();

        // Two springs in series: the first, quicker one softens the instant
        // the camera sets off, the second does the travelling.
        let start = [0.5, 0.5, 1.0].map(Spring::at);
        let (mut soft, mut main) = (start, start);
        let mut focus: Option<(usize, Vec2)> = None;
        let mut samples = Vec::with_capacity(n);
        for i in 0..n {
            let t = i as f64 / RATE;
            let target = match zooms.iter().position(|z| z.start <= t && t < z.end) {
                None => {
                    focus = None;
                    Camera::FULL
                }
                Some(s) => {
                    let seg = &zooms[s];
                    let width = 1.0 / seg.zoom.max(1.0);
                    if let Some([x, y]) = seg.focus {
                        let spot = layout.fraction_to_canvas(Vec2::new(x, y));
                        let centre = keep_on_canvas(spot, width, layout);
                        focus = Some((s, centre));
                        soft_step(&mut soft, &mut main, centre, width, omega, &mut samples);
                        continue;
                    }
                    let k = clicks.partition_point(|c| c.0 < t);
                    let next = clicks.get(k).filter(|c| c.0 < seg.end);
                    let coming = next.filter(|c| c.0 - t <= lead + 0.01).map(|c| c.1);
                    let mut f = match focus {
                        Some((seg, f)) if seg == s => f,
                        _ => next.map_or_else(|| layout.to_canvas(cursor.at(t + lead)), |c| c.1),
                    };
                    if let Some(click) = coming {
                        let d = click - f;
                        if d.x.abs().max(d.y.abs()) > COMFORT * width {
                            f = click;
                        }
                    } else {
                        let c = layout.to_canvas(cursor.at(t + lead * 0.4));
                        let reach = LEASH * width;
                        f.x = f.x.clamp(c.x - reach, c.x + reach);
                        f.y = f.y.clamp(c.y - reach, c.y + reach);
                    }
                    let centre = keep_on_canvas(f, width, layout);
                    // Remember the clamped spot, or the camera would sit still
                    // while an off-canvas focus point travels back.
                    focus = Some((s, centre));
                    Camera { centre, width }
                }
            };
            soft_step(
                &mut soft,
                &mut main,
                target.centre,
                target.width,
                omega,
                &mut samples,
            );
        }
        Self { samples }
    }

    pub fn at(&self, t: f64) -> Camera {
        let x = (t * RATE).clamp(0.0, (self.samples.len() - 1) as f64);
        let i = x as usize;
        let (a, b) = (
            self.samples[i],
            self.samples[(i + 1).min(self.samples.len() - 1)],
        );
        let k = x - i as f64;
        Camera {
            centre: a.centre.lerp(b.centre, k),
            width: a.width + (b.width - a.width) * k,
        }
    }
}

/// Advances both spring stages one sample towards a target view.
fn soft_step(
    soft: &mut [Spring; 3],
    main: &mut [Spring; 3],
    centre: Vec2,
    width: f64,
    omega: f64,
    out: &mut Vec<Camera>,
) {
    let goal = [centre.x, centre.y, width];
    let now: [f64; 3] = std::array::from_fn(|a| {
        let g = soft[a].step(goal[a], omega * 3.5, 1.0 / RATE);
        main[a].step(g, omega, 1.0 / RATE)
    });
    out.push(Camera {
        centre: Vec2::new(now[0], now[1]),
        width: now[2],
    });
}

/// Limits are linear in `width`, which keeps the allowed region convex (see
/// the module docs for why that matters).
fn limit(width: f64, border: f64) -> f64 {
    let crop = (border * BORDER_CROP).min(0.45);
    width / 2.0 + crop * (1.0 - width)
}

fn keep_on_canvas(c: Vec2, width: f64, layout: &Layout) -> Vec2 {
    let axis = |c: f64, border: f64| {
        let low = limit(width, border).min(0.5);
        // A thin sliver of background along one edge looks like a mistake, so
        // show either a proper border or none at all.
        let flush = (border + width / 2.0).min(0.5);
        let snap = |c: f64| match c {
            c if c >= flush => c,
            c if c > (low + flush) / 2.0 => flush,
            _ => low,
        };
        if c <= 0.5 {
            snap(c)
        } else {
            1.0 - snap(1.0 - c)
        }
    };
    Vec2::new(axis(c.x, layout.origin.x), axis(c.y, layout.origin.y))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        project::Project,
        recording::{Meta, TimedEvent},
    };

    fn setup(clicks: &[(f64, f64, f64)]) -> (Recording, Layout, CursorTrack, CameraSettings) {
        let meta = Meta {
            width: 1920,
            height: 1080,
            fps: 60.0,
            duration: 20.0,
            ..Default::default()
        };
        let mut ev = vec![];
        for &(t, x, y) in clicks {
            for i in 0..50 {
                ev.push((t - 0.5 + i as f64 * 0.008, Event::Move { x, y }));
            }
            ev.push((t, Event::Down { x, y }));
            ev.push((t + 0.08, Event::Up { x, y }));
        }
        let events = ev
            .into_iter()
            .map(|(t, event)| TimedEvent { t, event })
            .collect();
        let rec = Recording::new(meta, events);
        let project = Project::default();
        let layout = Layout::new(1920, 1080, &rec.meta, &project);
        let cursor = CursorTrack::new(&rec, &project.cursor);
        (rec, layout, cursor, project.camera)
    }

    fn run(clicks: &[(f64, f64, f64)]) -> (CameraTrack, Layout, Vec<ZoomSegment>) {
        let (rec, layout, cursor, cfg) = setup(clicks);
        let (zooms, track) = plan(&rec, &cursor, &layout, &cfg);
        (track, layout, zooms)
    }

    const BUSY: &[(f64, f64, f64)] = &[
        (2.0, 1900.0, 10.0),
        (2.6, 20.0, 1070.0),
        (4.0, 960.0, 540.0),
        (9.0, 5.0, 5.0),
        (14.0, 1915.0, 1075.0),
        (15.5, 1000.0, 1075.0),
    ];

    #[test]
    fn never_shows_past_the_canvas() {
        let (cam, ..) = run(BUSY);
        for i in 0..20_000 {
            let c = cam.at(i as f64 * 0.001);
            let h = c.width / 2.0;
            for v in [c.centre.x, c.centre.y] {
                assert!(v - h > -1e-9 && v + h < 1.0 + 1e-9, "{c:?} at {i}ms");
            }
        }
    }

    #[test]
    fn every_click_is_in_view() {
        let (cam, layout, _) = run(BUSY);
        for &(t, x, y) in BUSY {
            let c = cam.at(t);
            let d = layout.to_canvas(Vec2::new(x, y)) - c.centre;
            let off = d.x.abs().max(d.y.abs()) / c.width;
            assert!(
                off <= CLICK_EDGE || c.width > 0.999,
                "click at {t}s is {off:.2} views from centre"
            );
        }
    }

    #[test]
    fn has_no_sudden_jumps_in_speed() {
        let (cam, ..) = run(BUSY);
        let dt = 1.0 / RATE;
        for i in 2..(20.0 * RATE) as usize {
            let t = i as f64 * dt;
            let v = |t: f64| (cam.at(t).centre - cam.at(t - dt).centre) * RATE;
            assert!((v(t) - v(t - dt)).length() < 0.12, "speed jump at {t}s");
        }
    }

    #[test]
    fn settled_views_have_a_full_border_or_none() {
        let (_, layout, ..) = setup(&[]);
        let width = 0.5;
        for i in 0..=1000 {
            let y = keep_on_canvas(Vec2::new(0.5, i as f64 / 1000.0), width, &layout).y;
            let shown = layout.origin.y - (y - width / 2.0);
            let full = layout.origin.y + width / 2.0 - limit(width, layout.origin.y);
            assert!(
                shown < 1e-9 || (shown - full).abs() < 1e-9,
                "{shown} of border at {y}"
            );
        }
    }

    #[test]
    fn zooms_in_and_back_out() {
        let (cam, _, zooms) = run(&[(5.0, 600.0, 400.0)]);
        assert_eq!(zooms.len(), 1);
        assert_eq!(cam.at(1.0), Camera::FULL);
        assert!(cam.at(5.0).width < 0.62, "{:?}", cam.at(5.0));
        assert!(cam.at(6.2).width < 0.51);
        assert!(cam.at(10.0).width > 0.999);
    }

    #[test]
    fn a_fixed_focus_stays_put() {
        let (_, layout, cursor, cfg) = setup(BUSY);
        let zoom = ZoomSegment {
            start: 1.0,
            end: 8.0,
            zoom: 2.0,
            focus: Some([0.4, 0.6]),
        };
        let cam = CameraTrack::new(&[zoom], &cursor, &layout, &cfg, 20.0);
        let want = layout.fraction_to_canvas(Vec2::new(0.4, 0.6));
        for t in [4.0, 5.0, 6.0, 7.9] {
            assert!((cam.at(t).centre - want).length() < 0.001);
        }
    }

    #[test]
    fn groups_nearby_clicks_and_splits_distant_ones() {
        let near = run(&[
            (3.0, 600.0, 400.0),
            (4.0, 700.0, 450.0),
            (5.5, 620.0, 500.0),
        ])
        .2;
        assert_eq!(near.len(), 1);
        assert_eq!(near[0].zoom, 2.0);
        assert_eq!(run(&[(3.0, 600.0, 400.0), (12.0, 700.0, 450.0)]).2.len(), 2);
        // A quick jump across the whole screen should zoom less.
        let far = run(&[(3.0, 100.0, 100.0), (3.6, 1800.0, 1000.0)]).2;
        assert!(far[0].zoom <= CameraSettings::default().min_zoom);
    }
}
