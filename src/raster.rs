//! Rasterizador por software para las mallas de egui.
//!
//! egui produce triángulos con color por vértice (alfa premultiplicada) y coordenadas de
//! textura. Aquí se dibujan directamente sobre un búfer `0RGB` de 32 bits, sin GPU ni
//! driver gráfico. Las esquinas suavizadas ya vienen "emplumadas" del teselador de egui,
//! así que no hace falta antialiasing adicional.

use std::collections::HashMap;

use egui::epaint::textures::TexturesDelta;
use egui::epaint::{ClippedPrimitive, ImageData, Primitive, TextureId, Vertex};
use egui::Color32;

enum Pixels {
    /// RGBA premultiplicada, fila a fila.
    Rgba(Vec<[u8; 4]>),
    /// Solo cobertura (atlas de fuentes: blanco premultiplicado, así que r=g=b=a).
    Alpha(Vec<u8>),
}

struct Texture {
    w: usize,
    h: usize,
    px: Pixels,
    /// Todos los texels con alfa 255 (portadas): se copian sin mezclar.
    opaque: bool,
}

impl Texture {
    #[inline]
    fn texel(&self, x: usize, y: usize) -> [u8; 4] {
        match &self.px {
            Pixels::Rgba(p) => p[y * self.w + x],
            Pixels::Alpha(p) => {
                let a = p[y * self.w + x];
                [a, a, a, a]
            }
        }
    }

    #[inline]
    fn set(&mut self, x: usize, y: usize, c: [u8; 4]) {
        match &mut self.px {
            Pixels::Rgba(p) => p[y * self.w + x] = c,
            Pixels::Alpha(p) => p[y * self.w + x] = c[3],
        }
    }

    /// Muestreo con el vecino más cercano (para el atlas de fuentes, alineado a píxel).
    #[inline]
    fn nearest(&self, u: f32, v: f32) -> [u8; 4] {
        let x = ((u * self.w as f32) as isize).clamp(0, self.w as isize - 1) as usize;
        let y = ((v * self.h as f32) as isize).clamp(0, self.h as isize - 1) as usize;
        self.texel(x, y)
    }

    /// Muestreo bilineal (para portadas escaladas).
    #[inline]
    fn bilinear(&self, u: f32, v: f32) -> [u8; 4] {
        let fx = (u * self.w as f32 - 0.5).clamp(0.0, (self.w - 1) as f32);
        let fy = (v * self.h as f32 - 0.5).clamp(0.0, (self.h - 1) as f32);
        let x0 = fx as usize;
        let y0 = fy as usize;
        let x1 = (x0 + 1).min(self.w - 1);
        let y1 = (y0 + 1).min(self.h - 1);
        // Pesos en punto fijo 8 bits: sin flotantes por canal.
        let tx = ((fx - x0 as f32) * 256.0) as u32;
        let ty = ((fy - y0 as f32) * 256.0) as u32;
        let (itx, ity) = (256 - tx, 256 - ty);
        let p00 = self.texel(x0, y0);
        let p10 = self.texel(x1, y0);
        let p01 = self.texel(x0, y1);
        let p11 = self.texel(x1, y1);
        let mut out = [0u8; 4];
        for c in 0..4 {
            let top = p00[c] as u32 * itx + p10[c] as u32 * tx;
            let bottom = p01[c] as u32 * itx + p11[c] as u32 * tx;
            out[c] = ((top * ity + bottom * ty + 32768) >> 16) as u8;
        }
        out
    }
}

#[derive(Default)]
pub struct Raster {
    textures: HashMap<TextureId, Texture>,
    /// Últimos cristales desenfocados (`BackdropBlur`), para no repetir el cálculo si lo de debajo
    /// no cambió: el panel de la cola se queda abierto y sus barras repintan a menudo.
    blur_memo: std::sync::Mutex<Vec<BlurMemo>>,
}

/// Resultado de un desenfoque: la zona (en píxeles) y sus parámetros, el resumen de los píxeles
/// de los que sale y lo que quedó dentro del rectángulo.
struct BlurMemo {
    key: [usize; 6],
    digest: u64,
    out: Vec<u32>,
}

/// Cristales recordados a la vez (uno por panel o menú abierto).
const BLUR_MEMOS: usize = 4;

/// Efecto «cristal» de un panel: en un `egui::epaint::PaintCallback` con esto dentro,
/// `Raster::paint` desenfoca lo ya pintado bajo el rectángulo del callback (en puntos), con las
/// esquinas redondeadas de `corner` puntos, antes de seguir con lo que va encima. El desenfoque
/// es casi gaussiano, de desviación `sigma` puntos.
pub struct BackdropBlur {
    pub sigma: f32,
    pub corner: f32,
}

impl Raster {
    /// Aplica las texturas nuevas o modificadas. Llamar antes de pintar.
    pub fn update_textures(&mut self, delta: &TexturesDelta) {
        for (id, deltas) in &delta.set {
            for d in deltas.iter() {
                let ImageData::Color(img) = &d.image;
                let [iw, ih] = img.size;
                match d.pos {
                    None => {
                        let px = if *id == TextureId::Managed(0) {
                            Pixels::Alpha(img.pixels.iter().map(|c| c.a()).collect())
                        } else {
                            Pixels::Rgba(img.pixels.iter().map(|c| c.to_array()).collect())
                        };
                        let opaque = matches!(&px, Pixels::Rgba(p) if p.iter().all(|c| c[3] == 255));
                        self.textures.insert(
                            *id,
                            Texture {
                                w: iw,
                                h: ih,
                                px,
                                opaque,
                            },
                        );
                    }
                    Some([x, y]) => {
                        if let Some(t) = self.textures.get_mut(id) {
                            t.opaque = false;
                            for row in 0..ih {
                                let ty = y + row;
                                if ty >= t.h {
                                    break;
                                }
                                for col in 0..iw {
                                    let tx = x + col;
                                    if tx >= t.w {
                                        break;
                                    }
                                    t.set(tx, ty, img.pixels[row * iw + col].to_array());
                                }
                            }
                        }
                    }
                }
            }
        }
    }

    /// Libera texturas. Llamar después de pintar.
    pub fn free_textures(&mut self, delta: &TexturesDelta) {
        for id in &delta.free {
            self.textures.remove(id);
        }
    }

    /// Pinta todas las primitivas en `buf` (ancho `w`, alto `h`, formato 0RGB).
    ///
    /// Con ventanas grandes el trabajo se reparte en bandas horizontales entre varios hilos:
    /// cada banda recibe todas las primitivas recortadas a sus filas, así ningún hilo escribe
    /// fuera de su trozo del búfer y no hace falta sincronización.
    pub fn paint(
        &self,
        buf: &mut [u32],
        w: usize,
        h: usize,
        ppp: f32,
        primitives: &[ClippedPrimitive],
        clear: Color32,
    ) {
        // Por tramos: cada `BackdropBlur` desenfoca lo pintado hasta él antes de seguir.
        let clear_px = pack(clear.to_array());
        let mut start = 0;
        let mut cleared = false;
        for (i, p) in primitives.iter().enumerate() {
            let Primitive::Callback(cb) = &p.primitive else { continue };
            let Some(blur) = cb.callback.downcast_ref::<BackdropBlur>() else { continue };
            self.paint_pass(buf, w, h, ppp, &primitives[start..i], (!cleared).then_some(clear_px));
            cleared = true;
            backdrop_blur(buf, w, h, ppp, cb.rect.intersect(p.clip_rect), blur, &self.blur_memo);
            start = i + 1;
        }
        self.paint_pass(buf, w, h, ppp, &primitives[start..], (!cleared).then_some(clear_px));
    }

    /// Un tramo de primitivas; con `clear`, empieza borrando el búfer de ese color.
    fn paint_pass(&self, buf: &mut [u32], w: usize, h: usize, ppp: f32, primitives: &[ClippedPrimitive], clear: Option<u32>) {
        let threads = if w * h >= 400_000 {
            std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 8)
        } else {
            1
        };
        let prepared = self.prepare(w, h, ppp, primitives);
        if threads == 1 {
            if let Some(c) = clear {
                buf.fill(c);
            }
            self.paint_rows(buf, w, 0, h, ppp, &prepared, None);
            return;
        }
        let rows = h.div_ceil(threads * 3).max(8);
        // Cada triángulo se apunta una sola vez en las bandas que toca (en orden): antes cada
        // banda recorría y preparaba todos los triángulos de la ventana para descartar casi todos.
        let mut bins: Vec<Vec<(u32, u32)>> = vec![Vec::new(); h.div_ceil(rows)];
        for (pi, prep) in prepared.iter().enumerate() {
            let Some(prep) = prep else { continue };
            let m = prep.mesh;
            for (ti, tri) in m.indices.as_chunks::<3>().0.iter().enumerate() {
                let ys = [m.vertices[tri[0] as usize].pos.y, m.vertices[tri[1] as usize].pos.y, m.vertices[tri[2] as usize].pos.y];
                let ymin = ((ys[0].min(ys[1]).min(ys[2]) * ppp).floor() as i32).max(prep.clip.y0);
                let ymax = ((ys[0].max(ys[1]).max(ys[2]) * ppp).ceil() as i32).min(prep.clip.y1);
                if ymin >= ymax {
                    continue;
                }
                for bin in &mut bins[ymin as usize / rows..=(ymax as usize - 1) / rows] {
                    bin.push((pi as u32, ti as u32 * 3));
                }
            }
        }
        let bands: std::sync::Mutex<Vec<Band>> = std::sync::Mutex::new(
            buf.chunks_mut(rows * w).zip(&bins).enumerate().map(|(i, (b, bin))| (i * rows, b, bin.as_slice())).rev().collect(),
        );
        let prepared = &prepared;
        std::thread::scope(|s| {
            for _ in 0..threads {
                let bands = &bands;
                s.spawn(move || loop {
                    let Some((y0, band, bin)) = bands.lock().unwrap().pop() else { break };
                    let y1 = y0 + band.len() / w;
                    if let Some(c) = clear {
                        band.fill(c);
                    }
                    self.paint_rows(band, w, y0, y1, ppp, prepared, Some(bin));
                });
            }
        });
    }

    /// Lo que cada primitiva necesita para pintarse, calculado una vez por tramo y no por banda:
    /// su recorte en píxeles de la ventana, su textura y si se muestrea sin filtrar.
    fn prepare<'a>(&'a self, w: usize, h: usize, ppp: f32, primitives: &'a [ClippedPrimitive]) -> Vec<Option<Prepared<'a>>> {
        primitives
            .iter()
            .map(|p| {
                let Primitive::Mesh(mesh) = &p.primitive else { return None };
                let clip = Clip {
                    x0: ((p.clip_rect.min.x * ppp).floor().max(0.0)) as i32,
                    y0: ((p.clip_rect.min.y * ppp).floor().max(0.0)) as i32,
                    x1: ((p.clip_rect.max.x * ppp).ceil()).min(w as f32) as i32,
                    y1: ((p.clip_rect.max.y * ppp).ceil()).min(h as f32) as i32,
                };
                if clip.x0 >= clip.x1 || clip.y0 >= clip.y1 {
                    return None;
                }
                let tex = self.textures.get(&mesh.texture_id)?;
                // Vecino más cercano para el atlas de fuentes (alineado a píxel) y para imágenes
                // dibujadas a su tamaño natural; bilineal solo cuando hay escalado real.
                let is_font = mesh.texture_id == TextureId::Managed(0) || is_one_to_one(mesh, tex, ppp);
                Some(Prepared { mesh, tex, is_font, clip })
            })
            .collect()
    }

    /// Pinta las primitivas en las filas [y0, y1) de la ventana; `band` empieza en la fila y0.
    /// Con `bin`, solo esos triángulos (primitiva, primer índice), que son los que tocan la banda.
    #[allow(clippy::too_many_arguments)]
    fn paint_rows(&self, band: &mut [u32], w: usize, y0: usize, y1: usize, ppp: f32, prepared: &[Option<Prepared>], bin: Option<&[(u32, u32)]>) {
        let band_clip = |c: &Clip| Clip { x0: c.x0, y0: c.y0.max(y0 as i32), x1: c.x1, y1: c.y1.min(y1 as i32) };
        let draw = |band: &mut [u32], p: &Prepared, clip: &Clip, i: usize| {
            let m = p.mesh;
            let (v0, v1, v2) = (&m.vertices[m.indices[i] as usize], &m.vertices[m.indices[i + 1] as usize], &m.vertices[m.indices[i + 2] as usize]);
            triangle(band, w, y0 as i32, clip, p.tex, p.is_font, v0, v1, v2, ppp);
        };
        match bin {
            Some(bin) => {
                let mut last = (u32::MAX, None::<Clip>);
                for &(pi, i) in bin {
                    let Some(p) = &prepared[pi as usize] else { continue };
                    if last.0 != pi {
                        last = (pi, Some(band_clip(&p.clip)));
                    }
                    let clip = last.1.as_ref().unwrap();
                    draw(band, p, clip, i as usize);
                }
            }
            None => {
                for p in prepared.iter().flatten() {
                    let clip = band_clip(&p.clip);
                    if clip.y0 >= clip.y1 {
                        continue;
                    }
                    for i in (0..p.mesh.indices.len() / 3 * 3).step_by(3) {
                        draw(band, p, &clip, i);
                    }
                }
            }
        }
    }
}

/// Desenfoca `buf` dentro de `rect` (puntos): a un cuarto de resolución, tres pasadas de caja en
/// cada dirección (casi gaussiano) que leen también lo que hay alrededor del rectángulo, y de
/// vuelta con interpolación bilineal, solo dentro de las esquinas redondeadas. Los tres canales y
/// la vuelta se reparten entre hilos.
fn backdrop_blur(buf: &mut [u32], w: usize, h: usize, ppp: f32, rect: egui::Rect, b: &BackdropBlur, memo: &std::sync::Mutex<Vec<BlurMemo>>) {
    let x0 = (rect.min.x * ppp).floor().max(0.0) as usize;
    let y0 = (rect.min.y * ppp).floor().max(0.0) as usize;
    let x1 = ((rect.max.x * ppp).ceil().max(0.0) as usize).min(w);
    let y1 = ((rect.max.y * ppp).ceil().max(0.0) as usize).min(h);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let s = if b.sigma * ppp >= 12.0 { 4usize } else { 2 };
    let r = ((b.sigma * ppp) / s as f32).round().max(1.0) as usize;
    let m = 3 * r * s;
    let (sx0, sy0) = (x0.saturating_sub(m), y0.saturating_sub(m));
    let (sx1, sy1) = ((x1 + m).min(w), (y1 + m).min(h));
    // Lo de debajo igual que la vez anterior (mismo resumen de todo lo que entra en el
    // desenfoque): se copia el resultado de entonces.
    let key = [x0, y0, x1, y1, (b.sigma * ppp * 100.0) as usize, (b.corner * ppp * 100.0) as usize];
    let digest = region_digest(buf, w, sx0, sy0, sx1, sy1);
    let mut memos = memo.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(i) = memos.iter().position(|m| m.key == key) {
        if memos[i].digest == digest {
            let rw = x1 - x0;
            for (j, row) in memos[i].out.chunks(rw).enumerate() {
                buf[(y0 + j) * w + x0..(y0 + j) * w + x1].copy_from_slice(row);
            }
            // El más reciente, al final (se descarta el primero).
            let m = memos.remove(i);
            memos.push(m);
            return;
        }
        memos.remove(i);
    }
    drop(memos);
    blur_into(buf, w, x0, y0, x1, y1, sx0, sy0, sx1, sy1, s, r, ppp, rect, b);
    let mut out = Vec::with_capacity((x1 - x0) * (y1 - y0));
    for y in y0..y1 {
        out.extend_from_slice(&buf[y * w + x0..y * w + x1]);
    }
    let mut memos = memo.lock().unwrap_or_else(|e| e.into_inner());
    if memos.len() >= BLUR_MEMOS {
        memos.remove(0);
    }
    memos.push(BlurMemo { key, digest, out });
}

/// Resumen (FNV-1a de 64 bits por bandas, en paralelo) de los píxeles de una zona del búfer.
fn region_digest(buf: &[u32], w: usize, x0: usize, y0: usize, x1: usize, y1: usize) -> u64 {
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 8);
    let rows_per = (y1 - y0).div_ceil(threads).max(1);
    let bands: Vec<u64> = std::thread::scope(|sc| {
        let handles: Vec<_> = (y0..y1)
            .step_by(rows_per)
            .map(|ya| {
                let yb = (ya + rows_per).min(y1);
                sc.spawn(move || {
                    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
                    for y in ya..yb {
                        for &px in &buf[y * w + x0..y * w + x1] {
                            h = (h ^ px as u64).wrapping_mul(0x0100_0000_01b3);
                        }
                    }
                    h
                })
            })
            .collect();
        handles.into_iter().map(|t| t.join().unwrap_or(0)).collect()
    });
    bands.into_iter().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b).wrapping_mul(0x0100_0000_01b3))
}

/// El desenfoque en sí: reduce la zona `sx0..sx1 × sy0..sy1` a 1/`s`, la suaviza con tres pasadas
/// de media móvil de radio `r` y la devuelve dentro de `x0..x1 × y0..y1` con las esquinas
/// redondeadas.
#[allow(clippy::too_many_arguments)]
fn blur_into(
    buf: &mut [u32],
    w: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
    sx0: usize,
    sy0: usize,
    sx1: usize,
    sy1: usize,
    s: usize,
    r: usize,
    ppp: f32,
    rect: egui::Rect,
    b: &BackdropBlur,
) {
    let (dw, dh) = ((sx1 - sx0).div_ceil(s), (sy1 - sy0).div_ceil(s));
    // Planos R, G, B reducidos (×16 para no perder precisión entre pasadas).
    let src: &[u32] = buf;
    let mut planes: [Vec<u32>; 3] = std::array::from_fn(|_| vec![0u32; dw * dh]);
    std::thread::scope(|sc| {
        for (c, plane) in planes.iter_mut().enumerate() {
            sc.spawn(move || {
                let shift = 16 - 8 * c as u32;
                for dy in 0..dh {
                    for dx in 0..dw {
                        let (mut acc, mut n) = (0u32, 0u32);
                        for yy in (sy0 + dy * s)..(sy0 + dy * s + s).min(sy1) {
                            for xx in (sx0 + dx * s)..(sx0 + dx * s + s).min(sx1) {
                                acc += (src[yy * w + xx] >> shift) & 0xff;
                                n += 1;
                            }
                        }
                        plane[dy * dw + dx] = acc * 16 / n.max(1);
                    }
                }
                let mut tmp = vec![0u32; dw * dh];
                for _ in 0..3 {
                    box_pass(plane, &mut tmp, dw, dh, r, dw, 1);
                    box_pass(&tmp, plane, dh, dw, r, 1, dw);
                }
            });
        }
    });
    // De vuelta, dentro del rectángulo con esquinas redondeadas, por bandas de filas.
    let cr = b.corner * ppp;
    let (fx0, fy0, fx1, fy1) = (rect.min.x * ppp, rect.min.y * ppp, rect.max.x * ppp, rect.max.y * ppp);
    let planes = &planes;
    let sample = move |plane: &[u32], fx: f32, fy: f32| -> u32 {
        let fx = fx.clamp(0.0, (dw - 1) as f32);
        let fy = fy.clamp(0.0, (dh - 1) as f32);
        let (ix, iy) = (fx.floor() as usize, fy.floor() as usize);
        let (ix1, iy1) = ((ix + 1).min(dw - 1), (iy + 1).min(dh - 1));
        let (tx, ty) = (fx - ix as f32, fy - iy as f32);
        let a = plane[iy * dw + ix] as f32 * (1.0 - tx) + plane[iy * dw + ix1] as f32 * tx;
        let c = plane[iy1 * dw + ix] as f32 * (1.0 - tx) + plane[iy1 * dw + ix1] as f32 * tx;
        ((a * (1.0 - ty) + c * ty) / 16.0).round().clamp(0.0, 255.0) as u32
    };
    let threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(1).clamp(1, 8);
    let rows_per = (y1 - y0).div_ceil(threads).max(1);
    std::thread::scope(|sc| {
        for (k, chunk) in buf[y0 * w..y1 * w].chunks_mut(rows_per * w).enumerate() {
            sc.spawn(move || {
                let first = y0 + k * rows_per;
                for (j, row) in chunk.chunks_mut(w).enumerate() {
                    let py = (first + j) as f32 + 0.5;
                    let fy = (py - sy0 as f32) / s as f32 - 0.5;
                    for x in x0..x1 {
                        let px = x as f32 + 0.5;
                        // Fuera de una esquina redondeada: se deja como estaba.
                        let qx = if px < fx0 + cr { fx0 + cr - px } else if px > fx1 - cr { px - (fx1 - cr) } else { 0.0 };
                        let qy = if py < fy0 + cr { fy0 + cr - py } else if py > fy1 - cr { py - (fy1 - cr) } else { 0.0 };
                        if qx > 0.0 && qy > 0.0 && qx * qx + qy * qy > cr * cr {
                            continue;
                        }
                        let fx = (px - sx0 as f32) / s as f32 - 0.5;
                        let rr = sample(&planes[0], fx, fy);
                        let gg = sample(&planes[1], fx, fy);
                        let bb = sample(&planes[2], fx, fy);
                        row[x] = (rr << 16) | (gg << 8) | bb;
                    }
                }
            });
        }
    });
}

/// Una pasada de media móvil de radio `r` a lo largo de `n` elementos (paso `step`) en cada una
/// de `lines` líneas (separadas `stride`), con los bordes repetidos.
fn box_pass(src: &[u32], dst: &mut [u32], n: usize, lines: usize, r: usize, stride: usize, step: usize) {
    let div = (2 * r + 1) as u32;
    let at = |line: usize, i: isize| -> u32 {
        let i = i.clamp(0, n as isize - 1) as usize;
        src[line * stride + i * step]
    };
    for line in 0..lines {
        let mut acc: u32 = 0;
        for i in -(r as isize)..=(r as isize) {
            acc += at(line, i);
        }
        for i in 0..n {
            dst[line * stride + i * step] = (acc + div / 2) / div;
            acc += at(line, i as isize + r as isize + 1);
            acc -= at(line, i as isize - r as isize);
        }
    }
}

/// `true` si la malla dibuja la textura a escala 1:1 (± medio píxel).
fn is_one_to_one(mesh: &egui::epaint::Mesh, tex: &Texture, ppp: f32) -> bool {
    if mesh.vertices.len() > 512 {
        return false;
    }
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    let (mut u0, mut v0, mut u1, mut v1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for v in &mesh.vertices {
        x0 = x0.min(v.pos.x);
        y0 = y0.min(v.pos.y);
        x1 = x1.max(v.pos.x);
        y1 = y1.max(v.pos.y);
        u0 = u0.min(v.uv.x);
        v0 = v0.min(v.uv.y);
        u1 = u1.max(v.uv.x);
        v1 = v1.max(v.uv.y);
    }
    let px_w = (x1 - x0) * ppp;
    let px_h = (y1 - y0) * ppp;
    let tex_w = (u1 - u0) * tex.w as f32;
    let tex_h = (v1 - v0) * tex.h as f32;
    (px_w - tex_w).abs() <= 0.75 && (px_h - tex_h).abs() <= 0.75
}

/// Una banda horizontal del búfer por pintar: su primera fila, sus píxeles y sus triángulos.
type Band<'a> = (usize, &'a mut [u32], &'a [(u32, u32)]);

struct Prepared<'a> {
    mesh: &'a egui::epaint::Mesh,
    tex: &'a Texture,
    is_font: bool,
    /// Recorte en píxeles de toda la ventana (cada banda lo estrecha a sus filas).
    clip: Clip,
}

struct Clip {
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
}

#[inline]
fn pack(c: [u8; 4]) -> u32 {
    ((c[0] as u32) << 16) | ((c[1] as u32) << 8) | (c[2] as u32)
}

/// Mezcla `src` (RGBA premultiplicada) sobre un píxel 0RGB opaco.
#[inline]
fn blend(dst: &mut u32, src: [u8; 4]) {
    let a = src[3] as u32;
    if a == 0 {
        return;
    }
    if a == 255 {
        *dst = pack(src);
        return;
    }
    let inv = 255 - a;
    let d = *dst;
    let dr = (d >> 16) & 0xff;
    let dg = (d >> 8) & 0xff;
    let db = d & 0xff;
    let r = (src[0] as u32 + (dr * inv + 127) / 255).min(255);
    let g = (src[1] as u32 + (dg * inv + 127) / 255).min(255);
    let b = (src[2] as u32 + (db * inv + 127) / 255).min(255);
    *dst = (r << 16) | (g << 8) | b;
}

/// Producto por canal de dos colores premultiplicados (texel × color de vértice).
#[inline]
fn modulate(t: [u8; 4], c: [f32; 4]) -> [u8; 4] {
    [
        (t[0] as f32 * c[0] * (1.0 / 255.0) + 0.5) as u8,
        (t[1] as f32 * c[1] * (1.0 / 255.0) + 0.5) as u8,
        (t[2] as f32 * c[2] * (1.0 / 255.0) + 0.5) as u8,
        (t[3] as f32 * c[3] * (1.0 / 255.0) + 0.5) as u8,
    ]
}

#[inline]
fn color_f(c: Color32) -> [f32; 4] {
    let a = c.to_array();
    [a[0] as f32, a[1] as f32, a[2] as f32, a[3] as f32]
}

#[allow(clippy::too_many_arguments)]
#[allow(clippy::too_many_arguments)]
fn triangle(
    buf: &mut [u32],
    stride: usize,
    y_off: i32,
    clip: &Clip,
    tex: &Texture,
    is_font: bool,
    v0: &Vertex,
    v1: &Vertex,
    v2: &Vertex,
    ppp: f32,
) {
    let (x0, y0) = (v0.pos.x * ppp, v0.pos.y * ppp);
    let (x1, y1) = (v1.pos.x * ppp, v1.pos.y * ppp);
    let (x2, y2) = (v2.pos.x * ppp, v2.pos.y * ppp);

    let area = (x1 - x0) * (y2 - y0) - (x2 - x0) * (y1 - y0);
    if area.abs() < 1e-6 {
        return;
    }
    // Normalizamos la orientación: con `sign` las funciones de arista son >= 0 dentro.
    let sign = if area > 0.0 { 1.0 } else { -1.0 };
    let inv_area = 1.0 / area.abs();

    let min_x = (x0.min(x1).min(x2).floor() as i32).max(clip.x0);
    let max_x = (x0.max(x1).max(x2).ceil() as i32).min(clip.x1);
    let min_y = (y0.min(y1).min(y2).floor() as i32).max(clip.y0);
    let max_y = (y0.max(y1).max(y2).ceil() as i32).min(clip.y1);
    if min_x >= max_x || min_y >= max_y {
        return;
    }

    // Caso rápido: color plano y sin textura variable (rellenos de rectángulos).
    let flat = v0.uv == v1.uv && v1.uv == v2.uv && v0.color == v1.color && v1.color == v2.color;
    let flat_color = if flat {
        Some(modulate(tex.nearest(v0.uv.x, v0.uv.y), color_f(v0.color)))
    } else {
        None
    };
    if let Some(c) = flat_color {
        if c[3] == 0 {
            return;
        }
    }

    let c0 = color_f(v0.color);
    let c1 = color_f(v1.color);
    let c2 = color_f(v2.color);
    // Casos frecuentes: imagen con color de vértice constante (portadas) y degradado sin
    // textura (uv constante). En ambos se evita interpolar lo que no cambia.
    let const_color = v0.color == v1.color && v1.color == v2.color;
    let white = const_color && v0.color == Color32::WHITE;
    let const_uv = v0.uv == v1.uv && v1.uv == v2.uv;
    let const_texel = if const_uv { tex.nearest(v0.uv.x, v0.uv.y) } else { [255; 4] };
    let uv0 = v0.uv;
    let uv1 = v1.uv;
    let uv2 = v2.uv;

    // Derivadas de cada función de arista respecto a x (constante por fila) y a y.
    let e0_dx = (y1 - y2) * sign;
    let e1_dx = (y2 - y0) * sign;
    let e2_dx = (y0 - y1) * sign;
    let e0_dy = (x2 - x1) * sign;
    let e1_dy = (x0 - x2) * sign;
    let e2_dy = (x1 - x0) * sign;

    for py in min_y..max_y {
        let sy = py as f32 + 0.5;
        let sx = min_x as f32 + 0.5;
        let w0 = ((x2 - x1) * (sy - y1) - (y2 - y1) * (sx - x1)) * sign;
        let w1 = ((x0 - x2) * (sy - y2) - (y0 - y2) * (sx - x2)) * sign;
        let w2 = ((x1 - x0) * (sy - y0) - (y1 - y0) * (sx - x0)) * sign;

        // Tramo [xs, xe) de la fila dentro del triángulo, con regla "top-left": un píxel
        // cuyo centro cae exactamente sobre una arista pertenece solo a uno de los dos
        // triángulos que la comparten (arista izquierda o superior). Así los rellenos
        // translúcidos no se mezclan dos veces en las costuras.
        let mut xs = min_x;
        let mut xe = max_x;
        for (w, e, ey) in [(w0, e0_dx, e0_dy), (w1, e1_dx, e1_dy), (w2, e2_dx, e2_dy)] {
            if e > 0.0 {
                // arista izquierda: inclusiva (w >= 0)
                xs = xs.max((min_x as f32 - w / e).ceil() as i32);
            } else if e < 0.0 {
                // arista derecha: exclusiva (w > 0)
                xe = xe.min((min_x as f32 - w / e).ceil() as i32);
            } else if w < 0.0 || (w == 0.0 && ey <= 0.0) {
                // arista horizontal: solo la superior (el interior queda debajo) incluye w == 0
                xs = xe;
                break;
            }
        }
        let xs = xs.max(min_x);
        let xe = xe.min(max_x);
        if xs >= xe {
            continue;
        }
        let row = (py - y_off) as usize * stride;
        match flat_color {
            Some(c) if c[3] == 255 => {
                buf[row + xs as usize..row + xe as usize].fill(pack(c));
            }
            Some(c) => {
                for dst in &mut buf[row + xs as usize..row + xe as usize] {
                    blend(dst, c);
                }
            }
            None => {
                // Baricéntricas al inicio del tramo y su derivada por píxel: uv y color
                // avanzan por suma en vez de recalcularse.
                let off = (xs - min_x) as f32;
                let b0 = ((w0 + e0_dx * off) * inv_area).clamp(0.0, 1.0);
                let b1 = ((w1 + e1_dx * off) * inv_area).clamp(0.0, 1.0 - b0);
                let b2 = 1.0 - b0 - b1;
                let db0 = e0_dx * inv_area;
                let db1 = e1_dx * inv_area;
                let db2 = -(db0 + db1);
                let mut u = uv0.x * b0 + uv1.x * b1 + uv2.x * b2;
                let mut v = uv0.y * b0 + uv1.y * b1 + uv2.y * b2;
                let du = uv0.x * db0 + uv1.x * db1 + uv2.x * db2;
                let dv = uv0.y * db0 + uv1.y * db1 + uv2.y * db2;
                let mut col = [
                    c0[0] * b0 + c1[0] * b1 + c2[0] * b2,
                    c0[1] * b0 + c1[1] * b1 + c2[1] * b2,
                    c0[2] * b0 + c1[2] * b1 + c2[2] * b2,
                    c0[3] * b0 + c1[3] * b1 + c2[3] * b2,
                ];
                let dcol = [
                    c0[0] * db0 + c1[0] * db1 + c2[0] * db2,
                    c0[1] * db0 + c1[1] * db1 + c2[1] * db2,
                    c0[2] * db0 + c1[2] * db1 + c2[2] * db2,
                    c0[3] * db0 + c1[3] * db1 + c2[3] * db2,
                ];
                let span = &mut buf[row + xs as usize..row + xe as usize];
                if const_uv && dcol.iter().all(|d| d.abs() < 1e-4) {
                    // Degradado vertical: el color no cambia a lo largo de la fila.
                    let c = modulate(const_texel, col);
                    if c[3] == 255 {
                        span.fill(pack(c));
                    } else {
                        for dst in span {
                            blend(dst, c);
                        }
                    }
                } else if const_uv {
                    // Degradado: texel fijo, solo cambia el color.
                    let tf = [const_texel[0] as f32, const_texel[1] as f32, const_texel[2] as f32, const_texel[3] as f32];
                    for dst in span {
                        let c = [
                            (col[0] * tf[0] * (1.0 / 255.0) + 0.5) as u8,
                            (col[1] * tf[1] * (1.0 / 255.0) + 0.5) as u8,
                            (col[2] * tf[2] * (1.0 / 255.0) + 0.5) as u8,
                            (col[3] * tf[3] * (1.0 / 255.0) + 0.5) as u8,
                        ];
                        blend(dst, c);
                        for k in 0..4 {
                            col[k] += dcol[k];
                        }
                    }
                } else if white && is_font && tex.opaque && dv.abs() < 1e-6 && (du * tex.w as f32 - 1.0).abs() < 1e-3 {
                    // Portada opaca a escala 1:1 y sin rotar: la fila de texels se copia tal cual.
                    if let Pixels::Rgba(p) = &tex.px {
                        let ty = ((v * tex.h as f32) as isize).clamp(0, tex.h as isize - 1) as usize;
                        let mut tx = ((u * tex.w as f32) as isize).clamp(0, tex.w as isize - 1) as usize;
                        let row_px = &p[ty * tex.w..(ty + 1) * tex.w];
                        for dst in span {
                            *dst = pack(row_px[tx]);
                            tx = (tx + 1).min(tex.w - 1);
                        }
                    }
                } else if let (true, true, Pixels::Alpha(p)) = (const_color && is_font, dv.abs() < 1e-6, &tex.px) {
                    // Texto: atlas de cobertura muestreado sin filtrar en una sola fila y color
                    // constante. Mismo resultado que `modulate(nearest)`, en enteros y sin
                    // recalcular la fila ni el tipo de textura en cada píxel.
                    let ty = ((v * tex.h as f32) as isize).clamp(0, tex.h as isize - 1) as usize;
                    let row_a = &p[ty * tex.w..(ty + 1) * tex.w];
                    let c = v0.color.to_array().map(|x| x as u32);
                    let max_x = tex.w as isize - 1;
                    for dst in span {
                        let a = row_a[((u * tex.w as f32) as isize).clamp(0, max_x) as usize] as u32;
                        u += du;
                        if a != 0 {
                            blend(dst, c.map(|k| ((k * a + 127) / 255) as u8));
                        }
                    }
                } else if white {
                    // Imagen sin tinte: texel directo.
                    for dst in span {
                        let t = if is_font { tex.nearest(u, v) } else { tex.bilinear(u, v) };
                        blend(dst, t);
                        u += du;
                        v += dv;
                    }
                } else if const_color {
                    for dst in span {
                        let t = if is_font { tex.nearest(u, v) } else { tex.bilinear(u, v) };
                        blend(dst, modulate(t, c0));
                        u += du;
                        v += dv;
                    }
                } else {
                    for dst in span {
                        let t = if is_font { tex.nearest(u, v) } else { tex.bilinear(u, v) };
                        blend(dst, modulate(t, col));
                        u += du;
                        v += dv;
                        for k in 0..4 {
                            col[k] += dcol[k];
                        }
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Un fotograma de egui parecido al de la app: barra lateral, tabla larga de canciones con
    /// texto, rectángulos redondeados, degradados y portadas escaladas.
    fn bench_frame(w: usize, h: usize, ppp: f32) -> (Raster, Vec<ClippedPrimitive>) {
        let ctx = egui::Context::default();
        let size = egui::vec2(w as f32 / ppp, h as f32 / ppp);
        let mut raster = Raster::default();
        let cover = std::cell::RefCell::new(None::<egui::TextureHandle>);
        let mut prims = Vec::new();
        for _ in 0..3 {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
                viewports: std::iter::once((
                    egui::ViewportId::ROOT,
                    egui::ViewportInfo { native_pixels_per_point: Some(ppp), ..Default::default() },
                ))
                .collect(),
                ..Default::default()
            };
            let out = ctx.run_ui(input, |ui| {
                let ctx = ui.ctx().clone();
                let tex = cover
                    .borrow_mut()
                    .get_or_insert_with(|| {
                        let px: Vec<Color32> =
                            (0..256 * 256).map(|i| Color32::from_rgb((i % 256) as u8, (i / 256) as u8, 128)).collect();
                        ctx.load_texture("cover", egui::ColorImage::new([256, 256], px), Default::default())
                    })
                    .clone();
                egui::Panel::left("side").exact_size(280.0).show(ui, |ui| {
                    for i in 0..40 {
                        ui.horizontal(|ui| {
                            ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(40.0, 40.0)).corner_radius(4.0));
                            ui.label(format!("Playlist número {i} · Una lista de canciones"));
                        });
                    }
                });
                egui::CentralPanel::default().show(ui, |ui| {
                    let r = ui.max_rect();
                    let mut mesh = egui::Mesh::default();
                    mesh.colored_vertex(r.left_top(), Color32::from_rgb(80, 30, 120));
                    mesh.colored_vertex(r.right_top(), Color32::from_rgb(80, 30, 120));
                    mesh.colored_vertex(r.left_bottom(), Color32::from_rgb(18, 18, 18));
                    mesh.colored_vertex(r.right_bottom(), Color32::from_rgb(18, 18, 18));
                    mesh.add_triangle(0, 1, 2);
                    mesh.add_triangle(1, 2, 3);
                    ui.painter().add(mesh);
                    ui.add(egui::Image::new(&tex).fit_to_exact_size(egui::vec2(232.0, 232.0)).corner_radius(8.0));
                    for i in 0..60 {
                        ui.horizontal(|ui| {
                            let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 22.0), egui::Sense::hover());
                            ui.painter().rect_filled(rect, 4.0, Color32::from_white_alpha(if i % 2 == 0 { 10 } else { 4 }));
                            let p = ui.painter();
                            p.text(rect.left_center(), egui::Align2::LEFT_CENTER, format!("{} Canción con un título largo", i + 1), egui::FontId::proportional(14.0), Color32::WHITE);
                            p.text(rect.center(), egui::Align2::LEFT_CENTER, "Artista, Otro artista — Álbum", egui::FontId::proportional(13.0), Color32::from_gray(170));
                            p.text(rect.right_center(), egui::Align2::RIGHT_CENTER, "3:42", egui::FontId::proportional(13.0), Color32::from_gray(170));
                        });
                    }
                });
            });
            raster.update_textures(&out.textures_delta);
            prims = ctx.tessellate(out.shapes, out.pixels_per_point);
        }
        (raster, prims)
    }

    /// Mide el rasterizado de un fotograma a 2560×1440 (`cargo test --profile fast-release --bin
    /// nanofy raster::tests::bench -- --ignored --nocapture`). Con `RASTER_DUMP=ruta` guarda el
    /// fotograma para comparar el resultado antes y después de un cambio.
    #[test]
    #[ignore]
    fn bench_paint() {
        let (w, h, ppp) = (2560usize, 1440usize, 1.5f32);
        let (raster, prims) = bench_frame(w, h, ppp);
        let tris: usize = prims.iter().map(|p| if let Primitive::Mesh(m) = &p.primitive { m.indices.len() / 3 } else { 0 }).sum();
        let mut buf = vec![0u32; w * h];
        for _ in 0..10 {
            raster.paint(&mut buf, w, h, ppp, &prims, Color32::from_gray(18));
        }
        let n = 200;
        let t0 = std::time::Instant::now();
        for _ in 0..n {
            raster.paint(&mut buf, w, h, ppp, &prims, Color32::from_gray(18));
        }
        let per = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!("raster {w}x{h}: {} primitivas, {tris} triángulos, {per:.3} ms/fotograma", prims.len());
        let t0 = std::time::Instant::now();
        let mut acc = 0u64;
        for _ in 0..n {
            acc ^= crate::shell::frame_signature(&prims, w as u32, h as u32, ppp, Color32::from_gray(18));
        }
        println!("firma del fotograma: {:.3} ms ({acc:x})", t0.elapsed().as_secs_f64() * 1000.0 / n as f64);
        if let Ok(path) = std::env::var("RASTER_DUMP") {
            let bytes: Vec<u8> = buf.iter().flat_map(|p| p.to_le_bytes()).collect();
            std::fs::write(path, bytes).unwrap();
        }
    }

    /// El desenfoque deja igual un fondo liso, suaviza un borde (también en vertical, por toda la
    /// altura del panel) y no toca nada fuera del rectángulo.
    #[test]
    fn desenfoque_del_fondo() {
        let (w, h) = (240usize, 400usize);
        // Mitad de arriba negra, mitad de abajo blanca; una columna roja fuera del panel.
        let mut buf: Vec<u32> = (0..w * h).map(|i| if i / w < h / 2 { 0x000000 } else { 0xffffff }).collect();
        for y in 0..h {
            buf[y * w + 5] = 0xff0000;
        }
        let rect = egui::Rect::from_min_max(egui::pos2(40.0, 20.0), egui::pos2(200.0, 380.0));
        backdrop_blur(&mut buf, w, h, 1.0, rect, &BackdropBlur { sigma: 12.0, corner: 0.0 }, &Default::default());
        let px = |x: usize, y: usize| buf[y * w + x] & 0xff;
        // Lejos del borde, igual que antes; en el borde, un gris intermedio; a lo largo, suave.
        assert!(px(120, 40) < 4 && px(120, 360) > 250, "{} {}", px(120, 40), px(120, 360));
        let mid = px(120, h / 2);
        assert!((90..=165).contains(&mid), "{mid}");
        assert!(px(120, h / 2 - 10) < mid && px(120, h / 2 + 10) > mid);
        // Fuera del rectángulo, nada cambia.
        assert_eq!(buf[200 * w + 5], 0xff0000);
        assert_eq!(buf[(h / 2 - 1) * w + 20] & 0xff, 0);
        assert_eq!(buf[(h / 2) * w + 20] & 0xff, 0xff);
    }

    /// Con lo de debajo igual, el segundo desenfoque copia el primero (y da lo mismo que
    /// calcularlo); si cambia un solo píxel de lo que entra en él, se calcula otra vez.
    #[test]
    fn desenfoque_recordado() {
        let (w, h) = (300usize, 300usize);
        let base: Vec<u32> = (0..w * h).map(|i| if (i % w) < w / 2 { 0x204060 } else { 0xc08040 }).collect();
        let rect = egui::Rect::from_min_max(egui::pos2(60.0, 60.0), egui::pos2(240.0, 240.0));
        let b = BackdropBlur { sigma: 10.0, corner: 6.0 };
        let memo = std::sync::Mutex::new(Vec::new());
        let mut a = base.clone();
        backdrop_blur(&mut a, w, h, 1.0, rect, &b, &memo);
        let mut c = base.clone();
        backdrop_blur(&mut c, w, h, 1.0, rect, &b, &memo);
        assert_eq!(a, c);
        assert_eq!(memo.lock().unwrap().len(), 1);
        // Un píxel distinto en el margen (fuera del rectángulo pero dentro del desenfoque).
        let mut d = base.clone();
        d[30 * w + 150] = 0xffffff;
        let mut fresh = d.clone();
        backdrop_blur(&mut d, w, h, 1.0, rect, &b, &memo);
        backdrop_blur(&mut fresh, w, h, 1.0, rect, &b, &Default::default());
        assert_eq!(d, fresh);
        assert_ne!(d, a);
    }
}
