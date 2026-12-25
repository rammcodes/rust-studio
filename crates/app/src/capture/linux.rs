//! X11 capture. Exists so the whole app can be tested without Windows.

use anyhow::Result;
use studio_core::recording::CursorShape;
use x11rb::{
    connection::Connection,
    protocol::xproto::{ConnectionExt, KeyButMask},
    rust_connection::RustConnection,
};

use super::{stamp, Area, Method, Mouse, Screen, Target};

pub fn targets() -> Vec<Target> {
    let Ok((conn, n)) = x11rb::connect(None) else {
        return Vec::new();
    };
    let root = &conn.setup().roots[n];
    let area = Area {
        x: 0,
        y: 0,
        w: root.width_in_pixels as i32 & !1,
        h: root.height_in_pixels as i32 & !1,
    };
    vec![Target {
        label: format!("Display 1  ({} x {})", area.w, area.h),
        is_window: false,
        area,
        screen: Screen {
            area,
            scale: 1.0,
            ..Default::default()
        },
        window: 0,
    }]
}

pub fn prepare(target: &Target) -> Result<Target> {
    Ok(target.clone())
}

pub fn window_corner(_: &Target) -> Option<(i32, i32)> {
    None
}

pub fn tie_to_app(_: &std::process::Child) {}

pub fn exclude_from_capture(_: &eframe::Frame, _: bool) {}

pub fn methods(target: &Target, fps: u32) -> Vec<Method> {
    let a = target.area;
    let display = std::env::var("DISPLAY").unwrap_or_default();
    let args = format!(
        "-f x11grab -draw_mouse 0 -framerate {fps} -video_size {}x{} -i {display}+{},{} -vf",
        a.w, a.h, a.x, a.y
    );
    let mut args: Vec<String> = args.split(' ').map(String::from).collect();
    args.push(format!(
        "{},scale=out_color_matrix=bt709:out_range=tv,format=yuv420p",
        stamp(fps)
    ));
    let codec = "-colorspace bt709 -color_range tv -c:v libx264 -preset ultrafast -crf 12";
    args.extend(codec.split(' ').map(String::from));
    vec![Method {
        name: "X11",
        args,
        area: a,
        follows_window: false,
    }]
}

pub struct MouseReader {
    conn: RustConnection,
    root: u32,
    keys: [u8; 32],
}

impl MouseReader {
    pub fn new() -> Result<Self> {
        let (conn, n) = x11rb::connect(None)?;
        let root = conn.setup().roots[n].root;
        Ok(Self {
            conn,
            root,
            keys: [0; 32],
        })
    }

    pub fn read(&mut self) -> Mouse {
        let mut m = Mouse {
            x: 0,
            y: 0,
            held: false,
            tapped: false,
            typed: false,
            shape: CursorShape::Arrow,
        };
        if let Some(p) = self
            .conn
            .query_pointer(self.root)
            .ok()
            .and_then(|c| c.reply().ok())
        {
            (m.x, m.y) = (p.root_x as i32, p.root_y as i32);
            m.held = p.mask.contains(KeyButMask::BUTTON1);
        }
        if let Some(k) = self.conn.query_keymap().ok().and_then(|c| c.reply().ok()) {
            m.typed = k
                .keys
                .iter()
                .zip(&self.keys)
                .any(|(new, old)| new & !old != 0);
            self.keys = k.keys;
        }
        m
    }
}

pub const STOP_SHORTCUT: Option<&str> = None;

pub fn stop_shortcut_pressed() -> bool {
    false
}
