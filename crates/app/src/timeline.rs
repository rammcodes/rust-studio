//! The strip at the bottom of the editor: ruler, clips and zooms.

use eframe::egui::{
    self, pos2, vec2, Align2, Color32, CornerRadius, CursorIcon, FontId, Rect, Sense, Stroke,
    StrokeKind, Ui,
};
use studio_core::{
    edit::{length, Edit, MIN_CLIP},
    project::{Clip, ZoomSegment},
};

use crate::theme;

const RULER: f32 = 24.0;
const CLIPS: f32 = 44.0;
const ZOOMS: f32 = 38.0;
const GAP: f32 = 8.0;
const SIDE: f32 = 18.0;
const HANDLE: f32 = 8.0;
const MIN_ZOOM_LEN: f64 = 0.4;
const NEW_ZOOM_LEN: f64 = 2.5;

pub const HEIGHT: f32 = RULER + CLIPS + ZOOMS + 2.0 * GAP + 14.0;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Selection {
    #[default]
    None,
    Clip(usize),
    Zoom(usize),
}

pub struct Timeline<'a> {
    /// Playhead, in finished-video seconds.
    pub time: f64,
    pub edit: &'a Edit,
    /// Set to a changed copy of the clips when the user trims one.
    pub clips: &'a mut Vec<Clip>,
    pub zooms: &'a mut Vec<ZoomSegment>,
    pub clicks: &'a [f64],
    pub selection: &'a mut Selection,
    pub duration: f64,
    pub magnify: f32,
}

impl Timeline<'_> {
    /// Returns a time to jump to, if the user scrubbed.
    pub fn show(mut self, ui: &mut Ui) -> Option<f64> {
        let view = ui.available_width();
        let mut seek = None;
        egui::ScrollArea::horizontal()
            .auto_shrink([false, true])
            .show(ui, |ui| {
                let width = view * self.magnify;
                let (area, _) = ui.allocate_exact_size(vec2(width, HEIGHT), Sense::hover());
                let total = self.edit.duration().max(0.01);
                let scale = (width - 2.0 * SIDE) as f64 / total;
                let x = |t: f64| area.left() + SIDE + (t * scale) as f32;

                let ruler = Rect::from_min_size(area.min, vec2(width, RULER));
                let clips = Rect::from_min_size(area.min + vec2(0.0, RULER), vec2(width, CLIPS));
                let zooms =
                    Rect::from_min_size(clips.left_bottom() + vec2(0.0, GAP), vec2(width, ZOOMS));

                draw_ruler(ui, ruler, total, scale, &x);
                let r = ui.interact(ruler, ui.scope_id().with("ruler"), Sense::click_and_drag());
                if let Some(p) = r
                    .interact_pointer_pos()
                    .filter(|_| r.dragged() || r.clicked())
                {
                    seek = Some(((p.x - area.left() - SIDE) as f64 / scale).clamp(0.0, total));
                }

                self.zoom_track(ui, zooms, scale, &x);
                if let Some(t) = self.clip_track(ui, clips, scale, &x) {
                    seek = Some(t);
                }

                let px = x(self.time);
                let p = ui.painter();
                p.line_segment(
                    [pos2(px, ruler.top() + 8.0), pos2(px, zooms.bottom() + 4.0)],
                    Stroke::new(2.0, Color32::WHITE),
                );
                p.circle_filled(pos2(px, ruler.top() + 8.0), 5.5, Color32::WHITE);
            });
        seek
    }

    fn clip_track(
        &mut self,
        ui: &mut Ui,
        track: Rect,
        scale: f64,
        x: &impl Fn(f64) -> f32,
    ) -> Option<f64> {
        let mut seek = None;
        let all = &self.edit.clips;
        for (i, clip) in all.iter().enumerate() {
            let start = self.edit.clip_start(i);
            let rect = Rect::from_x_y_ranges(
                x(start) + 1.0..=x(start + length(clip)) - 1.0,
                track.y_range(),
            );
            let selected = *self.selection == Selection::Clip(i);
            let (body, moved) = block(ui, rect, ("clip", i), theme::CLIP, selected);
            if body.clicked() {
                *self.selection = Selection::Clip(i);
                if let Some(p) = body.interact_pointer_pos() {
                    seek = Some(start + (p.x - x(start)) as f64 / scale);
                }
            }
            // Small ticks show where the clicks are, to help find moments.
            for &c in self
                .clicks
                .iter()
                .filter(|c| clip.start <= **c && **c <= clip.end)
            {
                let at = pos2(
                    x(start + (c - clip.start) / clip.speed),
                    rect.bottom() - 7.0,
                );
                ui.painter()
                    .circle_filled(at, 2.5, Color32::from_white_alpha(190));
            }
            let mut text = format!("{:.1}s", length(clip));
            if clip.speed != 1.0 {
                text += &format!("   {}x", clip.speed);
            }
            label(ui, rect, &text);

            if let Some((left, dx)) = moved {
                let d = dx as f64 / scale * clip.speed;
                let mut changed = all.clone();
                if left {
                    let min = if i > 0 { all[i - 1].end } else { 0.0 };
                    changed[i].start = (clip.start + d).clamp(min, clip.end - MIN_CLIP);
                } else {
                    let max = all.get(i + 1).map_or(self.duration, |n| n.start);
                    changed[i].end = (clip.end + d).clamp(clip.start + MIN_CLIP, max);
                }
                *self.clips = changed;
            }
        }
        seek
    }

    fn zoom_track(&mut self, ui: &mut Ui, track: Rect, scale: f64, x: &impl Fn(f64) -> f32) {
        ui.painter().rect_filled(
            track.shrink2(vec2(SIDE, 0.0)),
            CornerRadius::same(8),
            theme::PANEL,
        );
        let empty = ui.interact(track, ui.scope_id().with("zoom-track"), Sense::click());
        if self.zooms.is_empty() {
            label(
                ui,
                track.shrink2(vec2(SIDE, 0.0)),
                "Click here to add a zoom",
            );
        }
        let speed_at = |t: f64| {
            let clip = self.edit.clips.iter().find(|c| c.start <= t && t <= c.end);
            clip.map_or(1.0, |c| c.speed)
        };

        for i in 0..self.zooms.len() {
            let z = self.zooms[i].clone();
            let (a, b) = (
                self.edit.to_output_near(z.start),
                self.edit.to_output_near(z.end),
            );
            if b - a < 0.02 {
                continue; // Entirely inside a part that was cut out.
            }
            let rect = Rect::from_x_y_ranges(x(a) + 1.0..=x(b) - 1.0, track.y_range());
            let selected = *self.selection == Selection::Zoom(i);
            let (body, moved) = block(ui, rect, ("zoom", i), theme::ZOOM, selected);
            label(ui, rect, &format!("{:.1}x", z.zoom));
            if body.clicked() || body.drag_started() {
                *self.selection = Selection::Zoom(i);
            }
            let min = if i > 0 { self.zooms[i - 1].end } else { 0.0 };
            let max = self.zooms.get(i + 1).map_or(self.duration, |n| n.start);
            let z = &mut self.zooms[i];
            if let Some((left, dx)) = moved {
                let d = dx as f64 / scale * speed_at(if left { z.start } else { z.end });
                if left {
                    z.start = (z.start + d).clamp(min, (z.end - MIN_ZOOM_LEN).max(min));
                } else {
                    z.end = (z.end + d).clamp((z.start + MIN_ZOOM_LEN).min(max), max);
                }
            } else if body.dragged() {
                let d = body.drag_delta().x as f64 / scale * speed_at(z.start);
                let len = z.end - z.start;
                z.start = (z.start + d).clamp(min, (max - len).max(min));
                z.end = z.start + len;
            }
        }

        if let Some(p) = empty.interact_pointer_pos().filter(|_| empty.clicked()) {
            let out = ((p.x - x(0.0)) as f64 / scale).max(0.0);
            let t = self.edit.to_source(out).1;
            match self.add_zoom(t) {
                Some(i) => *self.selection = Selection::Zoom(i),
                None => *self.selection = Selection::None,
            }
        }
        empty.on_hover_cursor(CursorIcon::Copy);
    }

    fn add_zoom(&mut self, t: f64) -> Option<usize> {
        let i = self.zooms.partition_point(|z| z.start <= t);
        let min = if i > 0 { self.zooms[i - 1].end } else { 0.0 };
        let max = self.zooms.get(i).map_or(self.duration, |z| z.start);
        let start = t.max(min);
        let end = (start + NEW_ZOOM_LEN).min(max);
        if end - start < MIN_ZOOM_LEN {
            return None;
        }
        self.zooms.insert(
            i,
            ZoomSegment {
                start,
                end,
                zoom: 2.0,
                focus: None,
            },
        );
        Some(i)
    }
}

/// A bar with draggable ends. Returns the body, and which end moved how far.
fn block(
    ui: &mut Ui,
    rect: Rect,
    id: (&str, usize),
    colour: Color32,
    selected: bool,
) -> (egui::Response, Option<(bool, f32)>) {
    let id = ui.scope_id().with(id);
    let body = ui.interact(rect, id, Sense::click_and_drag());
    let handle = HANDLE.min(rect.width() / 3.0);
    let ends = [
        rect.with_max_x(rect.left() + handle),
        rect.with_min_x(rect.right() - handle),
    ];
    let ends = ends.map(|r| ui.interact(r, id.with(r.left() < rect.center().x), Sense::drag()));
    let hot = body.hovered() || ends.iter().any(|e| e.hovered() || e.dragged());
    let fill = if hot || selected {
        colour
    } else {
        colour.gamma_multiply(0.82)
    };
    let edge = if selected {
        Stroke::new(2.0, Color32::WHITE)
    } else {
        Stroke::NONE
    };
    let p = ui.painter();
    p.rect(rect, CornerRadius::same(8), fill, edge, StrokeKind::Inside);
    if hot && rect.width() > 30.0 {
        for at in [rect.left() + 5.0, rect.right() - 5.0] {
            let grip = Rect::from_center_size(pos2(at, rect.center().y), vec2(2.5, 16.0));
            p.rect_filled(grip, CornerRadius::same(1), Color32::from_white_alpha(210));
        }
    }
    let mut moved = None;
    for (left, e) in [true, false].into_iter().zip(ends) {
        if e.dragged() {
            moved = Some((left, e.drag_delta().x));
        }
        e.on_hover_cursor(CursorIcon::ResizeHorizontal);
    }
    (body, moved)
}

fn label(ui: &Ui, rect: Rect, text: &str) {
    let painter = ui
        .painter()
        .with_clip_rect(rect.shrink(4.0).intersect(ui.clip_rect()));
    let font = FontId::new(12.5, theme::semibold());
    painter.text(
        rect.center(),
        Align2::CENTER_CENTER,
        text,
        font,
        Color32::from_white_alpha(235),
    );
}

fn draw_ruler(ui: &Ui, rect: Rect, total: f64, scale: f64, x: &impl Fn(f64) -> f32) {
    // The smallest step whose labels do not collide.
    let steps = [
        0.5, 1.0, 2.0, 5.0, 10.0, 15.0, 30.0, 60.0, 120.0, 300.0, 600.0,
    ];
    let step = steps
        .into_iter()
        .find(|s| s * scale > 64.0)
        .unwrap_or(1200.0);
    for i in 0..=(total / step) as u32 {
        let t = i as f64 * step;
        let text = if step < 1.0 {
            theme::clock(t)
        } else {
            format!("{}:{:02}", t as u32 / 60, t as u32 % 60)
        };
        let at = pos2(x(t), rect.top() + 9.0);
        ui.painter().text(
            at,
            Align2::CENTER_CENTER,
            text,
            FontId::proportional(11.0),
            theme::DIM,
        );
    }
}
