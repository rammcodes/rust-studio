//! The editing screen: preview, settings and timeline.

use std::{fs, path::PathBuf};

use anyhow::{Context, Result};
use eframe::{
    egui::{
        self, vec2, Align, Color32, CornerRadius, Key, Layout, Modifiers, Rect, Sense, Slider,
        Stroke, StrokeKind, Ui,
    },
    egui_wgpu::RenderState,
};
use studio_core::{
    edit::Edit,
    math::Vec2,
    project::{parse_hex, Aspect, Background, Project},
    recording::{AudioKind, Recording},
    Timeline,
};
use studio_render::{wgpu, Gpu, Renderer};

use crate::{
    export_ui::ExportWindow,
    feed::Feed,
    sound::Player,
    theme::{self, dim, icon_button, primary, strong, Icon},
    timeline::{self, Selection},
};

const UNDO_LIMIT: usize = 200;

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Look,
    Cursor,
    Zoom,
    Sound,
}

pub struct Editor {
    gpu: Gpu,
    folder: PathBuf,
    rec: Recording,
    project: Project,
    /// What `timeline`, `edit` and `renderer` currently reflect.
    built: Project,
    /// Last state in the undo history, also what is saved on disk.
    settled: Project,
    undo: Vec<Project>,
    redo: Vec<Project>,
    timeline: Timeline,
    edit: Edit,
    clicks: Vec<f64>,
    renderer: Renderer,
    video: (u32, u32),
    texture: Option<egui::TextureId>,
    feed: Feed,
    player: Player,
    /// Recording time last drawn and last asked for.
    drawn: Option<f64>,
    asked: Option<f64>,
    selection: Selection,
    tab: Tab,
    magnify: f32,
    export: Option<ExportWindow>,
    save_error: Option<String>,
}

impl Editor {
    pub fn open(ctx: &egui::Context, gpu: &Gpu, folder: PathBuf) -> Result<Self> {
        let rec = Recording::load(&folder)?;
        let saved = folder.join("project.json");
        let mut project: Project = if saved.exists() {
            serde_json::from_str(&fs::read_to_string(&saved)?).context("reading project.json")?
        } else {
            Project::default()
        };
        let slow = gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let size = preview_size(&project, &rec, slow);
        if project.zooms.is_none() {
            project.zooms = Some(Timeline::new(&rec, &project, size.0, size.1).zooms);
        }
        let video = fit(
            rec.meta.width,
            rec.meta.height,
            if slow { 1280 } else { 1920 },
        );
        let timeline = Timeline::new(&rec, &project, size.0, size.1);
        let edit = Edit::new(&project.clips, rec.meta.duration);
        Ok(Self {
            renderer: Renderer::new(gpu, size, video, &rec.meta, &project)?,
            feed: Feed::new(ctx.clone(), folder.clone(), rec.meta.clone(), video),
            player: Player::new(&folder, &rec, edit.clone(), project.audio.clone()),
            clicks: timeline.clicks().collect(),
            gpu: gpu.clone(),
            folder,
            rec,
            built: project.clone(),
            settled: project.clone(),
            project,
            undo: Vec::new(),
            redo: Vec::new(),
            timeline,
            edit,
            video,
            texture: None,
            drawn: None,
            asked: None,
            selection: Selection::None,
            tab: Tab::Look,
            magnify: 1.0,
            export: None,
            save_error: None,
        })
    }

    /// Returns true when the user wants to leave.
    pub fn ui(&mut self, ui: &mut Ui, state: &RenderState) -> bool {
        let ctx = ui.ctx().clone();
        if self.export.is_none() {
            self.shortcuts(&ctx);
        }
        let mut leave = false;

        let frame = egui::Frame::new()
            .fill(theme::PANEL)
            .inner_margin(egui::Margin::symmetric(16, 10));
        egui::Panel::top("bar")
            .frame(frame)
            .show(ui, |ui| leave = self.top_bar(ui));
        let frame = egui::Frame::new()
            .fill(theme::BG)
            .inner_margin(egui::Margin::symmetric(0, 8));
        egui::Panel::bottom("timeline")
            .frame(frame)
            .show(ui, |ui| self.bottom(ui));
        let frame = egui::Frame::new().fill(theme::PANEL).inner_margin(18);
        egui::Panel::right("settings")
            .exact_size(320.0)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| {
                egui::ScrollArea::vertical()
                    .auto_shrink([false, false])
                    .show(ui, |ui| self.settings(ui));
            });
        self.rebuild();
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(20);
        egui::CentralPanel::default()
            .frame(frame)
            .show(ui, |ui| self.preview(ui, state));

        if let Some(window) = &mut self.export {
            if !window.show(&ctx, &self.gpu, &self.folder, &self.rec, &self.project) {
                self.export = None;
            }
        }
        self.settle(&ctx);
        if self.player.is_playing() {
            ctx.request_repaint();
        }
        if leave {
            self.player.pause();
            self.free_texture(state);
        }
        leave
    }

    fn top_bar(&mut self, ui: &mut Ui) -> bool {
        let mut leave = false;
        ui.horizontal(|ui| {
            leave = icon_button(ui, Icon::Back, "Back", true, true).clicked();
            let name = self
                .folder
                .file_name()
                .map(|n| n.to_string_lossy().into_owned());
            ui.label(strong(name.unwrap_or_default()));
            if let Some(e) = &self.save_error {
                ui.colored_label(theme::RECORD, "Changes are not being saved")
                    .on_hover_text(e);
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if primary(ui, "Export", theme::ACCENT, vec2(96.0, 32.0)).clicked() {
                    self.player.pause();
                    self.export = Some(ExportWindow::new());
                }
                let current = Aspect::ALL.iter().find(|a| a.0 == self.project.aspect);
                egui::ComboBox::from_id_salt("aspect")
                    .selected_text(current.map_or("", |a| a.1))
                    .width(150.0)
                    .show_ui(ui, |ui| {
                        for (aspect, name) in Aspect::ALL {
                            ui.selectable_value(&mut self.project.aspect, aspect, name);
                        }
                    });
                let redo = icon_button(ui, Icon::Redo, "Redo", false, !self.redo.is_empty());
                if redo.on_hover_text("Redo (Ctrl+Y)").clicked() {
                    self.step_history(false);
                }
                let undo = icon_button(ui, Icon::Undo, "Undo", false, !self.undo.is_empty());
                if undo.on_hover_text("Undo (Ctrl+Z)").clicked() {
                    self.step_history(true);
                }
            });
        });
        leave
    }

    fn bottom(&mut self, ui: &mut Ui) {
        let time = self.player.time();
        egui::Frame::new()
            .inner_margin(egui::Margin::symmetric(18, 0))
            .show(ui, |ui| {
                ui.horizontal(|ui| {
                    let (icon, name) = if self.player.is_playing() {
                        (Icon::Pause, "Pause")
                    } else {
                        (Icon::Play, "Play")
                    };
                    let play = icon_button(ui, icon, name, false, true);
                    if play.on_hover_text(format!("{name} (Space)")).clicked() {
                        self.player.toggle();
                    }
                    ui.label(theme::clock(time));
                    ui.label(dim(format!("/ {}", theme::clock(self.edit.duration()))));
                    ui.add_space(12.0);
                    let split = icon_button(ui, Icon::Split, "Split", true, true);
                    if split
                        .on_hover_text("Cut the clip in two at the playhead (S)")
                        .clicked()
                    {
                        self.split();
                    }
                    let delete = icon_button(ui, Icon::Delete, "Delete", true, self.can_delete());
                    if delete
                        .on_hover_text("Remove the selected clip or zoom (Delete)")
                        .clicked()
                    {
                        self.delete();
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.add(
                            Slider::new(&mut self.magnify, 1.0..=20.0)
                                .logarithmic(true)
                                .show_value(false),
                        );
                        ui.label(dim("Timeline zoom"));
                    });
                });
            });
        ui.add_space(4.0);
        let mut zooms = self.project.zooms.take().unwrap_or_default();
        let seek = timeline::Timeline {
            time,
            edit: &self.edit,
            clips: &mut self.project.clips,
            zooms: &mut zooms,
            clicks: &self.clicks,
            selection: &mut self.selection,
            duration: self.rec.meta.duration,
            magnify: self.magnify,
        }
        .show(ui);
        self.project.zooms = Some(zooms);
        if let Selection::Zoom(_) = self.selection {
            if ui.input(|i| i.pointer.any_released()) {
                self.tab = Tab::Zoom;
            }
        }
        if let Some(t) = seek {
            self.player.seek(t);
        }
    }

    fn settings(&mut self, ui: &mut Ui) {
        ui.spacing_mut().slider_width = (ui.available_width() - 70.0).max(80.0);
        if let Selection::Clip(i) = self.selection {
            self.clip_settings(ui, i);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 4.0;
            for (tab, name) in [
                (Tab::Look, "Look"),
                (Tab::Cursor, "Cursor"),
                (Tab::Zoom, "Zoom"),
                (Tab::Sound, "Sound"),
            ] {
                ui.selectable_value(&mut self.tab, tab, name);
            }
        });
        ui.add_space(10.0);
        match self.tab {
            Tab::Look => self.look(ui),
            Tab::Cursor => self.cursor(ui),
            Tab::Zoom => self.zoom(ui),
            Tab::Sound => self.sound(ui),
        }
    }

    fn clip_settings(&mut self, ui: &mut Ui, i: usize) {
        let Some(clip) = self.edit.clips.get(i).copied() else {
            return;
        };
        ui.label(strong("Selected clip"));
        ui.label(dim("Speed"));
        ui.horizontal(|ui| {
            for speed in [0.5, 1.0, 1.5, 2.0, 4.0] {
                if ui
                    .selectable_label(clip.speed == speed, format!("{speed}x"))
                    .clicked()
                {
                    let mut clips = self.edit.clips.clone();
                    clips[i].speed = speed;
                    self.project.clips = clips;
                }
            }
        });
        ui.add_space(6.0);
        ui.separator();
        ui.add_space(6.0);
    }

    fn look(&mut self, ui: &mut Ui) {
        ui.label(strong("Background"));
        let p = &mut self.project;
        ui.horizontal_wrapped(|ui| {
            ui.spacing_mut().item_spacing = vec2(8.0, 8.0);
            for colours in PRESETS {
                let bg = preset(colours);
                let (rect, r) = ui.allocate_exact_size(vec2(47.0, 36.0), Sense::click());
                swatch(ui, rect, &bg);
                if p.background == bg {
                    let edge = Stroke::new(2.0, Color32::WHITE);
                    ui.painter().rect_stroke(
                        rect,
                        CornerRadius::same(3),
                        edge,
                        StrokeKind::Outside,
                    );
                }
                if r.on_hover_cursor(egui::CursorIcon::PointingHand).clicked() {
                    p.background = bg;
                }
            }
        });
        ui.horizontal(|ui| {
            ui.label(dim("Your colours"));
            let bg = &mut p.background;
            for hex in [
                &mut bg.top_left,
                &mut bg.top_right,
                &mut bg.bottom_left,
                &mut bg.bottom_right,
            ] {
                let mut c = parse_hex(hex)
                    .unwrap_or_default()
                    .map(|v| (v * 255.0).round() as u8);
                if ui.color_edit_button_srgb(&mut c).changed() {
                    *hex = format!("#{:02x}{:02x}{:02x}", c[0], c[1], c[2]);
                }
            }
        });
        ui.add_space(10.0);
        ui.label(strong("Frame"));
        percent(ui, "Space around", &mut p.padding, 0.0..=0.25, 100.0);
        percent(
            ui,
            "Rounded corners",
            &mut p.corner_radius,
            0.0..=0.06,
            1000.0,
        );
        percent(ui, "Shadow", &mut p.shadow, 0.0..=1.0, 100.0);
        ui.add_space(10.0);
        ui.label(strong("Motion"));
        percent(ui, "Motion blur", &mut p.motion_blur, 0.0..=1.0, 100.0);
    }

    fn cursor(&mut self, ui: &mut Ui) {
        let c = &mut self.project.cursor;
        ui.checkbox(&mut c.visible, "Show the cursor");
        ui.add_enabled_ui(c.visible, |ui| {
            percent(ui, "Size", &mut c.size, 0.5..=4.0, 100.0);
            percent(ui, "Smoothing", &mut c.smoothing, 0.0..=0.2, 500.0);
            ui.checkbox(&mut c.press_effect, "Shrink when clicking");
        });
        ui.checkbox(&mut c.click_ring, "Show a ring on clicks");
    }

    fn zoom(&mut self, ui: &mut Ui) {
        let mut pick_spot = false;
        if let Selection::Zoom(i) = self.selection {
            if let Some(z) = self.project.zooms.as_mut().and_then(|z| z.get_mut(i)) {
                ui.label(strong("Selected zoom"));
                ui.label(dim("How close"));
                ui.add(
                    Slider::new(&mut z.zoom, 1.0..=4.0)
                        .fixed_decimals(1)
                        .suffix("x"),
                );
                ui.label(dim("Look at"));
                let mut fixed = z.focus.is_some();
                ui.horizontal(|ui| {
                    ui.selectable_value(&mut fixed, false, "The cursor");
                    ui.selectable_value(&mut fixed, true, "A fixed spot");
                });
                if fixed != z.focus.is_some() {
                    z.focus = fixed.then_some([0.5, 0.5]);
                    pick_spot = fixed;
                }
                if fixed {
                    ui.label(dim("Click the preview to choose the spot."));
                }
                ui.add_space(6.0);
                ui.separator();
                ui.add_space(6.0);
            }
        } else {
            ui.label(dim("Click a purple block on the timeline to change it. Click an empty part of that row to add a zoom."));
            ui.add_space(8.0);
        }
        if pick_spot {
            self.show_selected_zoom();
        }
        ui.label(strong("All zooms"));
        ui.label(dim("Time to zoom in or out"));
        let move_time = &mut self.project.camera.move_time;
        ui.add(
            Slider::new(move_time, 0.4..=2.5)
                .fixed_decimals(1)
                .suffix("s"),
        );
        ui.add_space(6.0);
        if ui.button("Zoom on clicks automatically").clicked() {
            let auto = Project {
                zooms: None,
                ..self.project.clone()
            };
            let size = self.renderer.size();
            self.project.zooms = Some(Timeline::new(&self.rec, &auto, size.0, size.1).zooms);
            self.selection = Selection::None;
        }
        if ui.button("Remove all zooms").clicked() {
            self.project.zooms = Some(Vec::new());
            self.selection = Selection::None;
        }
    }

    /// Moves the playhead into the selected zoom, so its effect can be seen.
    fn show_selected_zoom(&mut self) {
        let Selection::Zoom(i) = self.selection else {
            return;
        };
        let Some(z) = self.project.zooms.as_ref().and_then(|z| z.get(i)) else {
            return;
        };
        self.player.pause();
        let now = self.edit.to_source(self.player.time()).1;
        if now < z.start + 0.8 || now > z.end {
            let t = (z.start + self.project.camera.move_time * 1.2).min(z.end - 0.05);
            self.player.seek(self.edit.to_output_near(t.max(z.start)));
        }
    }

    fn sound(&mut self, ui: &mut Ui) {
        let has = |kind| self.rec.meta.audio.iter().any(|t| t.kind == kind);
        let (mic, system) = (has(AudioKind::Microphone), has(AudioKind::System));
        if !mic && !system {
            ui.label(dim("This recording has no sound. Turn on the microphone or computer sound before you record."));
            return;
        }
        let a = &mut self.project.audio;
        if mic {
            percent(ui, "Microphone volume", &mut a.microphone, 0.0..=2.0, 100.0);
        }
        if system {
            percent(ui, "Computer sound volume", &mut a.system, 0.0..=2.0, 100.0);
        }
    }

    fn preview(&mut self, ui: &mut Ui, state: &RenderState) {
        let (_, t) = self.edit.to_source(self.player.time());
        if self.asked != Some(t) {
            self.asked = Some(t);
            self.feed.request(t);
        }
        if let Some(pixels) = self.feed.take() {
            self.renderer.set_screen(&pixels);
            self.drawn = None;
        }
        if self.drawn != Some(t) {
            self.renderer.draw(&self.timeline, t, 60.0);
            self.drawn = Some(t);
        }
        let texture = *self.texture.get_or_insert_with(|| {
            let view = self.renderer.target_view();
            state.renderer.write().register_native_texture(
                &state.device,
                &view,
                wgpu::FilterMode::Linear,
            )
        });

        let (w, h) = self.renderer.size();
        let space = ui.available_rect_before_wrap();
        let k = (space.width() / w as f32).min(space.height() / h as f32);
        let rect = Rect::from_center_size(space.center(), vec2(w as f32, h as f32) * k);
        let r = ui.interact(rect, ui.scope_id().with("preview"), Sense::click_and_drag());
        egui::Image::new((texture, rect.size()))
            .corner_radius(6)
            .paint_at(ui, rect);

        let mut picked = None;
        if let Selection::Zoom(i) = self.selection {
            let zoom = self.project.zooms.as_mut().and_then(|z| z.get_mut(i));
            if let Some(focus) = zoom.and_then(|z| z.focus.as_mut()) {
                let camera = self.timeline.at(t).camera;
                if let Some(p) = r.interact_pointer_pos().filter(|_| r.clicked()) {
                    let uv = (p - rect.min) / rect.size();
                    let canvas = Vec2::new(
                        camera.centre.x + (uv.x as f64 - 0.5) * camera.width,
                        camera.centre.y + (uv.y as f64 - 0.5) * camera.width,
                    );
                    let f = self.timeline.layout.canvas_to_fraction(canvas);
                    *focus = [f.x.clamp(0.0, 1.0), f.y.clamp(0.0, 1.0)];
                    picked = Some(());
                }
                let spot = Vec2::new(focus[0], focus[1]);
                let c = self.timeline.layout.fraction_to_canvas(spot) - camera.centre;
                let at = rect.center()
                    + vec2(
                        (c.x / camera.width) as f32 * rect.width(),
                        (c.y / camera.width) as f32 * rect.height(),
                    );
                let painter = ui.painter().with_clip_rect(rect);
                painter.circle_stroke(at, 13.0, Stroke::new(4.0, Color32::from_black_alpha(120)));
                painter.circle_stroke(at, 13.0, Stroke::new(2.0, Color32::WHITE));
                painter.circle_filled(at, 3.0, Color32::WHITE);
                r.on_hover_cursor(egui::CursorIcon::Crosshair);
            } else if r.clicked() {
                self.player.toggle();
            }
        } else if r.clicked() {
            self.player.toggle();
        }
        if picked.is_some() {
            self.show_selected_zoom();
            ui.ctx().request_repaint();
        }
    }

    /// Brings everything derived from the project up to date.
    fn rebuild(&mut self) {
        if self.project == self.built {
            return;
        }
        let slow = self.gpu.adapter.get_info().device_type == wgpu::DeviceType::Cpu;
        let size = preview_size(&self.project, &self.rec, slow);
        // Keep showing the same moment when clips change around it.
        let (_, now) = self.edit.to_source(self.player.time());
        self.edit = Edit::new(&self.project.clips, self.rec.meta.duration);
        self.timeline = Timeline::new(&self.rec, &self.project, size.0, size.1);
        self.player.update(&self.edit, &self.project.audio);
        if self.project.clips != self.built.clips {
            self.player.seek(self.edit.to_output_near(now));
        }
        if size != self.renderer.size() {
            if let Ok(r) = Renderer::new(&self.gpu, size, self.video, &self.rec.meta, &self.project)
            {
                self.renderer = r;
                self.texture = None;
                self.asked = None;
                self.feed = Feed::new(
                    self.feed.context(),
                    self.folder.clone(),
                    self.rec.meta.clone(),
                    self.video,
                );
            }
        }
        // Colours come from pickers and presets, so they always parse.
        let _ = self.renderer.set_style(&self.project);
        self.drawn = None;
        self.built.clone_from(&self.project);
    }

    /// Once the user lets go, records an undo step and saves.
    fn settle(&mut self, ctx: &egui::Context) {
        if self.project == self.settled || ctx.input(|i| i.pointer.any_down()) {
            return;
        }
        self.undo.push(self.settled.clone());
        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
        self.redo.clear();
        self.settled.clone_from(&self.project);
        self.save();
    }

    fn save(&mut self) {
        let result = serde_json::to_string_pretty(&self.project)
            .map_err(anyhow::Error::from)
            .and_then(|s| Ok(fs::write(self.folder.join("project.json"), s)?));
        self.save_error = result.err().map(|e| format!("{e:#}"));
    }

    fn step_history(&mut self, back: bool) {
        let (from, to) = if back {
            (&mut self.undo, &mut self.redo)
        } else {
            (&mut self.redo, &mut self.undo)
        };
        let Some(p) = from.pop() else { return };
        to.push(std::mem::replace(&mut self.settled, p));
        self.project.clone_from(&self.settled);
        self.selection = Selection::None;
        self.save();
    }

    fn split(&mut self) {
        let mut edit = self.edit.clone();
        if edit.split(self.player.time()) {
            self.project.clips = edit.clips;
            self.selection = Selection::None;
        }
    }

    fn can_delete(&self) -> bool {
        match self.selection {
            Selection::None => false,
            // Something has to be left to export.
            Selection::Clip(i) => self.edit.clips.len() > 1 && i < self.edit.clips.len(),
            Selection::Zoom(_) => true,
        }
    }

    fn delete(&mut self) {
        if !self.can_delete() {
            return;
        }
        match self.selection {
            Selection::Clip(i) => {
                let mut clips = self.edit.clips.clone();
                clips.remove(i);
                self.project.clips = clips;
            }
            Selection::Zoom(i) => {
                if let Some(z) = self.project.zooms.as_mut().filter(|z| i < z.len()) {
                    z.remove(i);
                }
            }
            Selection::None => {}
        }
        self.selection = Selection::None;
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let hit = |m, k| ctx.input_mut(|i| i.consume_key(m, k));
        if hit(Modifiers::COMMAND | Modifiers::SHIFT, Key::Z) || hit(Modifiers::COMMAND, Key::Y) {
            self.step_history(false);
        } else if hit(Modifiers::COMMAND, Key::Z) {
            self.step_history(true);
        }
        if hit(Modifiers::NONE, Key::Space) {
            self.player.toggle();
        }
        if hit(Modifiers::NONE, Key::S) {
            self.split();
        }
        if hit(Modifiers::NONE, Key::Delete) || hit(Modifiers::NONE, Key::Backspace) {
            self.delete();
        }
        for (key, step) in [(Key::ArrowLeft, -1.0 / 30.0), (Key::ArrowRight, 1.0 / 30.0)] {
            if hit(Modifiers::NONE, key) {
                self.player.pause();
                self.player.seek(self.player.time() + step);
            }
        }
    }

    fn free_texture(&mut self, state: &RenderState) {
        if let Some(id) = self.texture.take() {
            state.renderer.write().free_texture(&id);
        }
    }
}

fn preview_size(project: &Project, rec: &Recording, slow: bool) -> (u32, u32) {
    project.aspect.size(
        if slow { 540 } else { 1080 },
        (rec.meta.width, rec.meta.height),
    )
}

/// Shrinks a size to at most `max` wide, keeping its shape.
fn fit(w: u32, h: u32, max: u32) -> (u32, u32) {
    if w <= max {
        return (w, h);
    }
    (
        max,
        ((h as f64 * max as f64 / w as f64 / 2.0).round() as u32 * 2).max(2),
    )
}

fn percent(
    ui: &mut Ui,
    name: &str,
    value: &mut f64,
    range: std::ops::RangeInclusive<f64>,
    scale: f64,
) {
    ui.label(dim(name));
    let mut shown = (*value * scale).round();
    let range = (range.start() * scale).round()..=(range.end() * scale).round();
    if ui
        .add(Slider::new(&mut shown, range).fixed_decimals(0))
        .changed()
    {
        *value = shown / scale;
    }
}

/// Top left, top right, bottom left, bottom right.
const PRESETS: [[&str; 4]; 15] = [
    ["#1b2a6b", "#6a4bd8", "#e8698a", "#ffb46b"],
    ["#0f2f4f", "#1f7a8c", "#58b4ae", "#d8f3dc"],
    ["#f6d5c3", "#f2a7a0", "#c9a7eb", "#8fb8ed"],
    ["#0b1020", "#1c2541", "#3a506b", "#5bc0be"],
    ["#3a1c71", "#a03a7e", "#d76d77", "#ffaf7b"],
    ["#0b3d2e", "#1f7a4d", "#a3c957", "#f2e8a0"],
    ["#dfe9f3", "#c3d5ea", "#f3e9f0", "#ffffff"],
    ["#ff7a59", "#ff4e6a", "#ffb347", "#ffd56b"],
    ["#2b5876", "#4e4376", "#5b7fb5", "#a18cd1"],
    ["#232526", "#38393d", "#2b2c30", "#55575e"],
    ["#16171a", "#16171a", "#16171a", "#16171a"],
    ["#ffffff", "#ffffff", "#ffffff", "#ffffff"],
    ["#d9dce3", "#d9dce3", "#d9dce3", "#d9dce3"],
    ["#3457d5", "#3457d5", "#3457d5", "#3457d5"],
    ["#1f9d72", "#1f9d72", "#1f9d72", "#1f9d72"],
];

fn preset(c: [&str; 4]) -> Background {
    let [top_left, top_right, bottom_left, bottom_right] = c.map(String::from);
    Background {
        top_left,
        top_right,
        bottom_left,
        bottom_right,
    }
}

fn swatch(ui: &Ui, rect: Rect, bg: &Background) {
    let colour = |hex: &str| {
        let [r, g, b] = parse_hex(hex)
            .unwrap_or_default()
            .map(|v| (v * 255.0) as u8);
        Color32::from_rgb(r, g, b)
    };
    let mut mesh = egui::Mesh::default();
    for (at, hex) in [
        (rect.left_top(), &bg.top_left),
        (rect.right_top(), &bg.top_right),
        (rect.left_bottom(), &bg.bottom_left),
        (rect.right_bottom(), &bg.bottom_right),
    ] {
        mesh.colored_vertex(at, colour(hex));
    }
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(1, 2, 3);
    ui.painter().add(mesh);
    // Keeps swatches as dark as the panel visible.
    let edge = Stroke::new(1.0, Color32::from_white_alpha(28));
    ui.painter()
        .rect_stroke(rect, CornerRadius::ZERO, edge, StrokeKind::Inside);
}
