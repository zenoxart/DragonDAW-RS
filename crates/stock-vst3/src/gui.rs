//! The editor: the effect's unit as in the DAW (faceplate, nameplate with lamp and meters, the designed
//! panel of knobs, faders and switches), drawn with egui into pixels by [`crate::raster`].

use crate::raster::Raster;
use crate::views::{analog, fx_panel};
use crate::Shared;
use dragon_engine::effects::ParamKind;
use egui::{Color32, Pos2, Rect, Sense, Vec2};
use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Editor width in points (the height follows the panel).
pub const WIDTH: f32 = 760.0;
const MIN_H: f32 = 220.0;
const MAX_H: f32 = 900.0;

pub struct Editor {
    shared: Arc<Shared>,
    ctx: egui::Context,
    raster: Raster,
    start: Instant,
    /// Parameters in a drag (begin/end edit sent to the host).
    dragging: HashSet<usize>,
    /// The values drawn last (a host change redraws).
    shown: Vec<f64>,
    /// Height the content asked for (points).
    pub want_h: f32,
    pub pixels: Vec<u8>,
    pub size: (usize, usize),
    pub ppp: f32,
    pub repaint_at: Option<Instant>,
    pub dirty: bool,
}

impl Editor {
    pub fn new(shared: Arc<Shared>, ppp: f32) -> Editor {
        let ctx = egui::Context::default();
        crate::theme::apply(&ctx);
        let want_h = initial_height(&shared);
        Editor { shared, ctx, raster: Raster::default(), start: Instant::now(), dragging: HashSet::new(), shown: Vec::new(), want_h, pixels: Vec::new(), size: (0, 0), ppp, repaint_at: None, dirty: true }
    }

    /// Pixel size the editor wants.
    pub fn want_pixels(&self) -> (i32, i32) {
        ((WIDTH * self.ppp).round() as i32, (self.want_h * self.ppp).round() as i32)
    }

    /// Whether something changed that needs a new frame (host automation, meters, animation).
    pub fn needs_frame(&mut self) -> bool {
        if self.dirty {
            return true;
        }
        let now: Vec<f64> = (0..self.shared.def.params.len()).map(|i| self.shared.values.get(i)).collect();
        if now != self.shown {
            return true;
        }
        self.repaint_at.is_some_and(|t| Instant::now() >= t)
    }

    /// Runs one frame with these input events at `w` × `h` pixels; leaves the picture in `pixels`.
    pub fn frame(&mut self, events: Vec<egui::Event>, modifiers: egui::Modifiers, w: usize, h: usize) {
        let ppp = self.ppp;
        let raw = egui::RawInput {
            screen_rect: Some(Rect::from_min_size(Pos2::ZERO, Vec2::new(w as f32 / ppp, h as f32 / ppp))),
            time: Some(self.start.elapsed().as_secs_f64()),
            modifiers,
            events,
            focused: true,
            ..Default::default()
        };
        self.ctx.set_pixels_per_point(ppp);
        let shared = self.shared.clone();
        let dragging = &mut self.dragging;
        let mut want_h = self.want_h;
        let t = self.start.elapsed().as_secs_f32();
        let out = self.ctx.run(raw, |ctx| {
            want_h = ui(ctx, &shared, dragging, t);
        });
        self.want_h = want_h;
        self.raster.update(&out.textures_delta);
        let prims = self.ctx.tessellate(out.shapes, out.pixels_per_point);
        if self.pixels.len() != w * h * 4 {
            self.pixels = vec![0; w * h * 4];
        }
        self.size = (w, h);
        self.raster.paint(&prims, out.pixels_per_point, &mut self.pixels, w, h, crate::theme::BG);
        self.raster.free(&out.textures_delta);
        self.shown = (0..self.shared.def.params.len()).map(|i| self.shared.values.get(i)).collect();
        self.dirty = false;
        let delay = out.viewport_output.get(&egui::ViewportId::ROOT).map(|v| v.repaint_delay).unwrap_or(Duration::MAX);
        self.repaint_at = (delay < Duration::from_secs(3600)).then(|| Instant::now() + delay.max(Duration::from_millis(15)));
    }
}

/// A first guess of the height (corrected after the first frame).
fn initial_height(shared: &Shared) -> f32 {
    let n = shared.def.params.len() as f32;
    (150.0 + (n / 7.0).ceil() * 110.0).clamp(MIN_H, MAX_H)
}

/// Draws the unit; returns the height the content needs (points).
fn ui(ctx: &egui::Context, shared: &Arc<Shared>, dragging: &mut HashSet<usize>, t: f32) -> f32 {
    let def = shared.def;
    let finish = analog::finish_of(def.id);
    let mut need = MIN_H;
    egui::CentralPanel::default().frame(egui::Frame::NONE).show(ctx, |ui| {
        let full = ui.max_rect();
        let plate_painter = ui.painter().clone();
        let plate_at = plate_painter.add(egui::Shape::Noop);
        let inner = Rect::from_min_max(Pos2::new(full.left() + analog::EAR + 14.0, full.top() + 10.0), Pos2::new(full.right() - analog::EAR - 14.0, full.bottom() - 10.0));
        let mut content = ui.new_child(egui::UiBuilder::new().max_rect(inner).layout(egui::Layout::top_down(egui::Align::Min)));
        let ui = &mut content;
        let gr = shared.gr();
        let level = shared.level();
        analog::nameplate(ui, &analog::Plate { id: def.id, name: def.name, category: def.category, enabled: true, gr, level, time: Some(t), key: egui::Id::new("plate") });
        ui.add_space(8.0);
        let params: BTreeMap<String, f32> = def.params.iter().enumerate().map(|(i, p)| (p.id.to_string(), shared.plain(i, shared.values.get(i)))).collect();
        let band_key = egui::Id::new("band");
        let mut band: usize = ui.data(|d| d.get_temp(band_key)).unwrap_or(1);
        let mut edits: Vec<(usize, f32, bool, bool, bool)> = Vec::new();
        let mut touch = |_ui: &mut egui::Ui, tc: fx_panel::Touch| {
            if let Some(i) = def.params.iter().position(|p| p.id == tc.prm.id) {
                edits.push((i, tc.value, tc.resp.drag_started(), tc.resp.changed(), tc.resp.drag_stopped()));
            }
        };
        let shown = fx_panel::show(ui, fx_panel::View { def, params: &params, accent: crate::theme::ACCENT, salt: egui::Id::new("panel") }, &mut band, &mut touch, &mut |_, _| {});
        if !shown {
            generic(ui, shared, &params, &mut edits);
        }
        ui.data_mut(|d| d.insert_temp(band_key, band));
        for (i, value, started, changed, stopped) in edits {
            let p = &def.params[i];
            let n = p.normalize(value) as f64;
            if started && dragging.insert(i) {
                shared.begin(i);
            }
            if changed {
                if dragging.contains(&i) {
                    shared.perform(i, n);
                } else {
                    shared.begin(i);
                    shared.perform(i, n);
                    shared.end(i);
                }
            }
            if stopped && dragging.remove(&i) {
                shared.end(i);
            }
        }
        need = (ui.min_rect().bottom() - full.top() + 14.0).clamp(MIN_H, MAX_H);
        // The plate behind everything.
        plate_painter.set(plate_at, egui::Shape::Vec(analog::faceplate(ctx, full, finish)));
    });
    need
}

/// A plain grid of knobs (effects whose DAW face is drawn by their own editor).
fn generic(ui: &mut egui::Ui, shared: &Shared, params: &BTreeMap<String, f32>, edits: &mut Vec<(usize, f32, bool, bool, bool)>) {
    let def = shared.def;
    let accent = crate::theme::ACCENT;
    let skin = analog::skin(analog::finish_of(def.id));
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing = Vec2::new(10.0, 10.0);
        for (i, p) in def.params.iter().enumerate() {
            let v = params.get(p.id).copied().unwrap_or(p.default);
            let (rect, mut r) = ui.allocate_exact_size(Vec2::new(78.0, 84.0), Sense::click_and_drag());
            let mut n = p.normalize(v);
            match p.kind {
                ParamKind::Toggle | ParamKind::Choice(_) => {
                    if r.clicked() {
                        let steps = match p.kind {
                            ParamKind::Choice(o) => o.len().max(1) as f32,
                            _ => 2.0,
                        };
                        let k = (p.denormalize(n).round() + 1.0) % steps;
                        n = p.normalize(k);
                        r.mark_changed();
                    }
                }
                _ => n = fx_panel::knob_input(ui, &mut r, n, p.normalize(p.default), 180.0, p),
            }
            let value = p.denormalize(n);
            let painter = ui.painter_at(rect.expand(4.0));
            let active = r.hovered() || r.dragged();
            painter.text(Pos2::new(rect.center().x, rect.top()), egui::Align2::CENTER_TOP, p.name.to_uppercase(), egui::FontId::proportional(9.5), skin.ink);
            fx_panel::draw_knob(&painter, Pos2::new(rect.center().x, rect.top() + 40.0), 19.0, n, skin.knob, accent, active);
            painter.text(Pos2::new(rect.center().x, rect.bottom()), egui::Align2::CENTER_BOTTOM, p.format(value), egui::FontId::proportional(10.0), if active { accent } else { skin.ink_dim });
            edits.push((i, value, r.drag_started(), r.changed(), r.drag_stopped()));
        }
    });
}

/// Mouse button of egui for a platform button index (0 left, 1 right, 2 middle).
pub fn button(i: u8) -> egui::PointerButton {
    match i {
        1 => egui::PointerButton::Secondary,
        2 => egui::PointerButton::Middle,
        _ => egui::PointerButton::Primary,
    }
}

pub fn clear() -> Color32 {
    crate::theme::BG
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Renders an editor offscreen at its own height.
    fn render(id: &str) -> Editor {
        let def = crate::effects().into_iter().find(|d| d.id == id).unwrap();
        let mut e = Editor::new(crate::Shared::new_for_test(def), 1.0);
        for _ in 0..3 {
            let (w, h) = e.want_pixels();
            e.frame(Vec::new(), egui::Modifiers::NONE, w as usize, h as usize);
        }
        e
    }

    #[test]
    fn every_editor_draws() {
        for def in crate::effects() {
            let e = render(def.id);
            let (w, h) = e.size;
            assert!(w > 300 && h >= MIN_H as usize, "{}: {w}×{h}", def.id);
            // Not just the background: the faceplate and controls are there.
            let bg = clear().to_array();
            let differ = e.pixels.chunks_exact(4).filter(|p| p[..3] != bg[..3]).count();
            assert!(differ > w * h / 2, "{}: mostly empty", def.id);
        }
    }

    #[test]
    #[ignore]
    fn write_pngs() {
        for id in ["limiter", "eq", "compressor", "reverb", "jadefang", "utility"] {
            let e = render(id);
            let (w, h) = e.size;
            image::save_buffer(format!("/tmp/stock_{id}.png"), &e.pixels, w as u32, h as u32, image::ColorType::Rgba8).unwrap();
        }
    }
}
