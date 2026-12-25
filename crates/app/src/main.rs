//! Rust Studio: record the screen, then polish and export the video.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod capture;
mod editor;
mod export_ui;
mod feed;
mod home;
mod sound;
mod theme;
mod timeline;

use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

use anyhow::Result;
use capture::{Options, Recorder, Status};
use editor::Editor;
use eframe::egui::{self, vec2, ViewportCommand, WindowLevel};
use home::Home;
use studio_render::Gpu;

const WINDOW: egui::Vec2 = vec2(1280.0, 800.0);
const BAR: egui::Vec2 = vec2(330.0, 64.0);
const COUNTDOWN: u64 = 3;

enum Screen {
    Home,
    Countdown { from: Instant, options: Options },
    Recording(Recorder),
    Saving(Recorder),
    Editor(Box<Editor>),
}

struct App {
    gpu: Gpu,
    screen: Screen,
    home: Home,
    /// Shown until dismissed.
    message: Option<String>,
}

fn main() -> eframe::Result {
    let gpu = match Gpu::open() {
        Ok(gpu) => gpu,
        Err(e) => return fatal(&format!("{e:#}")),
    };
    let mut options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Rust Studio")
            .with_inner_size(WINDOW)
            .with_min_inner_size(BAR)
            .with_icon(logo(include_bytes!("../assets/logo.png"))),
        centered: true,
        persist_window: false,
        ..Default::default()
    };
    // Share one graphics device between the interface and the video renderer.
    options.wgpu_options.wgpu_setup =
        eframe::egui_wgpu::WgpuSetup::Existing(eframe::egui_wgpu::WgpuSetupExisting {
            instance: gpu.instance.clone(),
            adapter: gpu.adapter.clone(),
            device: gpu.device.clone(),
            queue: gpu.queue.clone(),
        });
    eframe::run_native(
        "Rust Studio",
        options,
        Box::new(|cc| {
            theme::apply(&cc.egui_ctx);
            let mut app = App {
                gpu,
                screen: Screen::Home,
                home: Home::new(),
                message: None,
            };
            // Opening a recording folder with the app goes straight to editing.
            if let Some(folder) = std::env::args_os().nth(1) {
                app.edit(&cc.egui_ctx, folder.into());
            }
            Ok(Box::new(app))
        }),
    )
}

/// There is no console to print to, so show problems in a dialog.
fn fatal(message: &str) -> eframe::Result {
    eprintln!("{message}");
    #[cfg(windows)]
    rfd::MessageDialog::new()
        .set_level(rfd::MessageLevel::Error)
        .set_title("Rust Studio could not start")
        .set_description(message)
        .show();
    std::process::exit(1)
}

/// Reads one of the logo files built into the app.
pub fn logo(png: &[u8]) -> egui::IconData {
    eframe::icon_data::from_png_bytes(png).expect("the logo is a valid PNG")
}

impl App {
    fn edit(&mut self, ctx: &egui::Context, folder: PathBuf) {
        match Editor::open(ctx, &self.gpu, folder) {
            Ok(e) => self.screen = Screen::Editor(Box::new(e)),
            Err(e) => {
                self.message = Some(format!("Could not open that recording: {e:#}"));
                self.go_home();
            }
        }
    }

    fn go_home(&mut self) {
        self.home.refresh();
        self.screen = Screen::Home;
    }

    /// Shrinks the window to a small bar that stays out of the way.
    fn enter_bar(&self, ctx: &egui::Context, frame: &eframe::Frame) {
        capture::exclude_from_capture(frame, true);
        let monitor = ctx
            .input(|i| i.viewport().monitor_size)
            .unwrap_or(vec2(1920.0, 1080.0));
        ctx.send_viewport_cmd(ViewportCommand::Maximized(false));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(BAR));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::AlwaysOnTop));
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(egui::pos2(
            (monitor.x - BAR.x) / 2.0,
            monitor.y - BAR.y - 120.0,
        )));
    }

    fn leave_bar(&self, ctx: &egui::Context, frame: &eframe::Frame) {
        capture::exclude_from_capture(frame, false);
        let monitor = ctx
            .input(|i| i.viewport().monitor_size)
            .unwrap_or(vec2(1920.0, 1080.0));
        let size = WINDOW.min(monitor - vec2(40.0, 100.0));
        ctx.send_viewport_cmd(ViewportCommand::WindowLevel(WindowLevel::Normal));
        ctx.send_viewport_cmd(ViewportCommand::InnerSize(size));
        let corner = (monitor - size) / 2.0;
        ctx.send_viewport_cmd(ViewportCommand::OuterPosition(corner.to_pos2()));
        ctx.send_viewport_cmd(ViewportCommand::Focus);
    }

    fn finished(&mut self, ctx: &egui::Context, result: Result<capture::Finished>) {
        match result {
            Ok(done) => {
                self.edit(ctx, done.folder);
                if !done.warnings.is_empty() {
                    self.message = Some(done.warnings.join("\n"));
                }
            }
            Err(e) => {
                self.message = Some(format!("Recording failed: {e:#}"));
                self.go_home();
            }
        }
    }
}

impl eframe::App for App {
    fn clear_color(&self, _: &egui::Visuals) -> [f32; 4] {
        theme::BG.to_normalized_gamma_f32()
    }

    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        match &mut self.screen {
            Screen::Home => {
                if let Some(action) = self.home.ui(ui) {
                    match action {
                        home::Action::Record(options) => {
                            self.message = None;
                            self.enter_bar(&ctx, frame);
                            self.screen = Screen::Countdown {
                                from: Instant::now(),
                                options: *options,
                            };
                        }
                        home::Action::Edit(folder) => self.edit(&ctx, folder),
                    }
                }
            }
            Screen::Countdown { from, options } => {
                ctx.request_repaint_after(Duration::from_millis(50));
                let left = COUNTDOWN.saturating_sub(from.elapsed().as_secs());
                let cancelled = bar(ui, |ui| {
                    ui.label(theme::strong(format!("Starting in {left}")).size(16.0));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        ui.button("Cancel").clicked()
                    })
                    .inner
                });
                if cancelled {
                    self.leave_bar(&ctx, frame);
                    self.go_home();
                } else if left == 0 {
                    self.screen = Screen::Recording(Recorder::start(options.clone()));
                }
            }
            Screen::Recording(recorder) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                let status = recorder.status();
                let stop = bar(ui, |ui| {
                    let (dot, _) = ui.allocate_exact_size(vec2(12.0, 12.0), egui::Sense::hover());
                    match status {
                        Status::Starting => ui.label("Starting..."),
                        Status::Recording(since) => {
                            ui.painter().circle_filled(dot.center(), 5.0, theme::RECORD);
                            let time = theme::clock(since.elapsed().as_secs_f64());
                            ui.label(theme::strong(time).size(16.0))
                        }
                    };
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        let b = theme::primary(ui, "Stop", theme::RECORD, vec2(84.0, 34.0));
                        match capture::STOP_SHORTCUT {
                            Some(keys) => b.on_hover_text(keys).clicked(),
                            None => b.clicked(),
                        }
                    })
                    .inner
                });
                let recording = matches!(status, Status::Recording(_));
                if recording && stop {
                    recorder.stop();
                    let Screen::Recording(r) = std::mem::replace(&mut self.screen, Screen::Home)
                    else {
                        unreachable!()
                    };
                    self.screen = Screen::Saving(r);
                } else if let Some(result) = recorder.finished() {
                    self.leave_bar(&ctx, frame);
                    self.finished(&ctx, result);
                }
            }
            Screen::Saving(recorder) => {
                ctx.request_repaint_after(Duration::from_millis(50));
                bar(ui, |ui| {
                    ui.spinner();
                    ui.label("Saving...");
                });
                if let Some(result) = recorder.finished() {
                    self.leave_bar(&ctx, frame);
                    self.finished(&ctx, result);
                }
            }
            Screen::Editor(editor) => {
                let state = frame.wgpu_render_state().expect("the app always uses wgpu");
                if editor.ui(ui, state) {
                    self.go_home();
                }
            }
        }
        if let Some(text) = &self.message {
            let shown = theme::dialog(&ctx, "message").show(&ctx, |ui| {
                ui.set_max_width(520.0);
                egui::ScrollArea::vertical()
                    .max_height(320.0)
                    .show(ui, |ui| ui.label(text));
                ui.add_space(8.0);
                ui.button("OK").clicked()
            });
            if shown.inner || shown.should_close() {
                self.message = None;
            }
        }
    }

    /// Closing the window mid-recording must not lose it.
    fn on_exit(&mut self) {
        if let Screen::Recording(r) | Screen::Saving(r) = &mut self.screen {
            r.stop();
            while r.finished().is_none() {
                std::thread::sleep(Duration::from_millis(30));
            }
        }
    }
}

fn bar<R>(ui: &mut egui::Ui, content: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let frame = egui::Frame::new()
        .fill(theme::PANEL)
        .inner_margin(egui::Margin::symmetric(18, 0));
    egui::CentralPanel::default()
        .frame(frame)
        .show(ui, |ui| ui.horizontal_centered(content).inner)
        .inner
}
