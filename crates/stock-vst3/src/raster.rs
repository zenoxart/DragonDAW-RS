//! A software renderer for egui: tessellated meshes are drawn into an RGBA pixel buffer (premultiplied,
//! sRGB, like egui's own painters), which the editor window then shows. A plugin editor can't count on
//! an OpenGL context inside every host's window; pixels always work.

use egui::epaint::{ClippedPrimitive, Primitive};
use egui::{Color32, ImageData, TextureId, TexturesDelta};
use std::collections::HashMap;

struct Tex {
    w: usize,
    h: usize,
    px: Vec<Color32>,
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Tex>,
}

fn image_pixels(img: &ImageData) -> ([usize; 2], Vec<Color32>) {
    match img {
        ImageData::Color(c) => (c.size, c.pixels.clone()),
        ImageData::Font(f) => (f.size, f.srgba_pixels(None).collect()),
    }
}

impl Raster {
    pub fn update(&mut self, delta: &TexturesDelta) {
        for (id, d) in &delta.set {
            let ([w, h], px) = image_pixels(&d.image);
            match d.pos {
                None => {
                    self.textures.insert(*id, Tex { w, h, px });
                }
                Some([x0, y0]) => {
                    if let Some(t) = self.textures.get_mut(id) {
                        for y in 0..h {
                            for x in 0..w {
                                if x0 + x < t.w && y0 + y < t.h {
                                    t.px[(y0 + y) * t.w + x0 + x] = px[y * w + x];
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    pub fn free(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Draws the primitives into `buf` (w × h pixels, RGBA bytes, opaque afterwards when `clear` is opaque).
    pub fn paint(&self, prims: &[ClippedPrimitive], ppp: f32, buf: &mut [u8], w: usize, h: usize, clear: Color32) {
        for px in buf.chunks_exact_mut(4) {
            px.copy_from_slice(&clear.to_array());
        }
        for cp in prims {
            let Primitive::Mesh(mesh) = &cp.primitive else { continue };
            let tex = self.textures.get(&mesh.texture_id);
            let clip = cp.clip_rect;
            let cx0 = ((clip.min.x * ppp).floor().max(0.0)) as i32;
            let cy0 = ((clip.min.y * ppp).floor().max(0.0)) as i32;
            let cx1 = ((clip.max.x * ppp).ceil().min(w as f32)) as i32;
            let cy1 = ((clip.max.y * ppp).ceil().min(h as f32)) as i32;
            if cx0 >= cx1 || cy0 >= cy1 {
                continue;
            }
            for tri in mesh.indices.chunks_exact(3) {
                let v = [&mesh.vertices[tri[0] as usize], &mesh.vertices[tri[1] as usize], &mesh.vertices[tri[2] as usize]];
                let p: [(f32, f32); 3] = [(v[0].pos.x * ppp, v[0].pos.y * ppp), (v[1].pos.x * ppp, v[1].pos.y * ppp), (v[2].pos.x * ppp, v[2].pos.y * ppp)];
                let area = (p[1].0 - p[0].0) * (p[2].1 - p[0].1) - (p[2].0 - p[0].0) * (p[1].1 - p[0].1);
                if area.abs() < 1e-8 {
                    continue;
                }
                let x0 = (p.iter().map(|q| q.0).fold(f32::MAX, f32::min).floor() as i32).max(cx0);
                let x1 = (p.iter().map(|q| q.0).fold(f32::MIN, f32::max).ceil() as i32).min(cx1);
                let y0 = (p.iter().map(|q| q.1).fold(f32::MAX, f32::min).floor() as i32).max(cy0);
                let y1 = (p.iter().map(|q| q.1).fold(f32::MIN, f32::max).ceil() as i32).min(cy1);
                if x0 >= x1 || y0 >= y1 {
                    continue;
                }
                let col = |c: Color32| [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32];
                let c = [col(v[0].color), col(v[1].color), col(v[2].color)];
                let uv = [(v[0].uv.x, v[0].uv.y), (v[1].uv.x, v[1].uv.y), (v[2].uv.x, v[2].uv.y)];
                let inv = 1.0 / area;
                // Solid triangles (all corners the same colour, the white texel) skip the sampling.
                let flat = c[0] == c[1] && c[1] == c[2] && uv[0] == uv[1] && uv[1] == uv[2];
                let flat_t = tex.map(|t| sample(t, uv[0].0, uv[0].1)).unwrap_or([255.0; 4]);
                for y in y0..y1 {
                    let py = y as f32 + 0.5;
                    let row = y as usize * w;
                    for x in x0..x1 {
                        let px = x as f32 + 0.5;
                        let w0 = ((p[1].0 - px) * (p[2].1 - py) - (p[2].0 - px) * (p[1].1 - py)) * inv;
                        let w1 = ((p[2].0 - px) * (p[0].1 - py) - (p[0].0 - px) * (p[2].1 - py)) * inv;
                        let w2 = 1.0 - w0 - w1;
                        if w0 < -1e-5 || w1 < -1e-5 || w2 < -1e-5 {
                            continue;
                        }
                        let (s, t) = if flat {
                            (c[0], flat_t)
                        } else {
                            let s = [0, 1, 2, 3].map(|k| c[0][k] * w0 + c[1][k] * w1 + c[2][k] * w2);
                            let t = match tex {
                                Some(t) => sample(t, uv[0].0 * w0 + uv[1].0 * w1 + uv[2].0 * w2, uv[0].1 * w0 + uv[1].1 * w1 + uv[2].1 * w2),
                                None => [255.0; 4],
                            };
                            (s, t)
                        };
                        let src = [0, 1, 2, 3].map(|k| s[k] * t[k] / 255.0);
                        if src[3] <= 0.0 && src[0] + src[1] + src[2] <= 0.0 {
                            continue;
                        }
                        let i = (row + x as usize) * 4;
                        let k = 1.0 - src[3] / 255.0;
                        for ch in 0..3 {
                            buf[i + ch] = (src[ch] + buf[i + ch] as f32 * k).clamp(0.0, 255.0) as u8;
                        }
                        buf[i + 3] = (src[3] + buf[i + 3] as f32 * k).clamp(0.0, 255.0) as u8;
                    }
                }
            }
        }
    }
}

/// Bilinear sample (premultiplied), clamped to the edges.
fn sample(t: &Tex, u: f32, v: f32) -> [f32; 4] {
    if t.w == 0 || t.h == 0 {
        return [255.0; 4];
    }
    let x = (u * t.w as f32 - 0.5).clamp(0.0, (t.w - 1) as f32);
    let y = (v * t.h as f32 - 0.5).clamp(0.0, (t.h - 1) as f32);
    let (x0, y0) = (x.floor() as usize, y.floor() as usize);
    let (x1, y1) = ((x0 + 1).min(t.w - 1), (y0 + 1).min(t.h - 1));
    let (fx, fy) = (x - x0 as f32, y - y0 as f32);
    let g = |xx: usize, yy: usize| {
        let c = t.px[yy * t.w + xx];
        [c.r() as f32, c.g() as f32, c.b() as f32, c.a() as f32]
    };
    let (a, b, c, d) = (g(x0, y0), g(x1, y0), g(x0, y1), g(x1, y1));
    [0, 1, 2, 3].map(|k| (a[k] * (1.0 - fx) + b[k] * fx) * (1.0 - fy) + (c[k] * (1.0 - fx) + d[k] * fx) * fy)
}
