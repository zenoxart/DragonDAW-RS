//! The DAW's own effect panels (the same source files as the app), with the few app pieces they lean on
//! replaced by small stand-ins.

#[path = "../../../app/src/views/fx_panel.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
pub mod fx_panel;

#[path = "../../../app/src/views/analog.rs"]
#[allow(dead_code, unused_imports, clippy::all)]
pub mod analog;

pub mod widgets {
    use egui::{Response, Ui};

    /// Double-click resets; the value shows on hover.
    pub fn value_hook(_ui: &Ui, r: &mut Response, value: &mut f32, _min: f32, _max: f32, default: f32, show: &dyn Fn(f32) -> String) {
        if r.double_clicked() {
            *value = default;
            r.mark_changed();
        }
        *r = r.clone().on_hover_text(show(*value));
    }

    pub fn live(_ctx: &egui::Context) -> bool {
        true
    }
}

pub mod guitar_ui {
    use egui::TextureHandle;

    pub fn texture(ctx: &egui::Context, name: &'static str, bytes: &[u8]) -> Option<TextureHandle> {
        let id = egui::Id::new(("plugin-art", name));
        if let Some(t) = ctx.data(|d| d.get_temp::<TextureHandle>(id)) {
            return Some(t);
        }
        let img = image::load_from_memory(bytes).ok()?.to_rgba8();
        let size = [img.width() as usize, img.height() as usize];
        let tex = ctx.load_texture(name, egui::ColorImage::from_rgba_unmultiplied(size, img.as_raw()), egui::TextureOptions::LINEAR);
        ctx.data_mut(|d| d.insert_temp(id, tex.clone()));
        Some(tex)
    }
}

pub mod fx_mod {
    use egui::{Color32, Painter, Pos2, Rect};

    pub fn has_emblem(_id: &str) -> bool {
        false
    }
    pub fn emblem_follows_reduction(_id: &str) -> bool {
        false
    }
    pub fn emblem(_p: &Painter, _r: Rect, _id: &str, _s: f32, _t: f32) {}
    pub fn halo(p: &Painter, c: Pos2, r: f32, col: Color32, a: f32) {
        p.circle_filled(c, r, col.gamma_multiply(a.clamp(0.0, 1.0) * 0.5));
    }
}

#[cfg(test)]
pub mod fx_jade {
    pub fn own_face(id: &str) -> bool {
        id == "jadefang"
    }
}

#[cfg(test)]
pub mod fx_ghost {
    pub fn is_ghost(id: &str) -> bool {
        id == "ghost"
    }
}
