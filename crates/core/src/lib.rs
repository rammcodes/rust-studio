//! The zoom engine: pure logic, no graphics and nothing OS-specific.
//!
//! [`Timeline`] answers one question: what does the scene look like at time
//! `t`? The preview and the exporter both ask it, so they always agree.

pub mod camera;
pub mod cursor;
pub mod edit;
pub mod layout;
pub mod math;
pub mod project;
pub mod recording;

use camera::{Camera, CameraTrack};
use cursor::CursorTrack;
use layout::Layout;
use math::Vec2;
use project::{Project, ZoomSegment};
use recording::{CursorShape, Recording};

/// Seconds a click ring takes to expand and fade.
const RING_TIME: f64 = 0.55;

pub struct Timeline {
    pub layout: Layout,
    pub zooms: Vec<ZoomSegment>,
    cursor: CursorTrack,
    camera: CameraTrack,
    /// Output pixels per cursor-artwork unit, before zoom and press effect.
    cursor_scale: f64,
    press_effect: bool,
    click_ring: bool,
    cursor_visible: bool,
}

#[derive(Debug, Clone, Copy)]
pub struct Ring {
    pub centre: Vec2,
    /// 0 when the click lands, 1 when the ring has gone.
    pub progress: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct Scene {
    pub camera: Camera,
    /// Canvas units.
    pub cursor: Vec2,
    pub cursor_visible: bool,
    pub cursor_scale: f64,
    pub shape: CursorShape,
    pub ring: Option<Ring>,
}

impl Timeline {
    pub fn new(rec: &Recording, project: &Project, out_w: u32, out_h: u32) -> Self {
        let layout = Layout::new(out_w, out_h, &rec.meta, project);
        let cursor = CursorTrack::new(rec, &project.cursor);
        let cfg = &project.camera;
        let (zooms, camera) = match &project.zooms {
            // Zooms the user placed are respected exactly as they are.
            Some(z) => (
                z.clone(),
                CameraTrack::new(z, &cursor, &layout, cfg, rec.meta.duration),
            ),
            None => camera::plan(rec, &cursor, &layout, cfg),
        };
        Self {
            layout,
            zooms,
            cursor,
            camera,
            cursor_scale: layout.scale * rec.meta.ui_scale * project.cursor.size,
            press_effect: project.cursor.press_effect,
            click_ring: project.cursor.click_ring,
            cursor_visible: project.cursor.visible,
        }
    }

    pub fn at(&self, t: f64) -> Scene {
        let press = if self.press_effect {
            self.cursor.press_at(t)
        } else {
            0.0
        };
        let ring = self.click_ring.then(|| self.ring_at(t)).flatten();
        Scene {
            camera: self.camera.at(t),
            cursor: self.layout.to_canvas(self.cursor.at(t)),
            cursor_visible: self.cursor_visible,
            cursor_scale: self.cursor_scale * (1.0 - 0.2 * press),
            shape: self.cursor.shape_at(t),
            ring,
        }
    }

    /// Times of every click, for showing on the editor's timeline.
    pub fn clicks(&self) -> impl Iterator<Item = f64> + '_ {
        self.cursor.presses.iter().map(|p| p.down)
    }

    fn ring_at(&self, t: f64) -> Option<Ring> {
        let i = self.cursor.presses.partition_point(|p| p.down <= t);
        let p = self.cursor.presses[..i].last()?;
        let progress = (t - p.down) / RING_TIME;
        (progress < 1.0).then(|| Ring {
            centre: self.layout.to_canvas(p.at),
            progress,
        })
    }
}
