//! First screen: choose what to record, or open an earlier recording.

use std::{
    fs,
    path::{Path, PathBuf},
};

use eframe::egui::{self, vec2, Align, Color32, CornerRadius, Layout, Sense, Stroke, Ui};
use studio_core::recording::Meta;

use crate::{
    capture::{self, Options, Target},
    sound::{self, Microphone},
    theme::{self, dim, primary, strong},
};

pub enum Action {
    Record(Box<Options>),
    Edit(PathBuf),
}

struct Recent {
    folder: PathBuf,
    name: String,
    detail: String,
}

pub struct Home {
    targets: Vec<Target>,
    chosen: usize,
    windows_tab: bool,
    microphones: Vec<Microphone>,
    microphone: Microphone,
    system_sound: bool,
    recent: Vec<Recent>,
    logo: Option<egui::TextureHandle>,
}

fn videos() -> PathBuf {
    dirs::video_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default()
}

/// Where recordings and exported videos are kept.
pub fn library() -> PathBuf {
    videos().join("Rust Studio")
}

impl Home {
    pub fn new() -> Self {
        let mut home = Self {
            targets: Vec::new(),
            chosen: 0,
            windows_tab: false,
            microphones: sound::microphones(),
            microphone: Microphone::Off,
            system_sound: cfg!(windows),
            recent: Vec::new(),
            logo: None,
        };
        home.refresh();
        home
    }

    pub fn refresh(&mut self) {
        let before = self.targets.get(self.chosen).map(|t| t.label.clone());
        self.targets = capture::targets();
        self.chosen = before
            .and_then(|l| self.targets.iter().position(|t| t.label == l))
            .unwrap_or(0);
        self.recent = recent();
    }

    pub fn ui(&mut self, ui: &mut Ui) -> Option<Action> {
        let mut action = None;
        let frame = egui::Frame::new().fill(theme::PANEL).inner_margin(28);
        egui::Panel::left("record")
            .exact_size(440.0)
            .resizable(false)
            .frame(frame)
            .show(ui, |ui| {
                action = self.record_panel(ui);
            });
        let frame = egui::Frame::new().fill(theme::BG).inner_margin(28);
        egui::CentralPanel::default().frame(frame).show(ui, |ui| {
            if let Some(a) = self.recent_panel(ui) {
                action = Some(a);
            }
        });
        action
    }

    fn record_panel(&mut self, ui: &mut Ui) -> Option<Action> {
        let logo = self.logo.get_or_insert_with(|| {
            let icon = crate::logo(include_bytes!("../assets/logo-small.png"));
            let size = [icon.width as usize, icon.height as usize];
            let image = egui::ColorImage::from_rgba_unmultiplied(size, &icon.rgba);
            ui.ctx()
                .load_texture("logo", image, egui::TextureOptions::LINEAR)
        });
        ui.horizontal(|ui| {
            ui.image((logo.id(), vec2(44.0, 44.0)));
            ui.label(strong("Rust Studio").size(20.0));
        });
        ui.add_space(18.0);
        ui.label(strong("New recording").size(17.0));
        ui.add_space(14.0);
        ui.horizontal(|ui| {
            for (windows, label) in [(false, "Whole screen"), (true, "One window")] {
                if ui
                    .selectable_label(self.windows_tab == windows, label)
                    .clicked()
                {
                    self.windows_tab = windows;
                    self.refresh();
                    let first = self.targets.iter().position(|t| t.is_window == windows);
                    self.chosen = first.unwrap_or(self.chosen);
                }
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                if ui.button("Refresh").clicked() {
                    self.refresh();
                }
            });
        });
        ui.add_space(4.0);

        let shown: Vec<usize> = (0..self.targets.len())
            .filter(|&i| self.targets[i].is_window == self.windows_tab)
            .collect();
        let below = if self.windows_tab { 292.0 } else { 250.0 };
        let height = (ui.available_height() - below).max(80.0);
        egui::ScrollArea::vertical()
            .max_height(height)
            .auto_shrink([false, true])
            .show(ui, |ui| {
                for &i in &shown {
                    let t = &self.targets[i];
                    if choice(ui, &t.label, self.chosen == i) {
                        self.chosen = i;
                    }
                }
                if shown.is_empty() {
                    ui.label(dim(if self.windows_tab {
                    "No open windows found. Open the app you want to record, then press Refresh."
                } else {
                    "No displays found."
                }));
                }
            });

        if self.windows_tab {
            ui.add_space(8.0);
            ui.small(dim(
                "Only the window you pick is recorded. Menus and pop-ups that open outside it \
                 may not show. To include them, record the whole screen.",
            ));
        }
        ui.add_space(14.0);
        ui.label(strong("Sound"));
        ui.horizontal(|ui| {
            ui.label("Microphone");
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let label = |m: &Microphone| match m {
                    Microphone::Off => "Off".to_string(),
                    Microphone::Default => "Default microphone".to_string(),
                    Microphone::Named(n) => n.clone(),
                };
                egui::ComboBox::from_id_salt("mic")
                    .width(230.0)
                    .selected_text(label(&self.microphone))
                    .truncate()
                    .show_ui(ui, |ui| {
                        for m in &self.microphones {
                            ui.selectable_value(&mut self.microphone, m.clone(), label(m));
                        }
                    });
            });
        });
        ui.checkbox(&mut self.system_sound, "Record computer sound");
        ui.add_space(14.0);

        let target = self
            .targets
            .get(self.chosen)
            .filter(|t| t.is_window == self.windows_tab);
        let width = ui.available_width();
        let mut go = false;
        ui.add_enabled_ui(target.is_some(), |ui| {
            go = primary(ui, "Start recording", theme::RECORD, vec2(width, 46.0)).clicked();
        });
        if let Some(keys) = capture::STOP_SHORTCUT {
            ui.small(dim(format!("To stop, press {keys} or use the small bar.")));
        }
        let target = target.filter(|_| go)?.clone();
        let name = chrono::Local::now()
            .format("Recording %Y-%m-%d %H.%M.%S")
            .to_string();
        Some(Action::Record(Box::new(Options {
            target,
            microphone: self.microphone.clone(),
            system_sound: self.system_sound,
            folder: library().join(name),
        })))
    }

    fn recent_panel(&self, ui: &mut Ui) -> Option<Action> {
        ui.heading("Your recordings");
        ui.add_space(14.0);
        if self.recent.is_empty() {
            ui.label(dim(
                "Nothing here yet. Your recordings will show up here to edit.",
            ));
            return None;
        }
        let mut action = None;
        egui::ScrollArea::vertical()
            .auto_shrink([false, false])
            .show(ui, |ui| {
                for r in &self.recent {
                    let size = vec2(ui.available_width(), 62.0);
                    let (rect, response) = ui.allocate_exact_size(size, Sense::click());
                    let fill = if response.hovered() {
                        theme::RAISED
                    } else {
                        theme::PANEL
                    };
                    ui.painter().rect_filled(rect, CornerRadius::same(10), fill);
                    let mut row = ui.new_child(
                        egui::UiBuilder::new()
                            .max_rect(rect.shrink2(vec2(18.0, 10.0)))
                            .layout(Layout::top_down(Align::Min)),
                    );
                    row.spacing_mut().item_spacing.y = 3.0;
                    row.label(strong(&r.name));
                    row.label(dim(&r.detail).size(12.5));
                    if response
                        .on_hover_cursor(egui::CursorIcon::PointingHand)
                        .clicked()
                    {
                        action = Some(Action::Edit(r.folder.clone()));
                    }
                }
            });
        action
    }
}

fn choice(ui: &mut Ui, label: &str, selected: bool) -> bool {
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), 44.0), Sense::click());
    let fill = if response.hovered() {
        Color32::from_rgb(46, 48, 55)
    } else {
        theme::RAISED
    };
    let edge = if selected {
        Stroke::new(2.0, theme::ACCENT)
    } else {
        Stroke::NONE
    };
    ui.painter().rect(
        rect,
        CornerRadius::same(9),
        fill,
        edge,
        egui::StrokeKind::Inside,
    );
    let mut inner = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.shrink2(vec2(14.0, 0.0)))
            .layout(Layout::left_to_right(Align::Center)),
    );
    inner.add(egui::Label::new(label).truncate());
    response.clicked()
}

fn recent() -> Vec<Recent> {
    // The app was first called Glide. Recordings made then still show up.
    let mut folders: Vec<PathBuf> = [library(), videos().join("Glide")]
        .iter()
        .filter_map(|d| fs::read_dir(d).ok())
        .flatten()
        .filter_map(|e| Some(e.ok()?.path()))
        .collect();
    // Names contain the date, so this puts the newest first.
    folders.sort_by(|a, b| b.file_name().cmp(&a.file_name()));
    let sample = std::env::current_exe()
        .ok()
        .and_then(|e| Some(e.parent()?.join("sample-recording")));
    folders.extend(sample);
    folders.iter().filter_map(|f| describe(f)).collect()
}

fn describe(folder: &Path) -> Option<Recent> {
    let meta: Meta =
        serde_json::from_str(&fs::read_to_string(folder.join("meta.json")).ok()?).ok()?;
    let name = folder.file_name()?.to_string_lossy();
    Some(Recent {
        folder: folder.into(),
        name: if name == "sample-recording" {
            "Sample to try out".into()
        } else {
            name.into()
        },
        detail: format!(
            "{}   {} x {}",
            theme::clock(meta.duration),
            meta.width,
            meta.height
        ),
    })
}
