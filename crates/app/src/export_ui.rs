//! The export window: choose a format, watch progress, open the result.

use std::{
    path::{Path, PathBuf},
    process::Command,
    sync::{
        atomic::{AtomicBool, AtomicU32, Ordering},
        Arc,
    },
    thread::{self, JoinHandle},
    time::Instant,
};

use anyhow::Result;
use eframe::egui::{self, vec2, Ui};
use studio_core::{project::Project, recording::Recording};
use studio_media::{export, ExportOptions, Format};
use studio_render::Gpu;

use crate::{
    home,
    theme::{self, dim, primary, strong},
};

struct Job {
    worker: Option<JoinHandle<Result<bool>>>,
    /// Thousandths.
    progress: Arc<AtomicU32>,
    cancel: Arc<AtomicBool>,
    output: PathBuf,
    started: Instant,
}

enum Stage {
    Choosing,
    Running(Job),
    Done(PathBuf),
    Failed(String),
}

pub struct ExportWindow {
    stage: Stage,
    format: Format,
    size: u32,
    fps: u32,
}

impl ExportWindow {
    pub fn new() -> Self {
        Self {
            stage: Stage::Choosing,
            format: Format::Mp4,
            size: 1080,
            fps: 60,
        }
    }

    /// Returns false once the window should close.
    pub fn show(
        &mut self,
        ctx: &egui::Context,
        gpu: &Gpu,
        folder: &Path,
        rec: &Recording,
        project: &Project,
    ) -> bool {
        self.check();
        let mut open = true;
        let running = matches!(self.stage, Stage::Running(_));
        let shown = theme::dialog(ctx, "export").show(ctx, |ui| {
            ui.set_width(400.0);
            match &mut self.stage {
                Stage::Choosing => {
                    ui.heading("Export");
                    ui.add_space(8.0);
                    row(ui, "Format", &mut self.format, &[(Format::Mp4, "MP4 video"), (Format::Gif, "GIF")]);
                    if self.format == Format::Mp4 {
                        row(ui, "Size", &mut self.size, &[(720, "720p"), (1080, "1080p"), (1440, "1440p"), (2160, "4K")]);
                        row(ui, "Smoothness", &mut self.fps, &[(30, "30 fps"), (60, "60 fps")]);
                    } else {
                        ui.label(dim("GIFs are saved smaller, at 15 fps and without sound, to keep the file a sensible size."));
                    }
                    ui.add_space(14.0);
                    ui.horizontal(|ui| {
                        if primary(ui, "Export", theme::ACCENT, vec2(120.0, 38.0)).clicked() {
                            if let Some(output) = choose_file(folder, self.format) {
                                self.stage = Stage::Running(self.start(ctx, gpu, folder, rec, project, output));
                            }
                        }
                        if ui.button("Cancel").clicked() {
                            open = false;
                        }
                    });
                }
                Stage::Running(job) => {
                    let done = job.progress.load(Ordering::Relaxed) as f32 / 1000.0;
                    ui.heading("Exporting");
                    ui.add_space(8.0);
                    ui.add(egui::ProgressBar::new(done).desired_height(10.0).fill(theme::ACCENT));
                    let spent = job.started.elapsed().as_secs_f32();
                    ui.label(dim(if done > 0.03 {
                        let left = (spent / done - spent).ceil() as u32;
                        format!("{:.0}%   about {} left", done * 100.0, minutes(left))
                    } else {
                        "Getting started...".into()
                    }));
                    ui.add_space(8.0);
                    if ui.button("Cancel").clicked() {
                        job.cancel.store(true, Ordering::Relaxed);
                    }
                }
                Stage::Done(path) => {
                    ui.heading("Your video is ready");
                    ui.add_space(8.0);
                    ui.label(dim(path.display().to_string()));
                    ui.add_space(8.0);
                    ui.horizontal(|ui| {
                        if primary(ui, "Play video", theme::ACCENT, vec2(120.0, 38.0)).clicked() {
                            open_path(path);
                        }
                        if ui.button("Show in folder").clicked() {
                            show_in_folder(path);
                        }
                        if ui.button("Close").clicked() {
                            open = false;
                        }
                    });
                }
                Stage::Failed(why) => {
                    ui.heading("The export did not work");
                    ui.add_space(8.0);
                    egui::ScrollArea::vertical().max_height(240.0).show(ui, |ui| ui.label(&*why));
                    ui.add_space(8.0);
                    if ui.button("Close").clicked() {
                        open = false;
                    }
                }
            }
        });
        open && (running || !shown.should_close())
    }

    fn check(&mut self) {
        let Stage::Running(job) = &mut self.stage else {
            return;
        };
        if !job.worker.as_ref().is_some_and(|w| w.is_finished()) {
            return;
        }
        let result = job.worker.take().expect("checked above").join();
        self.stage = match result {
            Ok(Ok(true)) => Stage::Done(job.output.clone()),
            Ok(Ok(false)) => Stage::Choosing,
            Ok(Err(e)) => Stage::Failed(format!("{e:#}")),
            Err(_) => Stage::Failed("The exporter crashed.".into()),
        };
    }

    fn start(
        &self,
        ctx: &egui::Context,
        gpu: &Gpu,
        folder: &Path,
        rec: &Recording,
        project: &Project,
        output: PathBuf,
    ) -> Job {
        let capture = (rec.meta.width, rec.meta.height);
        let gif = self.format == Format::Gif;
        let opts = ExportOptions {
            output: output.clone(),
            format: self.format,
            size: project
                .aspect
                .size(if gif { 480 } else { self.size }, capture),
            fps: if gif { 15.0 } else { self.fps as f64 },
            crf: 18,
            range: None,
        };
        let progress = Arc::new(AtomicU32::new(0));
        let cancel = Arc::new(AtomicBool::new(false));
        let (p, c) = (progress.clone(), cancel.clone());
        let (ctx, gpu, folder) = (ctx.clone(), gpu.clone(), folder.to_path_buf());
        let (rec, project) = (rec.clone(), project.clone());
        let worker = thread::spawn(move || {
            let result = export(&gpu, &folder, &rec, &project, &opts, |done| {
                let now = (done * 1000.0) as u32;
                if p.swap(now, Ordering::Relaxed) != now {
                    ctx.request_repaint();
                }
                !c.load(Ordering::Relaxed)
            });
            // Wake the window once this thread has really ended.
            ctx.request_repaint_after(std::time::Duration::from_millis(60));
            result
        });
        Job {
            worker: Some(worker),
            progress,
            cancel,
            output,
            started: Instant::now(),
        }
    }
}

fn row<T: Copy + PartialEq>(ui: &mut Ui, name: &str, value: &mut T, options: &[(T, &str)]) {
    ui.horizontal(|ui| {
        let left = egui::Layout::left_to_right(egui::Align::Center);
        ui.allocate_ui_with_layout(vec2(92.0, 30.0), left, |ui| {
            ui.set_min_width(92.0);
            ui.label(strong(name));
        });
        for (v, text) in options {
            ui.selectable_value(value, *v, *text);
        }
    });
}

fn minutes(seconds: u32) -> String {
    match seconds {
        0..=59 => format!("{seconds} seconds"),
        60..=119 => "1 minute".into(),
        _ => format!("{} minutes", seconds / 60),
    }
}

fn choose_file(folder: &Path, format: Format) -> Option<PathBuf> {
    let ext = if format == Format::Gif { "gif" } else { "mp4" };
    let name = folder
        .file_name()
        .map_or("Video".into(), |n| n.to_string_lossy().into_owned());
    let library = home::library();
    let _ = std::fs::create_dir_all(&library);
    #[cfg(windows)]
    return rfd::FileDialog::new()
        .set_title("Save video")
        .set_directory(&library)
        .set_file_name(format!("{name}.{ext}"))
        .add_filter(ext.to_uppercase(), &[ext])
        .save_file();
    #[cfg(not(windows))]
    Some(library.join(format!("{name}.{ext}")))
}

fn open_path(path: &Path) {
    let program = if cfg!(windows) {
        "explorer"
    } else {
        "xdg-open"
    };
    let _ = Command::new(program).arg(path).spawn();
}

fn show_in_folder(path: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // Explorer needs its own unusual quoting here.
        let arg = format!("/select,\"{}\"", path.display());
        let _ = Command::new("explorer").raw_arg(arg).spawn();
    }
    #[cfg(not(windows))]
    open_path(path.parent().unwrap_or(path));
}
