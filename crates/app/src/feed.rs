//! Decodes preview frames on a background thread so the window never stalls.

use std::{
    path::PathBuf,
    sync::{Arc, Condvar, Mutex},
    thread,
};

use eframe::egui;
use studio_core::recording::Meta;
use studio_media::Source;

/// Reading on for this long is quicker than jumping.
const READ_AHEAD: f64 = 1.0;

#[derive(Default)]
struct Shared {
    want: Option<f64>,
    ready: Option<Vec<u8>>,
    quit: bool,
}

pub struct Feed {
    shared: Arc<(Mutex<Shared>, Condvar)>,
    ctx: egui::Context,
}

impl Feed {
    pub fn new(ctx: egui::Context, dir: PathBuf, meta: Meta, size: (u32, u32)) -> Self {
        let shared = Arc::new((Mutex::new(Shared::default()), Condvar::new()));
        let inner = shared.clone();
        let own = ctx.clone();
        thread::spawn(move || {
            let fps = meta.fps.min(30.0);
            let mut source: Option<Source> = None;
            loop {
                let t = {
                    let mut s = inner.0.lock().unwrap();
                    loop {
                        if s.quit {
                            return;
                        }
                        // Only the latest request matters when scrubbing fast.
                        if let Some(t) = s.want.take() {
                            break t;
                        }
                        s = inner.1.wait(s).unwrap();
                    }
                };
                let usable = source.as_ref().is_some_and(|s| {
                    t >= s.position() - 1.0 / fps && t < s.position() + READ_AHEAD
                });
                if !usable {
                    source = Source::open(&dir, &meta, t, size, fps).ok();
                }
                let Some(open) = source.as_mut() else {
                    continue;
                };
                match open.frame_at(t) {
                    Ok(Some(pixels)) => {
                        inner.0.lock().unwrap().ready = Some(pixels.to_vec());
                        ctx.request_repaint();
                    }
                    Ok(None) => {}
                    Err(_) => source = None,
                }
            }
        });
        Self { shared, ctx: own }
    }

    pub fn context(&self) -> egui::Context {
        self.ctx.clone()
    }

    /// Asks for the frame at `t` seconds into the recording.
    pub fn request(&self, t: f64) {
        self.shared.0.lock().unwrap().want = Some(t);
        self.shared.1.notify_one();
    }

    /// New pixels, if any arrived since the last call.
    pub fn take(&self) -> Option<Vec<u8>> {
        self.shared.0.lock().unwrap().ready.take()
    }
}

impl Drop for Feed {
    fn drop(&mut self) {
        self.shared.0.lock().unwrap().quit = true;
        self.shared.1.notify_one();
    }
}
