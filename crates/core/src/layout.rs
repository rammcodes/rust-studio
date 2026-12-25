//! Where the recording sits on the canvas.

use crate::{math::Vec2, project::Project, recording::Meta};

/// Canvas coordinates run 0..1 on both axes, whatever the output shape.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    /// Top left of the recording, in canvas units.
    pub origin: Vec2,
    /// Size of the recording, in canvas units.
    pub size: Vec2,
    /// Output pixels per captured pixel, before any zoom.
    pub scale: f64,
    capture: Vec2,
}

impl Layout {
    pub fn new(out_w: u32, out_h: u32, meta: &Meta, project: &Project) -> Self {
        let out = Vec2::new(out_w as f64, out_h as f64);
        let capture = Vec2::new(meta.width as f64, meta.height as f64);
        let pad = project.padding.clamp(0.0, 0.4) * out.x.min(out.y);
        let scale = ((out.x - 2.0 * pad) / capture.x).min((out.y - 2.0 * pad) / capture.y);
        let size = Vec2::new(capture.x * scale / out.x, capture.y * scale / out.y);
        let origin = Vec2::new((1.0 - size.x) / 2.0, (1.0 - size.y) / 2.0);
        Self {
            origin,
            size,
            scale,
            capture,
        }
    }

    /// Captured pixels to canvas units.
    pub fn to_canvas(&self, p: Vec2) -> Vec2 {
        Vec2::new(
            self.origin.x + p.x / self.capture.x * self.size.x,
            self.origin.y + p.y / self.capture.y * self.size.y,
        )
    }

    /// A 0..1 position inside the recording to canvas units.
    pub fn fraction_to_canvas(&self, p: Vec2) -> Vec2 {
        Vec2::new(
            self.origin.x + p.x * self.size.x,
            self.origin.y + p.y * self.size.y,
        )
    }

    /// The reverse of [`Self::fraction_to_canvas`].
    pub fn canvas_to_fraction(&self, p: Vec2) -> Vec2 {
        Vec2::new(
            (p.x - self.origin.x) / self.size.x,
            (p.y - self.origin.y) / self.size.y,
        )
    }
}
