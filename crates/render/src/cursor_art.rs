//! Cursor artwork, drawn as vectors so it stays crisp at any zoom.

use tiny_skia::{
    FillRule, LineCap, LineJoin, Paint, Path, PathBuilder, Pixmap, PixmapPaint, Stroke, Transform,
};

/// Texture size of one cursor.
pub const CELL: u32 = 320;
/// Artwork units covered by one cell. One unit is one pixel at 100% scaling.
pub const UNITS: f32 = 48.0;
/// Where the hotspot sits inside the cell, in units (both axes).
pub const ORIGIN: f32 = 16.0;
pub const TEXELS_PER_UNIT: f32 = CELL as f32 / UNITS;

/// Near-black. The shader reads the artwork as linear light, where this is
/// about 13/255 on screen.
const INK: u8 = 1;

/// Premultiplied RGBA cells in the order arrow, hand, text.
pub fn all() -> [Pixmap; 3] {
    [arrow(), hand(), text()].map(with_shadow)
}

fn transform() -> Transform {
    Transform::from_translate(ORIGIN, ORIGIN).post_scale(TEXELS_PER_UNIT, TEXELS_PER_UNIT)
}

fn cell() -> Pixmap {
    Pixmap::new(CELL, CELL).expect("cell size is not zero")
}

fn paint(level: u8) -> Paint<'static> {
    let mut p = Paint::default();
    p.set_color_rgba8(level, level, level, 255);
    p.anti_alias = true;
    p
}

fn stroke(width: f32) -> Stroke {
    Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Default::default()
    }
}

fn path(build: impl FnOnce(&mut PathBuilder)) -> Path {
    let mut b = PathBuilder::new();
    build(&mut b);
    b.finish().expect("cursor paths are never empty")
}

fn arrow() -> Pixmap {
    let shape = path(|b| {
        b.move_to(0.6, 0.8);
        for (x, y) in [
            (0.6, 17.2),
            (4.4, 13.6),
            (6.9, 19.4),
            (9.6, 18.2),
            (7.1, 12.5),
            (12.4, 12.2),
        ] {
            b.line_to(x, y);
        }
        b.close();
    });
    let mut out = cell();
    out.stroke_path(&shape, &paint(255), &stroke(2.7), transform(), None);
    out.stroke_path(&shape, &paint(INK), &stroke(0.5), transform(), None);
    out.fill_path(&shape, &paint(INK), FillRule::Winding, transform(), None);
    out
}

fn hand() -> Pixmap {
    // Thick rounded strokes make natural fingers.
    let line = |x0: f32, y0: f32, x1: f32, y1: f32| {
        path(|b| {
            b.move_to(x0, y0);
            b.line_to(x1, y1);
        })
    };
    let fingers = [
        line(0.0, 1.6, 0.0, 13.0),
        line(3.5, 7.8, 3.5, 13.0),
        line(6.9, 8.5, 6.9, 13.0),
        line(10.1, 9.8, 10.1, 14.0),
        line(-4.4, 10.9, -0.6, 15.0),
    ];
    let palm = path(|b| {
        b.move_to(-1.6, 11.5);
        b.line_to(11.7, 11.5);
        b.line_to(11.7, 14.5);
        b.cubic_to(11.7, 18.0, 10.2, 19.0, 9.8, 21.0);
        b.line_to(0.8, 21.0);
        b.cubic_to(0.4, 19.0, -1.6, 17.6, -3.0, 15.4);
        b.close();
    });
    let mut out = cell();
    for (shade, grow) in [(INK, 2.2), (255, 0.0)] {
        for finger in &fingers {
            out.stroke_path(
                finger,
                &paint(shade),
                &stroke(3.4 + grow),
                transform(),
                None,
            );
        }
        if grow > 0.0 {
            out.stroke_path(&palm, &paint(shade), &stroke(grow), transform(), None);
        }
        out.fill_path(&palm, &paint(shade), FillRule::Winding, transform(), None);
    }
    for (x, top) in [(1.75, 8.6), (5.2, 9.2), (8.5, 10.2)] {
        out.stroke_path(
            &line(x, top, x, 13.0),
            &paint(INK),
            &stroke(0.75),
            transform(),
            None,
        );
    }
    out
}

fn text() -> Pixmap {
    let shape = path(|b| {
        b.move_to(0.0, -7.0);
        b.line_to(0.0, 7.0);
        for s in [-1.0, 1.0] {
            b.move_to(-3.0, 9.0 * s);
            b.quad_to(0.0, 9.0 * s, 0.0, 7.0 * s);
            b.quad_to(0.0, 9.0 * s, 3.0, 9.0 * s);
        }
    });
    let mut out = cell();
    out.stroke_path(&shape, &paint(255), &stroke(3.2), transform(), None);
    out.stroke_path(&shape, &paint(INK), &stroke(1.3), transform(), None);
    out
}

fn with_shadow(art: Pixmap) -> Pixmap {
    let n = CELL as usize;
    let mut alpha: Vec<f32> = art.pixels().iter().map(|p| p.alpha() as f32).collect();
    let r = (TEXELS_PER_UNIT * 0.9) as usize;
    // Three box blurs are very close to a Gaussian.
    for _ in 0..3 {
        for axis in [(1, n), (n, 1)] {
            let src = alpha.clone();
            for line in 0..n {
                for i in 0..n {
                    let (lo, hi) = (i.saturating_sub(r), (i + r).min(n - 1));
                    let sum: f32 = (lo..=hi).map(|k| src[line * axis.1 + k * axis.0]).sum();
                    alpha[line * axis.1 + i * axis.0] = sum / (2 * r + 1) as f32;
                }
            }
        }
    }
    let mut shadow = cell();
    for (px, a) in shadow.data_mut().chunks_exact_mut(4).zip(&alpha) {
        px[3] = (a * 0.42) as u8;
    }
    let mut out = cell();
    let drop = (TEXELS_PER_UNIT * 1.3) as i32;
    let plain = PixmapPaint::default();
    out.draw_pixmap(
        0,
        drop,
        shadow.as_ref(),
        &plain,
        Transform::identity(),
        None,
    );
    out.draw_pixmap(0, 0, art.as_ref(), &plain, Transform::identity(), None);
    out
}
