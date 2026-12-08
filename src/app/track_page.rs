//! Página de una canción (la abre la portada del reproductor), copiada de la referencia de diseño
//! 5.webp (cliente = (ref + (10,25, 4)) / 0,94): fondo con la portada desenfocada, portada de
//! 500, título, datos (artista • álbum • año • duración • escuchas), botones, géneros y los
//! artistas con sus papeles; debajo, las pestañas Letra / Créditos / Más como esta. A la izquierda
//! de la letra, sincronizar (el mismo ajuste que el panel de la letra), traducir (pronunciación y
//! traducción debajo de cada verso, ver `crate::lyrics_extra`), explicaciones de Genius y tamaño
//! del texto.
//!
//! Al bajar hasta la letra, las pestañas y la columna de iconos se quedan fijas arriba y, con la
//! sincronización, la página sigue a la canción; arriba, en la ficha, no se mueve sola.
//!
//! Medidas desde la esquina del panel del contenido, en píxeles del cliente.

use std::time::Duration;

use egui::{pos2, vec2, Color32, CornerRadius, Rect, Sense};

use super::library::{paint_mask, px};
use super::lyrics_panel::{first_base, ink_left, scroll_step, sung_chars, sung_rows};
use super::player_menu::{Anchor, SongMenu};
use super::library_masks::LibMask;
use super::song_masks as sm;
use super::theme::{self, GREEN};
use super::widgets::{child_in, galley_truncated, text_on_baseline, uri_to_link, RowOpts, Source};
use super::{fmt_thousands, Action, App, Page, PlayState, PlayTarget};
use crate::api::Req;
use crate::i18n::t;
use crate::model::*;

/// Portada: esquina a (37, 38), 500 de lado, esquinas de 10.
const COVER: (f32, f32) = (37.0, 38.0);
const COVER_SIDE: f32 = 500.0;
const COVER_RADIUS: u8 = 10;
/// Título: Segoe UI seminegrita 38 (el trazo de 4,4 px de la referencia; la negrita tiene 5,8)
/// con la tinta desde 600,7; líneas base a 75,5 y cada 48,9; como mucho 680 de ancho (así parte
/// «Get Lucky (feat. Pharrell Williams and | Nile Rodgers)» como la referencia).
const TITLE_FONT: f32 = 38.0;
const TITLE_INK_X: f32 = 600.73;
const TITLE_BASE: f32 = 75.54;
const TITLE_PITCH: f32 = 48.91;
const TITLE_W: f32 = 680.0;
const TITLE_MAX_LINES: usize = 3;
/// Lo de debajo del título está medido con uno de dos líneas: con más o menos, se corre.
const TITLE_LINES_REF: usize = 2;
/// Datos (Segoe UI Semilight 15: el trazo fino de la referencia): línea base a 173. Icono de artista centrado a 12,46 del borde de la
/// columna (598,74, el del play); la tinta del texto, 18,24 tras el centro de su icono (18,75 la
/// del álbum); los puntos (radio 1,35, 5,7 por encima de la línea base) a 12,5 de la tinta de cada
/// lado, y el icono del álbum a 23,38 del punto.
const COL_X: f32 = 598.74;
const META_BASE: f32 = 173.0;
const META_FONT: f32 = 15.0;
const META_ARTIST_ICON: f32 = 12.46;
const META_ARTIST_TEXT: f32 = 18.24;
const META_ALBUM_TEXT: f32 = 18.75;
const META_DOT_GAP: f32 = 12.5;
const META_DOT_ICON: f32 = 23.38;
const META_DOT_DY: f32 = -5.7;
const META_DOT_R: f32 = 1.35;
/// Botones: play verde de 41,5 centrado en (619,49, 219,46); los demás, cada 54,4.
const PLAY_C: (f32, f32) = (619.49, 219.46);
const PLAY_R: f32 = 20.75;
const BTN_PITCH: f32 = 54.4;
/// Géneros: chips de contorno (medidas por el centro del trazo, de 1,6 y blanco al 14 %; egui lo
/// ajusta a píxel entero: la referencia lo tiene en 319,4 y 356,5) desde (600,4, 260) y 37 de
/// alto; texto Semilight 15 con la tinta a 20,2 del trazo izquierdo y 20,1 del derecho, la línea
/// base a 343,8 (24,8 bajo el trazo de arriba); 12,06 de trazo a trazo entre ellos.
const CHIP_X: f32 = 600.4;
const CHIP_Y: f32 = 260.0;
const CHIP_H: f32 = 37.0;
const CHIP_PAD_L: f32 = 20.2;
const CHIP_PAD_R: f32 = 20.1;
const CHIP_BASE: f32 = 24.8;
const CHIP_GAP: f32 = 12.06;
const CHIP_FONT: f32 = 15.0;
const CHIP_STROKE: f32 = 1.6;
/// Artistas: foto de 60,6 desde x 599,84, la primera arriba a 319,27 (22,27 bajo el trazo de abajo de los chips), una
/// cada 76,45. Nombre (17) con la línea base 10,35 por encima del centro de la foto y papeles (17,
/// gris) 21,7 por debajo, con la tinta desde 681,7.
const AV_X: f32 = 599.84;
const AV_BELOW_CHIPS: f32 = 22.27;
const AV_D: f32 = 60.6;
const AV_PITCH: f32 = 76.45;
const AV_NAME_DY: f32 = -10.35;
const AV_ROLE_DY: f32 = 21.7;
const AV_TEXT_X: f32 = 681.7;
const AV_FONT: f32 = 17.0;
/// La línea de las pestañas, 89,3 por debajo de lo más bajo de la ficha (la portada en la
/// referencia, a 538). Pestañas (14: la mayúscula de 9,8 de la referencia) con la línea base 20,2
/// por encima, tinta desde 47,6 y 51,7 entre una y otra; el subrayado verde (1,77 de alto, acaba
/// 0,07 sobre la línea) sobresale 9 por la izquierda y 9,5 por la derecha. La línea: blanca muy
/// tenue, de borde a borde.
const RULE_BELOW: f32 = 89.3;
const RULE_H: f32 = 1.2;
const TAB_X: f32 = 47.6;
const TAB_GAP: f32 = 51.7;
const TAB_BASE_UP: f32 = 20.2;
const TAB_FONT: f32 = 14.0;
const UNDER_L: f32 = 9.0;
const UNDER_R: f32 = 9.5;
const UNDER_UP: f32 = 1.84;
const UNDER_H: f32 = 1.77;
/// Alto de la barra de las pestañas cuando se queda fija arriba (hasta la línea).
const BAR_H: f32 = 55.3;
/// Letra: iconos centrados en x 56,5, el primero 60 por debajo de la línea y cada 52,76;
/// renglones en seminegrita 30 (mismo ancho y casi el mismo trazo) con la tinta desde 288,4, la primera línea base 65,6 por debajo de la
/// línea y cada 53,04 (34 los vacíos, la pausa entre estrofas).
const LYR_ICON_X: f32 = 56.5;
const LYR_ICON_DY: f32 = 60.03;
const LYR_ICON_PITCH: f32 = 52.76;
const LINE_X: f32 = 288.4;
const LINE_FIRST: f32 = 65.61;
const LINE_PITCH: f32 = 53.04;
const LINE_BLANK: f32 = 34.0;
const LINE_FONT: f32 = 30.0;
/// Tamaño de la letra (deslizador «Aa» junto al cuarto icono). Referencias 9.webp (normal) y
/// 10.png (más pequeña), las dos a 1,2× (cliente = ref / 1,2 + 63): con el botón al 0,6 del
/// recorrido, lo de arriba; al 0,2, la letra a 0,641 (19,23), cada 39,03 y la primera línea base a
/// 54,1. Entre medias y por encima (hasta 40,8 al tope) se sigue la misma recta.
const SIZE_SMALL_AT: f32 = 0.2;
const SMALL_FONT: f32 = 19.23;
const SMALL_PITCH: f32 = 39.03;
const SMALL_FIRST: f32 = 54.1;
/// El deslizador, a la altura del icono: carril de 84,2 a 165,4 (2,5 de alto, blanco al 11 %) y el
/// centro del botón (radio 6, gris) de 86,3 (0) a 165,4 (1).
const SIZE_TRACK_L: f32 = 84.2;
const SIZE_KNOB_L: f32 = 86.3;
const SIZE_KNOB_R: f32 = 165.4;
const SIZE_TRACK_H: f32 = 2.5;
const SIZE_KNOB_RADIUS: f32 = 6.0;
const SIZE_TRACK: Color32 = Color32::from_rgba_premultiplied(28, 28, 28, 28);
const SIZE_KNOB: Color32 = Color32::from_rgb(137, 138, 142);
/// Margen de la derecha (como el de la izquierda, el de la portada).
const MARGIN: f32 = 37.0;
/// Ancho del panel en la referencia y portada más pequeña con el panel más estrecho.
const REF_PANEL_W: f32 = 1492.0;
const MIN_COVER: f32 = 160.0;
/// Siguiendo la canción, el renglón que suena queda a este tanto por uno del alto de la letra a la
/// vista (bajo la barra fija). Tras mover la rueda, la página deja de seguirla estos segundos.
const FOLLOW_AT: f32 = 0.35;
const FOLLOW_PAUSE: f64 = 3.0;
/// Hueco que deja el área de desplazamiento debajo de cada página (app/mod.rs).
const PAGE_TAIL: f32 = 24.0;

/// Medidas de la letra con el deslizador en `f` (0..=1).
#[derive(Clone, Copy)]
struct LyricSize {
    font: f32,
    pitch: f32,
    first: f32,
    blank: f32,
    /// Resaltado de Genius: cuánto sube sobre la línea base y baja bajo ella.
    up: f32,
    down: f32,
}

fn lyric_size(f: f32) -> LyricSize {
    let def = crate::config::LYRICS_SIZE_DEFAULT;
    let k = (crate::config::clamp_lyrics_size(f) - def) / (SIZE_SMALL_AT - def);
    let font = LINE_FONT + k * (SMALL_FONT - LINE_FONT);
    let pitch = LINE_PITCH + k * (SMALL_PITCH - LINE_PITCH);
    let s = font / LINE_FONT;
    LyricSize { font, pitch, first: LINE_FIRST + k * (SMALL_FIRST - LINE_FIRST), blank: LINE_BLANK * pitch / LINE_PITCH, up: HL_UP * s, down: HL_DOWN * s }
}

/// Pronunciación y traducción (a la letra de 30; se escalan con ella), en seminegrita como en
/// Apple Music: la pronunciación (17) con su línea base 26 bajo la del verso, palabra a palabra
/// (cada una debajo de la suya, con 10 de hueco como poco: si no cabe, el verso se separa) y cada
/// fila del verso 22 más alta; la traducción (19) 32 bajo el verso o 27 bajo la pronunciación.
const PRON_FONT: f32 = 17.0;
const PRON_DY: f32 = 26.0;
const PRON_ROW: f32 = 22.0;
const PRON_GAP: f32 = 10.0;
const TRANS_FONT: f32 = 19.0;
const TRANS_DY: f32 = 32.0;
const TRANS_AFTER_PRON: f32 = 27.0;
/// Menú del botón de traducir: dos filas (título y explicación) con su interruptor.
const TR_MENU_W: f32 = 300.0;
const TR_ROW_H: f32 = 58.0;
const TR_PAD: f32 = 8.0;

/// Una palabra con su pronunciación (ver `crate::lyrics_extra::LyricsExtra::units`).
type Unit = (usize, String);

/// Lo que va con un verso además de su texto: posiciones desde la esquina del texto maquetado.
#[derive(Default)]
struct LineSub {
    /// Pronunciación palabra a palabra: su texto, dónde va y qué caracteres del verso abarca.
    words: Vec<(std::sync::Arc<egui::Galley>, egui::Vec2, f32, f32)>,
    /// Debajo, en bloque: la pronunciación entera (si no va palabra a palabra) y la traducción
    /// (`true`).
    blocks: Vec<(std::sync::Arc<egui::Galley>, egui::Vec2, bool)>,
    /// Cuánto baja lo de debajo desde la línea base de la última fila del verso.
    below: f32,
}

/// Maqueta un verso con su pronunciación (`pron`: el texto y, si la hay, palabra a palabra) y su
/// traducción. Palabra a palabra, cada palabra del verso es una sección con el hueco que necesite
/// la pronunciación de la anterior y las filas se parten a mano entre palabras (con un salto de
/// línea, que no es un glifo: los caracteres cantados siguen contando igual).
fn layout_line(painter: &egui::Painter, words: &str, font: &egui::FontId, wrap: f32, s: f32, pron: Option<(&str, Option<&[Unit]>)>, trans: Option<&str>) -> (std::sync::Arc<egui::Galley>, LineSub) {
    let color = INK.sung;
    let chars: Vec<char> = words.chars().collect();
    let pf = theme::semibold(PRON_FONT * s);
    let tf = theme::semibold(TRANS_FONT * s);
    let mut sub = LineSub::default();
    let units = pron
        .and_then(|(_, u)| u)
        .filter(|u| !u.is_empty() && u.iter().all(|(a, _)| *a < chars.len()) && u.windows(2).all(|w| w[0].0 < w[1].0) && u.iter().any(|(_, r)| !r.is_empty()));
    let mut aligned = false;
    let g = match units {
        Some(units) => {
            let row_h = painter.layout_no_wrap("Ag".into(), font.clone(), color).size().y;
            let fmt = egui::TextFormat { font_id: font.clone(), color, line_height: Some(row_h + PRON_ROW * s), ..Default::default() };
            let mut job = egui::text::LayoutJob::default();
            job.wrap.max_width = wrap + 2.0;
            let (mut x, mut slack) = (0.0, 0.0);
            for (k, (a, r)) in units.iter().enumerate() {
                let from = if k == 0 { 0 } else { *a };
                let to = units.get(k + 1).map_or(chars.len(), |u| u.0);
                let mut text: String = chars[from..to].iter().collect();
                let w = painter.layout_no_wrap(text.clone(), font.clone(), color).size().x;
                let w_ink = painter.layout_no_wrap(text.trim_end().to_string(), font.clone(), color).size().x;
                let rw = if r.is_empty() { 0.0 } else { painter.layout_no_wrap(r.clone(), pf.clone(), color).size().x + PRON_GAP * s };
                let mut lead = slack;
                if x > 0.0 && x + lead + w_ink > wrap {
                    text.insert(0, '\n');
                    x = 0.0;
                    lead = 0.0;
                }
                job.append(&text, lead, fmt.clone());
                x += lead + w;
                slack = (rw - w).max(0.0);
            }
            let g = painter.layout_job(job);
            // Cada carácter, su glifo (con la esquina de su fila).
            let flat: Vec<(egui::Pos2, &egui::epaint::text::Glyph)> = g.rows.iter().flat_map(|r| r.row.glyphs.iter().map(move |gl| (r.pos, gl))).collect();
            if flat.len() == chars.len() {
                aligned = true;
                for (k, (a, r)) in units.iter().enumerate() {
                    if r.is_empty() {
                        continue;
                    }
                    let (rp, gl) = flat[*a];
                    let rg = painter.layout_no_wrap(r.clone(), pf.clone(), color);
                    let x = rp.x + gl.pos.x + gl.uv_rect.offset.x.max(0.0) - ink_left(&rg);
                    let base = rp.y + gl.pos.y + PRON_DY * s;
                    let b = units.get(k + 1).map_or(chars.len(), |u| u.0);
                    sub.words.push((rg.clone(), egui::vec2(x, base - first_base(&rg)), *a as f32, b as f32));
                }
                sub.below = PRON_DY * s;
            }
            g
        }
        None => painter.layout(words.to_string(), font.clone(), color, wrap),
    };
    // Lo de debajo, en bloques.
    let last_base = g.rows.last().and_then(|r| r.row.glyphs.first().map(|gl| r.pos.y + gl.pos.y)).unwrap_or_else(|| first_base(&g));
    let left = ink_left(&g);
    let mut cursor = last_base + sub.below;
    let mut after_pron = aligned;
    let mut block = |text: &str, f: &egui::FontId, dy: f32, is_trans: bool, cursor: &mut f32| {
        let bg = painter.layout(text.to_string(), f.clone(), color, wrap);
        let first = *cursor + dy;
        let span = match (bg.rows.first(), bg.rows.last()) {
            (Some(a), Some(b)) => b.pos.y - a.pos.y,
            _ => 0.0,
        };
        sub.blocks.push((bg.clone(), egui::vec2(left - ink_left(&bg), first - first_base(&bg)), is_trans));
        *cursor = first + span;
    };
    if let Some((p, _)) = pron.filter(|_| !aligned) {
        block(p, &pf, PRON_DY * s, false, &mut cursor);
        after_pron = true;
    }
    if let Some(t) = trans {
        block(t, &tf, if after_pron { TRANS_AFTER_PRON } else { TRANS_DY } * s, true, &mut cursor);
    }
    sub.below = cursor - last_base;
    (g, sub)
}

/// Icono activo de la columna de la letra (sincronizar, comentarios): verde y un punto de radio
/// 1,9 a 15,5 bajo su centro, como sincronizar en el panel de la letra.
const ICON_DOT_DY: f32 = 15.5;
const ICON_DOT_R: f32 = 1.9;

/// Explicaciones de Genius (referencia 1.webp: cliente = ref / 1,206 + (267,25, 57,25)).
/// Resaltado del verso explicado: blanco al 14 %, un rectángulo por renglón de 38 sobre la línea
/// base a 15 bajo ella, 10,8 a la izquierda de la tinta y 12 a la derecha, esquinas de 10 (la
/// interior de un escalón, recta).
const HL_FILL: Color32 = Color32::from_rgba_premultiplied(36, 36, 36, 36);
const HL_HOVER: Color32 = Color32::from_rgba_premultiplied(15, 15, 15, 15);
const HL_UP: f32 = 38.0;
const HL_DOWN: f32 = 15.0;
const HL_PAD_L: f32 = 10.8;
const HL_PAD_R: f32 = 12.0;
const HL_RADIUS: u8 = 10;
/// La tarjeta: marco blanco al 17 % de 1,4 sin relleno, esquinas de 10, 403 de ancho con su borde
/// derecho a 111 del panel y el de arriba 1,5 bajo el resaltado. Cabecera «De Genius ↗» (14) con
/// la línea base a 32,4, divisoria a 53,8, explicación (16) con la primera línea base a 39,7 de la
/// divisoria y una cada 22,3 (como mucho 14), 32,7 hasta el borde de abajo; 21 a los lados; todo
/// en Semilight (el trazo fino de la referencia; con la normal salía un 28 % más grueso). La
/// letra parte sus renglones a 40 de la tarjeta.
const CARD_W: f32 = 403.0;
const CARD_RIGHT: f32 = 111.0;
const CARD_GAP: f32 = 40.0;
const CARD_TOP_DY: f32 = 1.5;
const CARD_RADIUS: u8 = 10;
const CARD_STROKE: f32 = 1.4;
const CARD_LINE: Color32 = Color32::from_rgba_premultiplied(43, 43, 43, 43);
const CARD_PAD: f32 = 21.0;
const CARD_HEAD_BASE: f32 = 32.4;
const CARD_RULE: f32 = 53.8;
const CARD_BODY_FIRST: f32 = 39.7;
const CARD_PITCH: f32 = 22.3;
const CARD_BOTTOM: f32 = 32.7;
const CARD_MAX_ROWS: usize = 14;
const CARD_HEAD_FONT: f32 = 14.0;
const CARD_BODY_FONT: f32 = 16.0;
/// Flecha ↗ de la cabecera: 16 tras «Genius», 11 de ancho, brazos de 7,5.
const CARD_ARROW_GAP: f32 = 16.0;

/// Lo que hay de Genius para la canción de la página.
enum Notes {
    Off,
    Loading,
    Failed,
    /// Genius no la tiene (o no la encontramos con seguridad).
    Missing,
    Ready(crate::genius::GeniusSong, Vec<crate::genius::NoteSpan>),
}

/// Colores de la referencia (la página va siempre sobre su fondo oscuro, también en el tema
/// claro).
struct Ink {
    title: Color32,
    strong: Color32,
    meta: Color32,
    dot: Color32,
    icon: Color32,
    chip: Color32,
    chip_text: Color32,
    name: Color32,
    role: Color32,
    tab_on: Color32,
    tab_off: Color32,
    rule: Color32,
    sung: Color32,
    ahead: Color32,
    note: Color32,
}

/// El blanco de los textos de la referencia es ~230 (blanco al 89 %), no puro.
const INK: Ink = Ink {
    title: Color32::from_rgba_premultiplied(227, 227, 227, 227),
    strong: Color32::from_rgba_premultiplied(227, 227, 227, 227),
    meta: Color32::from_rgba_premultiplied(140, 140, 140, 140),
    dot: Color32::from_rgba_premultiplied(150, 150, 150, 150),
    icon: Color32::from_rgb(167, 169, 173),
    chip: Color32::from_rgba_premultiplied(36, 36, 36, 36),
    chip_text: Color32::from_rgba_premultiplied(132, 132, 132, 132),
    name: Color32::from_rgba_premultiplied(227, 227, 227, 227),
    role: Color32::from_rgba_premultiplied(135, 135, 135, 135),
    tab_on: Color32::from_rgba_premultiplied(232, 232, 232, 232),
    tab_off: Color32::from_rgba_premultiplied(132, 132, 132, 132),
    rule: Color32::from_rgba_premultiplied(16, 16, 16, 16),
    sung: Color32::from_rgba_premultiplied(227, 227, 227, 227),
    ahead: Color32::from_rgba_premultiplied(64, 64, 64, 64),
    note: Color32::from_rgba_premultiplied(150, 150, 150, 150),
};

/// Pestañas de debajo de la ficha.
const TABS: [&str; 3] = [tk!("Letra"), tk!("Créditos"), tk!("Más como esta")];

/// Donde acaba la tinta del último carácter de la primera fila.
fn ink_right(g: &egui::Galley) -> f32 {
    g.rows
        .first()
        .and_then(|r| r.row.glyphs.last())
        .map(|gl| gl.pos.x + gl.uv_rect.offset.x + gl.uv_rect.size.x)
        .unwrap_or(g.size().x)
}

/// Parte el título en líneas de como mucho `max_w` (por palabras; una palabra más larga va
/// sola) y con `max_lines` como mucho, la última acabada en «…» si no cabe todo.
fn wrap_words(text: &str, max_w: f32, max_lines: usize, width: impl Fn(&str) -> f32) -> Vec<String> {
    let mut lines: Vec<String> = Vec::new();
    let mut cur = String::new();
    for word in text.split_whitespace() {
        let cand = if cur.is_empty() { word.to_string() } else { format!("{cur} {word}") };
        if cur.is_empty() || width(&cand) <= max_w {
            cur = cand;
        } else {
            lines.push(std::mem::replace(&mut cur, word.to_string()));
        }
    }
    if !cur.is_empty() {
        lines.push(cur);
    }
    if lines.len() > max_lines {
        let mut last = lines[max_lines - 1..].join(" ");
        while width(&format!("{last}…")) > max_w && last.chars().count() > 1 {
            last.pop();
            last = last.trim_end().to_string();
        }
        lines.truncate(max_lines - 1);
        lines.push(format!("{last}…"));
    }
    lines
}

/// Base del fondo cuando Spotify no dio el color de la portada: el tono de la portada llevado a
/// la luminancia de los que sí da (~165).
fn base_from_tint(tint: Option<Color32>) -> [u8; 3] {
    match tint {
        Some(c) => {
            let k = 4.1;
            let f = |v: u8| (v as f32 * k).round().clamp(0.0, 255.0) as u8;
            [f(c.r()), f(c.g()), f(c.b())]
        }
        None => [150, 160, 180],
    }
}

/// Lo que el carril de la página recuerda entre fotogramas: el desplazamiento que pide (lo aplica
/// el área de desplazamiento al fotograma siguiente) y el seguimiento de la letra.
#[derive(Default)]
pub struct TrackScroll {
    /// Desplazamiento que fijar en el próximo fotograma.
    pub set: Option<f32>,
    /// Animación en curso: (desde, hasta, inicio).
    anim: Option<(f32, f32, f64)>,
    /// Sin seguir la canción hasta entonces (se movió la rueda).
    paused_until: f64,
    /// Para qué canción es lo de arriba.
    for_id: String,
}

impl App {
    /// Fondo de la página de canción: la parte `part` del panel `panel` (el fondo va fijo al panel;
    /// la barra fija de las pestañas lo vuelve a pintar debajo de ella).
    pub(super) fn track_backdrop(&mut self, painter: &egui::Painter, panel: Rect, part: Rect, page: Option<&TrackPage>) {
        let part = part.intersect(panel);
        if !part.is_positive() {
            return;
        }
        let r = 8u8;
        let corners = CornerRadius {
            nw: if part.min.y <= panel.min.y + 0.5 && part.min.x <= panel.min.x + 0.5 { r } else { 0 },
            ne: if part.min.y <= panel.min.y + 0.5 && part.max.x >= panel.max.x - 0.5 { r } else { 0 },
            sw: if part.max.y >= panel.max.y - 0.5 && part.min.x <= panel.min.x + 0.5 { r } else { 0 },
            se: if part.max.y >= panel.max.y - 0.5 && part.max.x >= panel.max.x - 0.5 { r } else { 0 },
        };
        // Mientras se dibuja, la página está fuera del mapa (`track_page`): la trae `page`.
        let Page::Track(id) = self.page().clone() else { return };
        let (url, base) = match page.or_else(|| self.track_pages.get(&id)) {
            Some(p) => {
                let url = p.album.as_ref().and_then(|a| a.cover(640)).map(str::to_string);
                let base = p.color.unwrap_or_else(|| base_from_tint(url.as_deref().and_then(|u| self.images.tint(u))));
                (url, base)
            }
            None => (None, [150, 160, 180]),
        };
        let flat = Color32::from_rgb((base[0] as f32 * 0.159 + 6.0) as u8, (base[1] as f32 * 0.159 + 6.0) as u8, (base[2] as f32 * 0.159 + 6.0) as u8);
        let ppp = painter.pixels_per_point();
        let (w, h) = ((panel.width() * ppp).round() as u32, (panel.height() * ppp).round() as u32);
        match url.and_then(|u| self.images.texture_backdrop(&u, w, h, base)) {
            Some(tex) => {
                let uv = Rect::from_min_max(
                    pos2((part.min.x - panel.min.x) / panel.width(), (part.min.y - panel.min.y) / panel.height()),
                    pos2((part.max.x - panel.min.x) / panel.width(), (part.max.y - panel.min.y) / panel.height()),
                );
                painter.add(egui::epaint::RectShape::filled(part, corners, Color32::WHITE).with_texture(tex.id, uv));
            }
            None => {
                painter.rect_filled(part, corners, flat);
            }
        }
    }

    /// Cambió la canción que suena (`old` → `new`): las pestañas que enseñan la página de `old`
    /// pasan a la de `new`, sin sumar un paso al historial (Atrás no recorre cada canción). Si su
    /// página aún no ha llegado, se enseña al momento con lo que ya se sabe de ella.
    pub(super) fn follow_track_page(&mut self, old: &str, new: &str, np: &NowPlaying) {
        let followed = follow_in_tabs(&mut self.tabs, old, new);
        if followed && self.track_jump.as_deref() == Some(old) {
            self.track_jump = Some(new.to_string());
        }
        if followed && !self.track_pages.contains_key(new) {
            self.track_pages.insert(new.to_string(), provisional_page(new, np));
        }
        // Quien seguía la letra sigue en ella aunque la cabecera de la nueva mida otra cosa.
        if followed && self.track_pinned && self.settings.lyrics_sync {
            self.track_follow_now = true;
        }
    }

    /// Con la página de la canción que suena abierta, la de la siguiente por adelantado (la
    /// siguiente del estado de Spotify), para que al cambiar se vea entera al instante.
    fn prefetch_next_track_page(&mut self, id: &str) {
        let now = self.player.now.as_ref().map(|n| (n.id.clone(), n.uri.clone()));
        let Some((Some(now_id), now_uri)) = now else { return };
        if now_id != id {
            return;
        }
        let Some(Some(info)) = &self.server_cluster else { return };
        let Some(next) = info.next.iter().find(|u| u.starts_with("spotify:track:") && **u != now_uri) else { return };
        let next = next.trim_start_matches("spotify:track:").to_string();
        if !self.track_pages.contains_key(&next) {
            self.request_once(&format!("trackpage:{next}"), Req::TrackPage(next.clone()));
        }
    }

    pub(super) fn track_page(&mut self, ui: &mut egui::Ui, id: String) {
        if !self.signed_in() {
            self.welcome(ui);
            return;
        }
        self.request_once(&format!("trackpage:{id}"), Req::TrackPage(id.clone()));
        self.prefetch_next_track_page(&id);
        let Some(page) = self.track_pages.remove(&id) else {
            let o = ui.max_rect().min;
            let failed = self.track_page_failed.contains(&id);
            let text = if failed { t("No se pudo cargar la canción. Pulsa para reintentar.") } else { t("Cargando…") };
            let g = ui.painter().layout_no_wrap(text.to_string(), theme::regular(17.0), INK.note);
            let rect = text_on_baseline(ui.painter(), pos2(o.x + COL_X, o.y + TITLE_BASE), g, INK.note);
            let r = ui.interact(rect, ui.id().with("track_retry"), Sense::click());
            if failed && r.clicked() {
                self.track_page_failed.remove(&id);
                self.requested.remove(&format!("trackpage:{id}"));
            }
            ui.allocate_space(vec2(ui.available_width(), 200.0));
            return;
        };
        self.track_page_body(ui, &page);
        self.track_pages.insert(id, page);
    }

    fn track_page_body(&mut self, ui: &mut egui::Ui, page: &TrackPage) {
        let o = ui.max_rect().min;
        let width = ui.max_rect().width();
        let at = |x: f32, y: f32| pos2(o.x + x, o.y + y);
        let painter = ui.painter().clone();
        let view = self.track_view.unwrap_or(ui.clip_rect());
        if self.track_scroll.for_id != page.id {
            self.track_scroll = TrackScroll { for_id: page.id.clone(), ..Default::default() };
        }

        // Portada.
        let cover_url = page.album.as_ref().and_then(|a| a.cover(640)).map(str::to_string);
        // Con el panel más estrecho que el de la referencia (1492), la portada se encoge (hasta
        // 160) y la columna de la derecha la sigue (`dx`).
        let side = (COVER_SIDE + width - REF_PANEL_W).clamp(MIN_COVER, COVER_SIDE);
        let dx = side - COVER_SIDE;
        let cover = Rect::from_min_size(at(COVER.0, COVER.1), vec2(side, side));
        self.cover_in(ui, cover_url.as_deref(), cover, COVER_RADIUS);

        // Título.
        let font = theme::semibold(TITLE_FONT);
        let title_w = TITLE_W.min(width - MARGIN - TITLE_INK_X - dx).max(120.0);
        let lines = wrap_words(&page.name, title_w, TITLE_MAX_LINES, |s| painter.layout_no_wrap(s.to_string(), font.clone(), INK.title).size().x);
        let mut lead = None;
        for (k, line) in lines.iter().enumerate() {
            let g = painter.layout_no_wrap(line.clone(), font.clone(), INK.title);
            // La primera línea fija dónde empieza la tinta; las demás van con el mismo origen.
            let l = *lead.get_or_insert(ink_left(&g));
            text_on_baseline(&painter, at(TITLE_INK_X + dx - l, TITLE_BASE + k as f32 * TITLE_PITCH), g, INK.title);
        }
        let dy = (lines.len().max(1) as f32 - TITLE_LINES_REF as f32) * TITLE_PITCH;

        // Datos: artista • álbum • año • duración • escuchas.
        self.track_meta(ui, &painter, page, at(COL_X + dx, META_BASE + dy), o.x + width - MARGIN);

        // Botones.
        self.track_buttons(ui, &painter, page, at(PLAY_C.0 + dx, PLAY_C.1 + dy));

        // Géneros.
        let mut y = CHIP_Y + dy;
        if !page.genres.is_empty() {
            let font = theme::semilight(CHIP_FONT);
            let max_x = width - MARGIN;
            let (mut x, mut row) = (CHIP_X + dx, 0usize);
            for g in page.genres.iter().take(6) {
                let gal = painter.layout_no_wrap(capitalize(g), font.clone(), INK.chip_text);
                let w = ink_right(&gal) - ink_left(&gal) + CHIP_PAD_L + CHIP_PAD_R;
                if x > CHIP_X + dx && x + w > max_x {
                    x = CHIP_X + dx;
                    row += 1;
                }
                let chip = Rect::from_min_size(at(x, y + row as f32 * (CHIP_H + CHIP_GAP)), vec2(w, CHIP_H));
                painter.rect_stroke(chip, CornerRadius::same((CHIP_H / 2.0).round() as u8), egui::Stroke::new(CHIP_STROKE, INK.chip), egui::StrokeKind::Middle);
                let l = ink_left(&gal);
                text_on_baseline(&painter, pos2(chip.min.x + CHIP_PAD_L - l, chip.min.y + CHIP_BASE), gal, INK.chip_text);
                x += w + CHIP_GAP;
            }
            y += (row + 1) as f32 * (CHIP_H + CHIP_GAP) - CHIP_GAP + AV_BELOW_CHIPS;
        }

        // Artistas con su foto y sus papeles.
        let mut bottom = COVER.1 + side;
        let mut missing = Vec::new();
        for (i, a) in page.artists.iter().enumerate() {
            let top = y + i as f32 * AV_PITCH;
            let avatar = Rect::from_min_size(at(AV_X + dx, top), vec2(AV_D, AV_D));
            bottom = bottom.max(top + AV_D);
            let img = a.cover(160).map(str::to_string).or_else(|| self.artists.get(&a.id).and_then(|pg| pg.artist.as_ref()).and_then(|ar| ar.cover(160)).map(str::to_string));
            match &img {
                Some(u) => self.cover_in(ui, Some(u), avatar, (AV_D / 2.0) as u8),
                None => {
                    painter.circle_filled(avatar.center(), AV_D / 2.0, Color32::from_white_alpha(20));
                    if !a.id.is_empty() {
                        missing.push(a.id.clone());
                    }
                }
            }
            let cy = avatar.center().y;
            let name = painter.layout_no_wrap(a.name.clone(), theme::regular(AV_FONT), INK.name);
            let roles: Vec<String> = page.roles_of(a).iter().map(|r| role_es(r)).collect();
            let role = painter.layout_no_wrap(roles.join(", "), theme::regular(AV_FONT), INK.role);
            let (ln, lr) = (ink_left(&name), ink_left(&role));
            let nrect = text_on_baseline(&painter, pos2(o.x + AV_TEXT_X + dx - ln, cy + AV_NAME_DY), name, INK.name);
            text_on_baseline(&painter, pos2(o.x + AV_TEXT_X + dx - lr, cy + AV_ROLE_DY), role, INK.role);
            let hit = ui.interact(avatar.union(nrect), ui.id().with(("track_artist", i)), Sense::click());
            if hit.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if hit.clicked() && !a.id.is_empty() {
                self.actions.push(Action::Go(Page::Artist(a.id.clone())));
            }
        }
        if !missing.is_empty() {
            self.request_artist_thumbs(missing);
        }

        // Pestañas y su línea (fijas arriba al bajar).
        let rule_nat = bottom + RULE_BELOW;
        let off = view.min.y - o.y;
        let pinned = off > rule_nat - BAR_H;
        self.track_pinned = pinned;
        let rule_y = if pinned { view.min.y + BAR_H } else { o.y + rule_nat };

        // Abierta desde la portada en otra pestaña que no es la letra: no hay a dónde saltar.
        if self.track_tab != 0 {
            self.track_jump = None;
        }
        // Contenido de la pestaña.
        let content_end = match self.track_tab {
            0 => self.track_lyrics(ui, page, o, rule_nat, rule_y, view, pinned),
            1 => self.track_credits(ui, page, o, rule_nat),
            _ => self.track_related(ui, page, o, rule_nat),
        };

        // La barra, encima de lo que pasa por debajo.
        if pinned {
            let bar = Rect::from_min_max(pos2(view.min.x, view.min.y), pos2(view.max.x, rule_y + RULE_H));
            let panel = self.track_panel.unwrap_or(view);
            self.track_backdrop(&painter, panel, bar, Some(page));
            ui.interact(bar, ui.id().with("track_bar"), Sense::click());
        }
        painter.rect_filled(Rect::from_min_max(pos2(o.x, rule_y), pos2(o.x + width, rule_y + RULE_H)), CornerRadius::ZERO, INK.rule);
        let mut x = TAB_X;
        for (k, label) in TABS.iter().enumerate() {
            let on = self.track_tab == k as u8;
            let color = if on { INK.tab_on } else { INK.tab_off };
            let g = painter.layout_no_wrap(t(*label).to_string(), theme::regular(TAB_FONT), color);
            let (l, r) = (ink_left(&g), ink_right(&g));
            let rect = text_on_baseline(&painter, pos2(o.x + x - l, rule_y - TAB_BASE_UP), g, color);
            let hit = ui.interact(rect.expand2(vec2(10.0, 14.0)), ui.id().with(("track_tab", k)), Sense::click());
            if hit.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if hit.clicked() {
                self.track_tab = k as u8;
            }
            if on {
                let u = Rect::from_min_max(pos2(o.x + x - UNDER_L, rule_y - UNDER_UP), pos2(o.x + x + (r - l) + UNDER_R, rule_y - UNDER_UP + UNDER_H));
                painter.rect_filled(u, CornerRadius::ZERO, GREEN);
            }
            x += (r - l) + TAB_GAP;
        }
        // Columna de iconos de la letra (también fija).
        if self.track_tab == 0 {
            self.track_lyric_icons(ui, &painter, o, rule_y, page);
        }

        ui.allocate_rect(Rect::from_min_size(o, vec2(width, content_end.max(view.height()))), Sense::hover());
    }

    /// Artista • álbum • año • duración • escuchas, desde (`start` = borde de la columna, línea
    /// base) y sin pasar de `right`: si no cabe, se recortan con «…» el álbum y, si aún hace falta,
    /// el artista.
    fn track_meta(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, page: &TrackPage, start: egui::Pos2, right: f32) {
        let base = start.y;
        let font = theme::semilight(META_FONT);
        let ink_w = |g: &egui::Galley| ink_right(g) - ink_left(g);
        // Lo que va tras un punto: la tinta 12,5 a cada lado.
        let dot = |x: f32| -> f32 {
            let c = x + META_DOT_GAP;
            painter.circle_filled(pos2(c, base + META_DOT_DY), META_DOT_R, INK.dot);
            c
        };
        let artist = page.artists.first();
        let album = page.album.as_ref();
        let mut tail: Vec<String> = Vec::new();
        if let Some(y) = album.map(|a| a.year().to_string()).filter(|y| !y.is_empty()) {
            tail.push(y);
        }
        tail.push(super::watchdog::mmss(page.duration_ms));
        if let Some(n) = page.playcount {
            tail.push(fmt_thousands(n));
        }
        let tail: Vec<std::sync::Arc<egui::Galley>> = tail.into_iter().map(|t| painter.layout_no_wrap(t, font.clone(), INK.meta)).collect();
        let tail_w: f32 = tail.iter().map(|g| 2.0 * META_DOT_GAP + ink_w(g)).sum();
        // Sitio para los nombres: lo que queda hasta `right` sin lo de detrás.
        let names_room = (right - start.x - META_ARTIST_ICON - META_ARTIST_TEXT - tail_w).max(60.0);
        let album_extra = META_DOT_GAP + META_DOT_ICON + META_ALBUM_TEXT;
        let mut ga = artist.map(|a| painter.layout_no_wrap(a.name.clone(), font.clone(), INK.strong));
        let mut gb = album.map(|al| painter.layout_no_wrap(al.name.clone(), font.clone(), INK.strong));
        let need = ga.as_ref().map_or(0.0, |g| ink_w(g)) + gb.as_ref().map_or(0.0, |g| album_extra + ink_w(g));
        if need > names_room {
            // Primero el álbum (hasta un tercio del sitio); luego el artista.
            let wa = ga.as_ref().map_or(0.0, |g| ink_w(g));
            if let (Some(al), Some(_)) = (album, &gb) {
                let max_b = (names_room - wa - album_extra).max(names_room / 3.0);
                gb = Some(galley_truncated(painter, &al.name, font.clone(), INK.strong, max_b));
            }
            let wb = gb.as_ref().map_or(0.0, |g| album_extra + ink_w(g));
            if let (Some(a), true) = (artist, wa + wb > names_room) {
                ga = Some(galley_truncated(painter, &a.name, font.clone(), INK.strong, (names_room - wb).max(40.0)));
            }
        }
        let mut x = start.x;
        // Artista.
        if let (Some(a), Some(g)) = (artist, ga) {
            let c = start.x + META_ARTIST_ICON;
            paint_mask(painter, "song-meta-artist", &sm::META_ARTIST, px(painter, pos2(c, base)), INK.icon);
            let (l, w) = (ink_left(&g), ink_w(&g));
            let tx = c + META_ARTIST_TEXT;
            let rect = text_on_baseline(painter, pos2(tx - l, base), g, INK.strong);
            self.meta_link(ui, rect, "track_meta_artist", (!a.id.is_empty()).then(|| Page::Artist(a.id.clone())));
            x = tx + w;
        }
        // Álbum.
        if let (Some(al), Some(g)) = (album, gb) {
            let c = if artist.is_some() { dot(x) + META_DOT_ICON } else { start.x + META_ARTIST_ICON };
            paint_mask(painter, "song-meta-album", &sm::META_ALBUM, px(painter, pos2(c, base)), INK.icon);
            let (l, w) = (ink_left(&g), ink_w(&g));
            let tx = c + META_ALBUM_TEXT;
            let rect = text_on_baseline(painter, pos2(tx - l, base), g, INK.strong);
            self.meta_link(ui, rect, "track_meta_album", al.id.clone().map(Page::Album));
            x = tx + w;
        }
        for g in tail {
            let c = dot(x);
            let (l, w) = (ink_left(&g), ink_w(&g));
            let tx = c + META_DOT_GAP;
            text_on_baseline(painter, pos2(tx - l, base), g, INK.meta);
            x = tx + w;
        }
    }

    /// Un texto de los datos que lleva a una página.
    fn meta_link(&mut self, ui: &mut egui::Ui, rect: Rect, id: &str, to: Option<Page>) {
        let Some(to) = to else { return };
        let r = ui.interact(rect, ui.id().with(id), Sense::click());
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            ui.painter().line_segment([pos2(rect.min.x, rect.max.y - 2.0), pos2(rect.max.x, rect.max.y - 2.0)], egui::Stroke::new(1.0, INK.strong));
        }
        if r.clicked() {
            self.actions.push(Action::Go(to));
        }
    }

    /// Play, me gusta, añadir a una playlist, a la cola, descargar, compartir y más.
    fn track_buttons(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, page: &TrackPage, play: egui::Pos2) {
        let now = self.player.now.as_ref().and_then(|n| n.id.clone());
        let current = now.as_deref() == Some(page.id.as_str());
        let playing = current && self.player.state == PlayState::Playing;
        // Play / pausa.
        let rect = Rect::from_center_size(play, vec2(2.0 * PLAY_R, 2.0 * PLAY_R));
        let r = ui.interact(rect, ui.id().with("track_play"), Sense::click()).on_hover_text(if playing { t("Pausar") } else { t("Reproducir") });
        let green = if r.hovered() { GREEN.lerp_to_gamma(Color32::WHITE, 0.15) } else { GREEN };
        painter.circle_filled(play, PLAY_R, green);
        if playing {
            for dx in [-4.25, 4.25] {
                painter.rect_filled(Rect::from_center_size(pos2(play.x + dx, play.y), vec2(4.0, 13.5)), CornerRadius::same(1), Color32::BLACK);
            }
        } else {
            paint_mask(painter, "song-play", &sm::PLAY, px(painter, play), Color32::BLACK);
        }
        if r.hovered() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        if r.clicked() {
            if current {
                self.play_pause();
            } else {
                let target = match page.album.as_ref().and_then(|a| a.uri.clone()) {
                    Some(uri) => PlayTarget::Context { uri, track_uri: Some(page.uri.clone()), index: None, shuffle: false },
                    None => PlayTarget::Tracks { uris: vec![page.uri.clone()], index: Some(0), shuffle: false, context: None },
                };
                self.actions.push(Action::Play(target));
            }
        }

        let liked = self.liked_set.contains(&page.id);
        let downloaded = self.downloaded.contains(&page.id);
        let buttons: [(&'static str, &LibMask, &str); 6] = [
            ("song-heart", &sm::HEART, if liked { t("Quitar de Me gusta") } else { t("Guardar en Me gusta") }),
            ("song-add", &sm::ADD, t("Añadir a una playlist")),
            ("song-queue", &sm::QUEUE, t("Añadir a la cola")),
            ("song-save", &sm::SAVE, if downloaded { t("Descargada") } else { t("Descargar") }),
            ("song-share", &sm::SHARE, t("Copiar el enlace de la canción")),
            ("song-more", &sm::MORE, t("Más opciones")),
        ];
        for (k, (name, mask, tip)) in buttons.into_iter().enumerate() {
            let c = pos2(play.x + BTN_PITCH * (k + 1) as f32, play.y);
            let rect = Rect::from_center_size(c, vec2(40.0, 40.0));
            let r = ui.interact(rect, ui.id().with(("track_btn", k)), Sense::click()).on_hover_text(tip);
            let on = (k == 0 && liked) || (k == 3 && downloaded) || (k == 5 && self.song_more.as_ref().is_some_and(|m| m.row.0 == "track_page"));
            let base = if on && k != 5 { GREEN } else if on { Color32::WHITE } else { INK.icon };
            let color = if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                if on { base } else { Color32::WHITE }
            } else {
                base
            };
            if k == 0 && liked {
                // Relleno: el corazón de las filas, del mismo tamaño que la máscara (22,4 × 19,4).
                super::icons::paint(painter, Rect::from_center_size(pos2(c.x, c.y + 0.6), vec2(27.0, 27.0)), GREEN, super::icons::Icon::HeartFilled);
            } else {
                paint_mask(painter, name, mask, px(painter, c), color);
            }
            if r.clicked() {
                match k {
                    0 => self.actions.push(Action::Like(page.id.clone(), !liked)),
                    1 => self.open_add_dialog(vec![page.uri.clone()]),
                    2 => {
                        self.actions.push(Action::AddToQueue(page.uri.clone()));
                        self.status(t("Añadida a la cola"));
                    }
                    3 if !downloaded => self.actions.push(Action::Download(vec![page.id.clone()])),
                    4 => self.actions.push(Action::CopyText(uri_to_link(&page.uri), t("Enlace"))),
                    5 => self.toggle_song_menu(SongMenu {
                        track: track_of(page),
                        album_id: page.album.as_ref().and_then(|a| a.id.clone()),
                        remove_from: None,
                        row: ("track_page".to_string(), 0),
                        anchor: Anchor::Dots(rect),
                        sub: None,
                    }),
                    _ => {}
                }
            }
        }
    }

    /// La columna de iconos de la letra: sincronizar y tres que aún no hacen nada.
    fn track_lyric_icons(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, o: egui::Pos2, rule_y: f32, page: &TrackPage) {
        let icons: [(&'static str, &LibMask, &str); 4] = [
            ("song-lyr-sync", &sm::LYR_SYNC, ""),
            ("song-lyr-translate", &sm::LYR_TRANSLATE, t("Pronunciación y traducción")),
            ("song-lyr-comment", &sm::LYR_COMMENT, ""),
            ("song-lyr-size", &sm::LYR_SIZE, t("Tamaño de la letra (pulsa para el normal)")),
        ];
        let on = self.settings.lyrics_sync;
        let current = self.player.now.as_ref().and_then(|n| n.id.as_deref()) == Some(page.id.as_str());
        // Siguiendo de verdad: encendida, bajada hasta la letra y sin haber movido la rueda.
        let now = ui.input(|i| i.time);
        let following = on && self.track_pinned && now >= self.track_scroll.paused_until;
        for (k, (name, mask, tip)) in icons.into_iter().enumerate() {
            let c = pos2(o.x + LYR_ICON_X, rule_y + LYR_ICON_DY + k as f32 * LYR_ICON_PITCH);
            let tip = match k {
                0 => match (on, following || !current) {
                    (true, true) => t("La letra sigue a la canción (pulsa para moverte libremente)"),
                    (true, false) => t("Ir a lo que suena"),
                    (false, _) => t("Seguir la canción"),
                },
                2 if self.track_notes => t("Ocultar las explicaciones de Genius"),
                2 => t("Explicaciones de Genius"),
                _ => tip,
            };
            let r = ui.interact(Rect::from_center_size(c, vec2(40.0, 40.0)), ui.id().with(("track_lyr_icon", k)), Sense::click()).on_hover_text(tip);
            let active = (k == 0 && on) || (k == 1 && (self.settings.lyrics_pron || self.settings.lyrics_trans)) || (k == 2 && self.track_notes);
            let base = if active { GREEN } else { INK.icon };
            let color = if r.hovered() {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                base.lerp_to_gamma(Color32::WHITE, 0.3)
            } else {
                base
            };
            paint_mask(painter, name, mask, px(painter, c), color);
            if active {
                painter.circle_filled(pos2(c.x + 0.7, c.y + ICON_DOT_DY), ICON_DOT_R, color);
            }
            if k == 1 {
                if r.clicked() {
                    self.track_tr_menu = !self.track_tr_menu;
                }
                if self.track_tr_menu {
                    self.lyrics_tr_menu(ui.ctx(), r.rect, &page.id);
                }
            }
            if k == 2 && r.clicked() {
                self.track_notes = !self.track_notes;
                self.track_note_pick = None;
                ui.ctx().request_repaint();
                // Si la última vez falló, se vuelve a intentar.
                if self.track_notes && self.genius_failed.remove(&page.id) {
                    self.requested.remove(&format!("genius:{}", page.id));
                }
            }
            if k == 0 && r.clicked() {
                // Encendida pero sin seguir (arriba, en la ficha, o tras mover la rueda): el
                // clic baja hasta lo que suena en vez de apagarla. Si ya la sigue, la apaga.
                let turn = !on || following || !current;
                if turn {
                    self.settings.lyrics_sync = !on;
                    self.draft.lyrics_sync = !on;
                    if !self.ephemeral {
                        self.settings.save(&self.paths);
                    }
                }
                self.track_scroll.paused_until = 0.0;
                self.track_follow_now = current && (!on || !turn);
            }
            if k == 3 {
                if r.clicked() {
                    self.set_lyrics_size(crate::config::LYRICS_SIZE_DEFAULT, true);
                }
                self.lyrics_size_slider(ui, painter, o, c.y);
            }
        }
    }

    /// Menú del botón de traducir (a la derecha de `button`): «Pronunciación» y «Traducción», cada
    /// una con su interruptor y, debajo, qué hay (o por qué no). Cristal como el de «Agrupar».
    fn lyrics_tr_menu(&mut self, ctx: &egui::Context, button: Rect, id: &str) {
        let p = theme::palette(ctx);
        let dark = p.dark;
        let rect = Rect::from_min_size(pos2((button.max.x + 6.0).round(), (button.min.y - 4.0).round()), vec2(TR_MENU_W, TR_ROW_H * 2.0 + TR_PAD * 2.0));
        let text_on = if dark { Color32::from_gray(232) } else { p.text };
        let text_sub = if dark { Color32::from_gray(140) } else { p.faint };
        let extra = self.lyrics_extra.get(id).filter(|x| x.tl == crate::i18n::current()).cloned();
        let lang = crate::i18n::languages().into_iter().find(|(c, _)| c == crate::i18n::current()).map(|(_, n)| n).unwrap_or_default();
        let (pron, trans) = (self.settings.lyrics_pron, self.settings.lyrics_trans);
        let pron_sub = match (&extra, pron) {
            (_, false) => t("Cómo se lee la letra, debajo de cada verso").to_string(),
            (None, true) => t("Buscando…").to_string(),
            (Some(x), true) if !x.has_pron() => t("No hay para esta letra").to_string(),
            (Some(x), true) if x.pron_apple => t("De Apple Music").to_string(),
            (Some(_), true) => t("Calculada en Nanofy").to_string(),
        };
        let trans_sub = match (&extra, trans) {
            (_, false) => crate::tr!("{}, debajo de cada verso", lang),
            (Some(x), true) if x.trans_done && x.has_trans() => format!("{lang} · {}", x.trans_by),
            (Some(x), true) if x.trans_done && x.trans_note == crate::lyrics_extra::SAME => t("La letra ya está en tu idioma").to_string(),
            (Some(x), true) if x.trans_done && x.trans_note == crate::lyrics_extra::QUOTA => t("Se acabó el cupo diario de traducciones gratuitas").to_string(),
            (Some(x), true) if x.trans_done && !x.trans_note.is_empty() => t("No se pudo traducir: sin conexión con el traductor").to_string(),
            (Some(x), true) if x.trans_done => t("No hay traducción para esta letra").to_string(),
            (_, true) => t("Traduciendo…").to_string(),
        };
        let mut flip: Option<usize> = None;
        egui::Area::new(egui::Id::new("track_tr_menu"))
            .order(egui::Order::Foreground)
            .fixed_pos(rect.min)
            .show(ctx, |ui| {
                ui.allocate_rect(rect, Sense::click());
                let painter = ui.painter().clone();
                if dark {
                    painter.add(egui::Shape::Callback(egui::epaint::PaintCallback {
                        rect,
                        callback: std::sync::Arc::new(crate::raster::BackdropBlur { sigma: 56.0, corner: 9.0 }),
                    }));
                }
                let glass = if dark { Color32::from_rgba_unmultiplied(34, 34, 34, 214) } else { Color32::from_rgba_unmultiplied(250, 250, 250, 240) };
                painter.rect_filled(rect, CornerRadius::same(9), glass);
                for (k, (title, sub, on)) in [(t("Pronunciación"), pron_sub.as_str(), pron), (t("Traducción"), trans_sub.as_str(), trans)].into_iter().enumerate() {
                    let row = Rect::from_min_size(pos2(rect.min.x + TR_PAD, rect.min.y + TR_PAD + TR_ROW_H * k as f32), vec2(TR_MENU_W - TR_PAD * 2.0, TR_ROW_H));
                    let r = ui.interact(row, egui::Id::new(("track_tr_row", k)), Sense::click());
                    if r.hovered() {
                        painter.rect_filled(row, CornerRadius::same(6), if dark { Color32::from_white_alpha(10) } else { p.hover });
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    let g = painter.layout_no_wrap(title.to_string(), theme::semibold(15.0), text_on);
                    text_on_baseline(&painter, pos2(row.min.x + 12.0 - ink_left(&g), row.min.y + 24.0), g, text_on);
                    let g = galley_truncated(&painter, sub, theme::regular(12.5), text_sub, row.width() - 80.0);
                    text_on_baseline(&painter, pos2(row.min.x + 12.0 - ink_left(&g), row.min.y + 43.0), g, text_sub);
                    // Interruptor.
                    let track = Rect::from_center_size(pos2(row.max.x - 30.0, row.center().y), vec2(36.0, 20.0));
                    painter.rect_filled(track, CornerRadius::same(10), if on { GREEN } else if dark { Color32::from_gray(70) } else { p.card2 });
                    let kt = ui.ctx().animate_bool_with_time(egui::Id::new(("track_tr_knob", k)), on, 0.12);
                    painter.circle_filled(pos2(track.min.x + 10.0 + 16.0 * kt, track.center().y), 7.0, Color32::WHITE);
                    if r.clicked() {
                        flip = Some(k);
                    }
                }
            });
        match flip {
            Some(0) => self.settings.lyrics_pron = !pron,
            Some(_) => self.settings.lyrics_trans = !trans,
            None => {}
        }
        if flip.is_some() {
            self.draft.lyrics_pron = self.settings.lyrics_pron;
            self.draft.lyrics_trans = self.settings.lyrics_trans;
            if !self.ephemeral {
                self.settings.save(&self.paths);
            }
        }
        let outside = ctx.input(|i| i.pointer.any_pressed() && i.pointer.interact_pos().is_some_and(|q| !rect.contains(q) && !button.contains(q)));
        if outside || ctx.input(|i| i.key_pressed(egui::Key::Escape)) {
            self.track_tr_menu = false;
        }
    }

    /// Pronunciación y traducción de la letra de la página, si están encendidas: de la memoria,
    /// del disco o pidiéndolas (la traducción solo si está encendida: gasta el cupo de MyMemory).
    fn track_extra(&mut self, page: &TrackPage, lyrics: &Lyrics) -> Option<std::sync::Arc<crate::lyrics_extra::LyricsExtra>> {
        let (pron, trans) = (self.settings.lyrics_pron, self.settings.lyrics_trans);
        if !pron && !trans {
            return None;
        }
        let tl = crate::i18n::current();
        let lines: Vec<&str> = lyrics.lines.iter().map(|l| l.words.trim()).collect();
        let key = crate::lyrics_extra::lines_key(&lines, tl);
        let fresh = |x: &crate::lyrics_extra::LyricsExtra| x.key == key && x.tl == tl;
        if !self.lyrics_extra.get(&page.id).is_some_and(|x| fresh(x)) {
            if let Some(x) = self.lyrics_extra_from_disk(&page.id, tl).filter(|x| fresh(x)) {
                self.lyrics_extra.insert(page.id.clone(), std::sync::Arc::new(x));
            }
        }
        let have = self.lyrics_extra.get(&page.id).filter(|x| fresh(x)).cloned();
        if have.is_none() || (trans && !have.as_ref().is_some_and(|x| x.trans_done)) {
            let artist = page.artists.iter().map(|a| a.name.as_str()).collect::<Vec<_>>().join(", ");
            let album = page.album.as_ref().map(|a| a.name.clone()).unwrap_or_default();
            self.request_once(
                &format!("lyrx:{}:{key}:{trans}", page.id),
                Req::LyricsExtra { id: page.id.clone(), name: page.name.clone(), artist, album, duration_ms: page.duration_ms, lines: lines.iter().map(|l| l.to_string()).collect(), tl: tl.to_string(), translate: trans },
            );
        }
        have
    }

    /// El deslizador del tamaño de la letra, a la derecha de «Aa» (centrado en `y`): se pulsa o
    /// se arrastra; se guarda al soltar.
    fn lyrics_size_slider(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, o: egui::Pos2, y: f32) {
        let (l, r) = (o.x + SIZE_KNOB_L, o.x + SIZE_KNOB_R);
        let hit = Rect::from_min_max(pos2(o.x + SIZE_TRACK_L - 4.0, y - 12.0), pos2(r + SIZE_KNOB_RADIUS + 2.0, y + 12.0));
        let resp = ui.interact(hit, ui.id().with("track_lyr_size"), Sense::click_and_drag()).on_hover_text(t("Tamaño de la letra"));
        if resp.hovered() || resp.dragged() {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
        }
        let done = resp.clicked() || resp.drag_stopped();
        let f = match resp.interact_pointer_pos() {
            Some(p) if done || resp.dragged() => ((p.x - l) / (r - l)).clamp(0.0, 1.0),
            _ => self.settings.lyrics_size,
        };
        self.set_lyrics_size(f, done);
        let f = self.settings.lyrics_size;
        let track = Rect::from_min_max(pos2(o.x + SIZE_TRACK_L, y - SIZE_TRACK_H / 2.0), pos2(r, y + SIZE_TRACK_H / 2.0));
        painter.rect_filled(track, CornerRadius::same(2), SIZE_TRACK);
        let knob = if resp.hovered() || resp.dragged() { SIZE_KNOB.lerp_to_gamma(Color32::WHITE, 0.3) } else { SIZE_KNOB };
        painter.circle_filled(pos2(l + f * (r - l), y), SIZE_KNOB_RADIUS, knob);
    }

    /// Cambia el tamaño de la letra (y lo guarda si `save`).
    pub(super) fn set_lyrics_size(&mut self, f: f32, save: bool) {
        let f = crate::config::clamp_lyrics_size(f);
        if f != self.settings.lyrics_size {
            self.settings.lyrics_size = f;
            self.draft.lyrics_size = f;
        }
        if save && !self.ephemeral {
            self.settings.save(&self.paths);
        }
    }

    /// La letra, desde la línea de las pestañas (`rule_nat`, desde arriba de la página). Devuelve
    /// dónde acaba (desde arriba de la página).
    #[allow(clippy::too_many_arguments)]
    fn track_lyrics(&mut self, ui: &mut egui::Ui, page: &TrackPage, o: egui::Pos2, rule_nat: f32, rule_y: f32, view: Rect, pinned: bool) -> f32 {
        let painter = ui.painter().clone();
        // Con el panel más estrecho, la letra empieza proporcionalmente más a la izquierda.
        let line_x = (ui.max_rect().width() * LINE_X / REF_PANEL_W).clamp(120.0, LINE_X);
        let id = page.id.clone();
        let now_id = self.player.now.as_ref().and_then(|n| n.id.clone());
        let current = now_id.as_deref() == Some(id.as_str());
        let (lyrics, loading) = if current {
            self.ensure_lyrics();
            (self.lyrics.clone().filter(|l| l.track_id == id), self.lyrics_loading)
        } else {
            match self.lyrics_cache.get(&id).cloned() {
                Some(l) => (l, false),
                None => {
                    let due = self.track_lyrics_asked.as_ref().is_none_or(|(k, t)| *k != id || t.elapsed() > Duration::from_secs(12));
                    if due {
                        self.track_lyrics_asked = Some((id.clone(), std::time::Instant::now()));
                        match self.lyrics_from_disk(&id) {
                            Some(l) => {
                                self.lyrics_cache.insert(id.clone(), Some(l.clone()));
                            }
                            None => self.api.send(Req::LyricsPrefetch { id: id.clone() }),
                        }
                    }
                    (self.lyrics_cache.get(&id).cloned().flatten(), !self.lyrics_cache.contains_key(&id))
                }
            }
        };
        let note = |text: &str| {
            let g = painter.layout_no_wrap(text.to_string(), theme::regular(17.0), INK.note);
            let l = ink_left(&g);
            text_on_baseline(&painter, pos2(o.x + line_x - l, o.y + rule_nat + LINE_FIRST), g, INK.note);
        };
        let Some(lyrics) = lyrics else {
            note(if loading { t("Buscando la letra…") } else { t("Esta canción no tiene letra disponible.") });
            return rule_nat + LINE_FIRST + 60.0;
        };
        if current {
            self.prefetch_next_lyrics();
        }
        let synced = lyrics.synced();
        let pos = self.player.position();
        let cur_line = if current { lyrics.current_line(pos) } else { None };
        let follow = self.settings.lyrics_sync && synced && current;
        let playing = current && self.player.state == PlayState::Playing;

        // Explicaciones de Genius: la tarjeta va a la derecha y la letra parte antes de llegar.
        let width = ui.max_rect().width();
        let notes = self.track_notes_state(page, &lyrics);
        let card_w = CARD_W.min((width * CARD_W / REF_PANEL_W).max(260.0));
        let card_right = o.x + width - (CARD_RIGHT * width / REF_PANEL_W).clamp(MARGIN, CARD_RIGHT);
        let card_left = card_right - card_w;

        // Maqueta (desde la línea).
        let wrap = match notes {
            Notes::Off => (o.x + width - MARGIN) - (o.x + line_x),
            _ => (card_left - CARD_GAP - (o.x + line_x)).max(160.0),
        };
        let size = lyric_size(self.settings.lyrics_size);
        let font = theme::semibold(size.font);
        // Pronunciación y traducción (botón de traducir), si están encendidas y ya llegaron.
        let lx = self.track_extra(page, &lyrics).filter(|x| x.pron.len() == lyrics.lines.len());
        let show_pron = self.settings.lyrics_pron;
        let show_trans = self.settings.lyrics_trans;
        let mut rows: Vec<(f32, Option<std::sync::Arc<egui::Galley>>)> = Vec::with_capacity(lyrics.lines.len());
        let mut subs: Vec<LineSub> = Vec::with_capacity(lyrics.lines.len());
        let mut y = size.first;
        for (i, line) in lyrics.lines.iter().enumerate() {
            let words = line.words.trim();
            if words.is_empty() {
                rows.push((y, None));
                subs.push(LineSub::default());
                y += size.blank;
                continue;
            }
            let pron = lx.as_deref().filter(|_| show_pron).map(|x| (x.pron[i].as_str(), x.units[i].as_deref())).filter(|(p, _)| !p.is_empty());
            let trans = lx.as_deref().filter(|_| show_trans).map(|x| x.trans[i].as_str()).filter(|t| !t.is_empty());
            let (g, sub) = layout_line(&painter, words, &font, wrap, size.font / LINE_FONT, pron, trans);
            let extra = match (g.rows.first(), g.rows.last()) {
                (Some(a), Some(b)) => b.pos.y - a.pos.y,
                _ => 0.0,
            };
            rows.push((y, Some(g)));
            y += size.pitch + extra + sub.below;
            subs.push(sub);
        }
        let belows: Vec<f32> = subs.iter().map(|s| s.below).collect();
        let end = rule_nat + y + 40.0;

        // Seguir la canción: solo con la letra fija arriba (se bajó hasta ella) o recién encendida.
        let now = ui.input(|i| i.time);
        let wheel = ui.rect_contains_pointer(view) && ui.input(|i| i.smooth_scroll_delta.y != 0.0);
        if wheel && !self.track_follow_now {
            self.track_scroll.paused_until = now + FOLLOW_PAUSE;
            self.track_scroll.anim = None;
        }
        let off = view.min.y - o.y;
        // Recién abierta desde la portada: de golpe al renglón que suena (con la letra ya aquí).
        if self.track_jump.as_deref() == Some(id.as_str()) {
            self.track_jump = None;
            if follow {
                let target = follow_target(cur_line.map(|i| rows[i].0), rule_nat, end, view.height());
                self.track_scroll.set = Some(target);
                self.track_scroll.anim = None;
                self.track_scroll.paused_until = 0.0;
                self.track_follow_now = false;
                ui.ctx().request_repaint();
                return end;
            }
        }
        let engaged = follow && (pinned || self.track_follow_now) && now >= self.track_scroll.paused_until;
        if engaged {
            let target = follow_target(cur_line.map(|i| rows[i].0), rule_nat, end, view.height());
            match self.track_scroll.anim {
                Some((_, to, _)) if (to - target).abs() < 0.5 => {}
                _ if (off - target).abs() < 0.5 => {
                    self.track_scroll.anim = None;
                    self.track_follow_now = false;
                }
                _ => self.track_scroll.anim = Some((off, target, now)),
            }
            if let Some((from, to, t0)) = self.track_scroll.anim {
                let (v, done) = scroll_step(from, to, now - t0);
                self.track_scroll.set = Some(v);
                if done {
                    self.track_scroll.anim = None;
                    self.track_follow_now = false;
                } else {
                    ui.ctx().request_repaint();
                    ui.ctx().data_mut(|d| d.insert_temp(egui::Id::new(crate::shell::ANIM_UNTIL_KEY), now + 0.1));
                }
            }
        } else {
            self.track_scroll.anim = None;
            if !follow {
                self.track_follow_now = false;
            }
        }
        let _ = rule_y;

        // Renglones.
        let clip = Rect::from_min_max(pos2(view.min.x, view.min.y), view.max);
        let mut seek_to = None;
        // Cada renglón, en qué tramo de Genius cae; el tramo elegido (el pulsado, el de lo que
        // suena o el primero) y el que tiene el puntero encima.
        let (spans, sel) = match &notes {
            Notes::Ready(_, spans) if !spans.is_empty() => {
                let picked = self.track_note_pick.as_ref().filter(|(pid, k)| *pid == id && *k < spans.len()).map(|(_, k)| *k);
                let playing_span = if follow { cur_line.and_then(|c| spans.iter().rposition(|s| s.first <= c)) } else { None };
                (spans.clone(), picked.or(playing_span).or(Some(0)))
            }
            _ => (Vec::new(), None),
        };
        let span_of = |i: usize| spans.iter().position(|s| s.first <= i && i <= s.last);
        let line_area = |i: usize| -> Option<Rect> {
            let g = rows[i].1.as_ref()?;
            let base = o.y + rule_nat + rows[i].0;
            let lead = ink_left(g);
            let min = pos2((o.x + line_x - lead).round(), (base - first_base(g)).round());
            Some(Rect::from_min_size(min, g.size() + vec2(0.0, belows[i])))
        };
        let pointer = ui.input(|i| i.pointer.hover_pos()).filter(|p| clip.contains(*p));
        let hovered_span = pointer.and_then(|p| (0..rows.len()).find(|&i| line_area(i).is_some_and(|a| a.expand2(vec2(HL_PAD_L, 8.0)).contains(p)))).and_then(span_of);
        for (k, fill) in [(sel, HL_FILL), (hovered_span.filter(|h| Some(*h) != sel), HL_HOVER)] {
            if let Some(span) = k.map(|k| spans[k]) {
                for (r, corners) in highlight_rects(&rows, &belows, span.first, span.last, o, rule_nat, line_x, size) {
                    painter.rect_filled(r, corners, fill);
                }
            }
        }
        for (i, (base, g)) in rows.iter().enumerate() {
            let Some(g) = g else { continue };
            let base = o.y + rule_nat + base;
            let lead = ink_left(g);
            let min = pos2((o.x + line_x - lead).round(), (base - first_base(g)).round());
            let area = Rect::from_min_size(min, g.size() + vec2(0.0, subs[i].below));
            if area.max.y < clip.min.y || area.min.y > clip.max.y {
                continue;
            }
            let line_end = |i: usize| {
                let l = &lyrics.lines[i];
                l.end_ms.or_else(|| lyrics.lines.get(i + 1).map(|n| n.start_ms)).unwrap_or(page.duration_ms)
            };
            let sung = (follow && cur_line == Some(i)).then(|| sung_chars(&lyrics.lines[i], pos, line_end(i)));
            let past = !follow || cur_line.is_some_and(|c| i < c) || matches!(sung, Some(None));
            let in_span = span_of(i);
            let hit = (in_span.is_some() || (synced && current)).then(|| ui.interact(area.expand2(vec2(4.0, 6.0)), ui.id().with(("track_line", i)), Sense::click()));
            let hovered = hit.as_ref().is_some_and(|r| r.hovered());
            if hovered {
                ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            }
            if past {
                painter.galley_with_override_text_color(min, g.clone(), INK.sung);
            } else {
                let ahead = if hovered { INK.ahead.gamma_multiply(1.8) } else { INK.ahead };
                painter.galley_with_override_text_color(min, g.clone(), ahead);
                if let Some(Some(chars)) = sung {
                    for (k, x) in sung_rows(g, chars) {
                        let rr = g.rows[k].rect().translate(min.to_vec2());
                        let c = Rect::from_min_max(pos2(rr.min.x - 3.0, rr.min.y - 2.0), pos2(min.x + x, rr.max.y + 6.0)).intersect(clip);
                        painter.with_clip_rect(c).galley_with_override_text_color(min, g.clone(), INK.sung);
                    }
                }
            }
            // Pronunciación palabra a palabra: cada palabra se ilumina con lo cantado de la suya.
            let ahead = if hovered { INK.ahead.gamma_multiply(1.8) } else { INK.ahead };
            let partial = match sung {
                Some(Some(c)) => Some(c),
                _ => None,
            };
            for (rg, off, a, b) in &subs[i].words {
                let at = min + *off;
                let f = if past { 1.0 } else { partial.map_or(0.0, |c| ((c - a) / (b - a).max(1.0)).clamp(0.0, 1.0)) };
                if f < 1.0 {
                    painter.galley_with_override_text_color(at, rg.clone(), ahead);
                }
                if f > 0.0 {
                    let right = if f >= 1.0 { at.x + rg.size().x + 3.0 } else { at.x + f * rg.size().x };
                    let c = Rect::from_min_max(pos2(at.x - 3.0, at.y - 2.0), pos2(right, at.y + rg.size().y + 4.0)).intersect(clip);
                    painter.with_clip_rect(c).galley_with_override_text_color(at, rg.clone(), INK.sung);
                }
            }
            // En bloque (la pronunciación entera, la traducción): encendido el verso que suena.
            let lit = past || (follow && cur_line == Some(i));
            for (bg, off, is_trans) in &subs[i].blocks {
                let color = match (lit, is_trans) {
                    (true, true) => INK.sung.gamma_multiply(0.72),
                    (true, false) => INK.sung,
                    (false, _) => ahead,
                };
                painter.galley_with_override_text_color(min + *off, bg.clone(), color);
            }
            if hit.is_some_and(|r| r.clicked()) {
                // Con las explicaciones, el primer clic en un verso explicado lo elige (se ve su
                // explicación); otro clic en el que ya se ve, o en uno sin explicación, salta a
                // ese renglón. Al saltar siguiendo la canción, la tarjeta vuelve a ir con lo que
                // suena. (Se dibuja en el fotograma siguiente: este ya pintó resaltado y tarjeta.)
                match in_span {
                    Some(k) if sel != Some(k) => {
                        self.track_note_pick = Some((id.clone(), k));
                        ui.ctx().request_repaint();
                    }
                    _ if synced && current => {
                        seek_to = Some(lyrics.lines[i].start_ms);
                        if in_span.is_some() && follow {
                            self.track_note_pick = None;
                        }
                    }
                    _ => {}
                }
            }
        }
        // La tarjeta, junto al verso elegido (o junto al primer renglón mientras no hay tramo).
        let first_line = rows.iter().position(|r| r.1.is_some()).unwrap_or(0);
        let top_line = sel.map(|k| spans[k].first).unwrap_or(first_line);
        let card_top = o.y + rule_nat + rows.get(top_line).map_or(size.first, |r| r.0) - size.up + CARD_TOP_DY;
        let card = match &notes {
            Notes::Off => None,
            Notes::Loading => Some((t("Buscando en Genius…").to_string(), None)),
            Notes::Failed => Some((t("No se pudo consultar Genius.").to_string(), None)),
            Notes::Missing => Some((t("Genius no tiene explicaciones de esta canción.").to_string(), None)),
            Notes::Ready(song, _) => match sel {
                Some(k) => {
                    let n = &song.notes[spans[k].note];
                    Some((n.body.clone(), Some(n.url.clone())))
                }
                None => Some((t("Genius no tiene explicaciones de los versos de esta letra.").to_string(), Some(song.url.clone()))),
            },
        };
        if let Some((body, link)) = card {
            self.genius_card(ui, &painter, Rect::from_min_max(pos2(card_left, card_top), pos2(card_right, card_top)), &body, link, clip);
        }
        if let Some(ms) = seek_to {
            self.seek(ms);
            self.track_scroll.paused_until = 0.0;
        }
        if follow && playing {
            let by_syllable = cur_line.is_some_and(|c| !lyrics.lines[c].syllables.is_empty());
            let next = lyrics.lines.iter().map(|l| l.start_ms).find(|&t| t > pos);
            if by_syllable {
                ui.ctx().request_repaint_after(Duration::from_millis(50));
            } else if let Some(t) = next {
                ui.ctx().request_repaint_after(Duration::from_millis((t - pos) as u64 + 5));
            }
        }
        end
    }

    /// Lo que hay de Genius para la canción de la página, pidiéndolo si hace falta, con dónde va
    /// cada explicación en esta letra (se calcula una vez por canción y letra).
    fn track_notes_state(&mut self, page: &TrackPage, lyrics: &Lyrics) -> Notes {
        if !self.track_notes {
            return Notes::Off;
        }
        let id = page.id.clone();
        if self.genius_failed.contains(&id) {
            return Notes::Failed;
        }
        let Some(song) = self.genius.get(&id).cloned() else {
            let artist = page.artists.first().map(|a| a.name.clone()).unwrap_or_default();
            self.request_once(&format!("genius:{id}"), Req::Genius { id: id.clone(), name: page.name.clone(), artist });
            return Notes::Loading;
        };
        let Some(song) = song else { return Notes::Missing };
        let n = lyrics.lines.len();
        let fresh = matches!(&self.genius_spans, Some((sid, len, _)) if *sid == id && *len == n);
        if !fresh {
            let lines: Vec<&str> = lyrics.lines.iter().map(|l| l.words.as_str()).collect();
            let spans = crate::genius::match_notes(&lines, &song.notes);
            self.genius_spans = Some((id, n, spans));
        }
        let spans = self.genius_spans.as_ref().map(|s| s.2.clone()).unwrap_or_default();
        Notes::Ready(song, spans)
    }

    /// La tarjeta de Genius con la esquina de arriba en `at.min` y el borde derecho en `at.max.x`:
    /// «De Genius ↗» (pulsarla abre `link` en el navegador), la divisoria y `body`.
    fn genius_card(&mut self, ui: &mut egui::Ui, painter: &egui::Painter, at: Rect, body: &str, link: Option<String>, clip: Rect) {
        let (left, top, w) = (at.min.x, at.min.y, at.width());
        let painter = painter.with_clip_rect(clip);
        // Cabecera.
        let mut job = egui::text::LayoutJob::default();
        job.append(t("De "), 0.0, egui::TextFormat::simple(theme::semilight(CARD_HEAD_FONT), INK.tab_off));
        job.append("Genius", 0.0, egui::TextFormat::simple(theme::semilight(CARD_HEAD_FONT), INK.title));
        let g = painter.layout_job(job);
        let (l, r) = (ink_left(&g), ink_right(&g));
        let head_base = top + CARD_HEAD_BASE;
        let head = text_on_baseline(&painter, pos2(left + CARD_PAD - l, head_base), g, INK.title);
        let ax = left + CARD_PAD + (r - l) + CARD_ARROW_GAP;
        let hit = Rect::from_min_max(pos2(left, top), pos2(ax + 14.0, top + CARD_RULE));
        let resp = ui.interact(hit, ui.id().with("genius_link"), Sense::click());
        let hovered = link.is_some() && resp.hovered();
        let arrow = if hovered { Color32::WHITE } else { INK.icon };
        let corner = pos2(ax + 11.2, head_base - 9.2);
        let s = egui::Stroke::new(1.5, arrow);
        painter.line_segment([pos2(ax + 0.8, head_base + 0.4), corner], s);
        painter.add(egui::Shape::line(vec![pos2(corner.x - 7.5, corner.y), corner, pos2(corner.x, corner.y + 7.5)], s));
        if hovered {
            ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
            painter.line_segment([pos2(head.min.x, head.max.y - 2.0), pos2(head.max.x, head.max.y - 2.0)], egui::Stroke::new(1.0, INK.title));
        }
        let clicked = resp.clicked();
        if link.is_some() {
            resp.on_hover_text(t("Abrir en Genius"));
        }
        if let (Some(url), true) = (link, clicked) {
            self.actions.push(Action::OpenLink(url));
        }
        // Divisoria y explicación.
        let rule = top + CARD_RULE;
        painter.rect_filled(Rect::from_min_max(pos2(left, rule - CARD_STROKE / 2.0), pos2(left + w, rule + CARD_STROKE / 2.0)), CornerRadius::ZERO, CARD_LINE);
        let mut fmt = egui::TextFormat::simple(theme::semilight(CARD_BODY_FONT), INK.title);
        fmt.line_height = Some(CARD_PITCH);
        let mut job = egui::text::LayoutJob::single_section(body.to_string(), fmt);
        job.wrap.max_width = w - 2.0 * CARD_PAD;
        job.wrap.max_rows = CARD_MAX_ROWS;
        let g = painter.layout_job(job);
        let rows = g.rows.len().max(1) as f32;
        let first = rule + CARD_BODY_FIRST;
        let lb = ink_left(&g);
        text_on_baseline(&painter, pos2(left + CARD_PAD - lb, first), g, INK.title);
        let bottom = first + (rows - 1.0) * CARD_PITCH + CARD_BOTTOM;
        painter.rect_stroke(Rect::from_min_max(pos2(left, top), pos2(left + w, bottom)), CornerRadius::same(CARD_RADIUS), egui::Stroke::new(CARD_STROKE, CARD_LINE), egui::StrokeKind::Middle);
    }

    /// Créditos por grupos (Interpretada por, Escrita por, Producida por…).
    fn track_credits(&mut self, ui: &mut egui::Ui, page: &TrackPage, o: egui::Pos2, rule_nat: f32) -> f32 {
        let painter = ui.painter().clone();
        let mut y = rule_nat + 52.0;
        if page.credits.is_empty() {
            let g = painter.layout_no_wrap(t("Spotify no tiene créditos de esta canción.").to_string(), theme::regular(17.0), INK.note);
            text_on_baseline(&painter, pos2(o.x + TAB_X, o.y + y), g, INK.note);
            return y + 60.0;
        }
        for (gi, group) in page.credits.iter().enumerate() {
            let g = painter.layout_no_wrap(credit_group_es(&group.title), theme::semibold(19.0), INK.title);
            let l = ink_left(&g);
            text_on_baseline(&painter, pos2(o.x + TAB_X - l, o.y + y), g, INK.title);
            y += 44.0;
            for (pi, c) in group.people.iter().enumerate() {
                let name = painter.layout_no_wrap(c.name.clone(), theme::regular(AV_FONT), INK.name);
                let roles: Vec<String> = c.roles.iter().map(|r| role_es(r)).collect();
                let role = painter.layout_no_wrap(roles.join(", "), theme::regular(AV_FONT), INK.role);
                let (ln, lr) = (ink_left(&name), ink_left(&role));
                let rect = text_on_baseline(&painter, pos2(o.x + TAB_X - ln, o.y + y), name, INK.name);
                text_on_baseline(&painter, pos2(o.x + TAB_X - lr, o.y + y + 32.0), role, INK.role);
                if let Some(aid) = &c.id {
                    let r = ui.interact(rect, ui.id().with(("track_credit", gi, pi)), Sense::click());
                    if r.hovered() {
                        ui.ctx().set_cursor_icon(egui::CursorIcon::PointingHand);
                    }
                    if r.clicked() {
                        self.actions.push(Action::Go(Page::Artist(aid.clone())));
                    }
                }
                y += 72.0;
            }
            y += 20.0;
        }
        y + 20.0
    }

    /// «Más como esta»: las recomendadas a partir de la canción, como la tabla de una playlist.
    fn track_related(&mut self, ui: &mut egui::Ui, page: &TrackPage, o: egui::Pos2, rule_nat: f32) -> f32 {
        let top = rule_nat + 24.0;
        if page.related.is_empty() {
            let g = ui.painter().layout_no_wrap(t("Spotify no tiene recomendaciones para esta canción.").to_string(), theme::regular(17.0), INK.note);
            text_on_baseline(ui.painter(), pos2(o.x + TAB_X, o.y + top + 28.0), g, INK.note);
            return top + 80.0;
        }
        let rect = Rect::from_min_max(pos2(o.x + MARGIN, o.y + top), pos2(o.x + ui.max_rect().width() - MARGIN, o.y + top + 100_000.0));
        let mut c = child_in(ui, rect, egui::Layout::top_down(egui::Align::Min));
        c.spacing_mut().item_spacing = vec2(0.0, 0.0);
        let key = format!("track_related:{}", page.id);
        self.track_rows(
            &mut c,
            &key,
            &page.related,
            RowOpts {
                show_cover: true,
                // Las recomendadas no traen el nombre del álbum.
                show_album: false,
                numbered: true,
                header: true,
                source: Source::Tracks,
                editable_playlist: None,
                selectable: true,
                select: false,
                cols_w: None,
                big: false,
            },
        );
        top + c.min_rect().height() + 24.0
    }
}

/// Rectángulos del resaltado de los renglones `first..=last` (uno por renglón con letra; un
/// renglón vacío parte el resaltado), con las esquinas redondeadas solo donde la forma tiene una
/// esquina hacia fuera: arriba y abajo del todo, y a la derecha donde un renglón es más ancho que
/// el de al lado (la esquina interior del escalón queda recta).
#[allow(clippy::too_many_arguments)]
fn highlight_rects(rows: &[(f32, Option<std::sync::Arc<egui::Galley>>)], belows: &[f32], first: usize, last: usize, o: egui::Pos2, rule: f32, line_x: f32, size: LyricSize) -> Vec<(Rect, CornerRadius)> {
    let mut boxes: Vec<Option<Rect>> = Vec::new();
    for (k, (base, g)) in rows.iter().enumerate().take(last + 1).skip(first) {
        boxes.push(g.as_ref().map(|g| {
            let base = o.y + rule + base;
            let last_base = base
                + belows.get(k).copied().unwrap_or(0.0)
                + match (g.rows.first(), g.rows.last()) {
                    (Some(a), Some(b)) => b.pos.y - a.pos.y,
                    _ => 0.0,
                };
            let w = if g.rows.len() == 1 { ink_right(g) - ink_left(g) } else { g.size().x - ink_left(g) };
            Rect::from_min_max(pos2(o.x + line_x - HL_PAD_L, base - size.up), pos2(o.x + line_x + w + HL_PAD_R, last_base + size.down))
        }));
    }
    let mut out = Vec::new();
    for (k, b) in boxes.iter().enumerate() {
        let Some(b) = b else { continue };
        let prev = k.checked_sub(1).and_then(|p| boxes[p]);
        let next = boxes.get(k + 1).copied().flatten();
        let r = HL_RADIUS;
        let corners = CornerRadius {
            nw: if prev.is_none() { r } else { 0 },
            sw: if next.is_none() { r } else { 0 },
            ne: if prev.is_none_or(|p| b.max.x > p.max.x + 0.5) { r } else { 0 },
            se: if next.is_none_or(|n| b.max.x > n.max.x + 0.5) { r } else { 0 },
        };
        out.push((*b, corners));
    }
    out
}

/// Desplazamiento que deja el renglón que suena (`line`: su línea base desde la línea de las
/// pestañas; `None` antes del primero) a `FOLLOW_AT` de la letra a la vista, con las pestañas
/// fijas arriba. `rule`: la línea de las pestañas y `end`: dónde acaba la página, desde arriba;
/// `view_h`: el alto a la vista. Nunca pasa del final de la página (lo que mide más los 24 que
/// deja debajo el área de desplazamiento): pedir más hacía que egui lo devolviera al tope en
/// cada fotograma y, con los últimos renglones, la página bajaba y subía sin parar.
fn follow_target(line: Option<f32>, rule: f32, end: f32, view_h: f32) -> f32 {
    let pin_at = rule - BAR_H;
    let anchor = BAR_H + (FOLLOW_AT * (view_h - BAR_H)).max(LINE_FIRST);
    let max_off = (end.max(view_h) + PAGE_TAIL - view_h).max(0.0);
    line.map(|l| rule + l - anchor).unwrap_or(pin_at).max(pin_at + 1.0).min(max_off)
}

/// Las pestañas que enseñan la página de `old` pasan a la de `new`, en el mismo paso del
/// historial. Devuelve si alguna lo hacía.
fn follow_in_tabs(tabs: &mut [super::Tab], old: &str, new: &str) -> bool {
    let mut followed = false;
    for t in tabs {
        if matches!(t.history.get(t.idx), Some(Page::Track(id)) if id == old) {
            t.history[t.idx] = Page::Track(new.to_string());
            followed = true;
        }
    }
    followed
}

/// La página de una canción que acaba de empezar, con lo que ya se sabe de ella (nombre,
/// artistas, álbum y portada) mientras llega la de verdad (`Req::TrackPage`, que la sustituye).
fn provisional_page(id: &str, np: &NowPlaying) -> TrackPage {
    TrackPage {
        id: id.to_string(),
        uri: np.uri.clone(),
        name: np.name.clone(),
        duration_ms: np.duration_ms,
        album: np.album_id.clone().map(|aid| AlbumRef {
            uri: Some(format!("spotify:album:{aid}")),
            id: Some(aid),
            name: np.album.clone(),
            images: np.cover_url.iter().map(|u| Image { url: u.clone(), width: Some(300), height: Some(300) }).collect(),
            ..Default::default()
        }),
        artists: np
            .artists
            .iter()
            .map(|(name, id)| Artist {
                uri: id.as_ref().map(|i| format!("spotify:artist:{i}")).unwrap_or_default(),
                id: id.clone().unwrap_or_default(),
                name: name.clone(),
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

/// La canción de la página como pista (para el menú de los tres puntos).
fn track_of(page: &TrackPage) -> Track {
    Track {
        id: Some(page.id.clone()),
        uri: page.uri.clone(),
        name: page.name.clone(),
        duration_ms: page.duration_ms,
        artists: page
            .artists
            .iter()
            .map(|a| ArtistRef { id: (!a.id.is_empty()).then(|| a.id.clone()), name: a.name.clone(), uri: (!a.uri.is_empty()).then(|| a.uri.clone()) })
            .collect(),
        album: page.album.clone(),
        kind: Some("track".to_string()),
        ..Default::default()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn titulo_partido_por_palabras() {
        // Ancho = número de caracteres.
        let w = |s: &str| s.chars().count() as f32;
        assert_eq!(wrap_words("Get Lucky (feat. Pharrell Williams and Nile Rodgers)", 38.0, 3, w), ["Get Lucky (feat. Pharrell Williams and", "Nile Rodgers)"]);
        assert_eq!(wrap_words("Corta", 38.0, 3, w), ["Corta"]);
        // Una palabra más larga que el ancho va sola; con más de 3 líneas, la última con «…».
        assert_eq!(wrap_words("aaaaaaaaaa b", 5.0, 3, w), ["aaaaaaaaaa", "b"]);
        let l = wrap_words("uno dos tres cuatro cinco seis", 4.0, 3, w);
        assert_eq!(l.len(), 3);
        assert!(l[2].ends_with('…') && w(&l[2]) <= 4.0, "{l:?}");
    }

    #[test]
    fn la_pagina_sigue_a_la_cancion_que_suena() {
        let tab = |history: Vec<Page>, idx| super::super::Tab { history, idx, hidden: true };
        let mut tabs = vec![
            tab(vec![Page::Home, Page::Album("al".into()), Page::Track("a".into())], 2),
            // Otra pestaña con la página de «a» más atrás en su historial: esa no se toca.
            tab(vec![Page::Track("a".into()), Page::Liked], 1),
        ];
        assert!(follow_in_tabs(&mut tabs, "a", "b"));
        assert_eq!(tabs[0].history, [Page::Home, Page::Album("al".into()), Page::Track("b".into())], "se sustituye, no se añade");
        assert_eq!(tabs[0].idx, 2);
        assert_eq!(tabs[1].history[0], Page::Track("a".into()));
        // La página de otra canción (abierta a propósito) no sigue a la que suena.
        assert!(!follow_in_tabs(&mut tabs, "x", "y"));
        assert_eq!(tabs[0].history[2], Page::Track("b".into()));

        let np = NowPlaying {
            uri: "spotify:track:b".into(),
            id: Some("b".into()),
            name: "Canción".into(),
            artists: vec![("Artista".into(), Some("ar".into())), ("Sin id".into(), None)],
            album: "Disco".into(),
            album_id: Some("al".into()),
            cover_url: Some("https://i.scdn.co/image/x".into()),
            duration_ms: 1000,
        };
        let p = provisional_page("b", &np);
        assert_eq!((p.name.as_str(), p.duration_ms, p.playcount), ("Canción", 1000, None));
        assert_eq!(p.album.as_ref().and_then(|a| a.cover(640)), Some("https://i.scdn.co/image/x"));
        assert_eq!(p.album.as_ref().and_then(|a| a.uri.as_deref()), Some("spotify:album:al"));
        assert_eq!(p.artists.iter().map(|a| (a.id.as_str(), a.name.as_str())).collect::<Vec<_>>(), [("ar", "Artista"), ("", "Sin id")]);
    }

    #[test]
    fn seguir_la_letra_sin_pasar_del_final() {
        let (rule, view_h) = (627.3, 870.0);
        let end = rule + 30.0 * LINE_PITCH + 40.0;
        let max_off = end + PAGE_TAIL - view_h;
        // Antes del primer renglón y en los primeros: justo con las pestañas fijas arriba.
        assert_eq!(follow_target(None, rule, end, view_h), rule - BAR_H + 1.0);
        assert_eq!(follow_target(Some(LINE_FIRST), rule, end, view_h), rule - BAR_H + 1.0);
        // En medio: el renglón a FOLLOW_AT de la letra a la vista.
        let l = LINE_FIRST + 12.0 * LINE_PITCH;
        let t = follow_target(Some(l), rule, end, view_h);
        let at = rule + l - t;
        assert!((at - (BAR_H + FOLLOW_AT * (view_h - BAR_H))).abs() < 0.01, "{at}");
        // Los últimos: nunca más allá del final (de un renglón al siguiente no cambia).
        for k in 24..30 {
            let t = follow_target(Some(LINE_FIRST + k as f32 * LINE_PITCH), rule, end, view_h);
            assert!(t <= max_off + 0.01, "renglón {k}: {t} > {max_off}");
        }
        assert_eq!(follow_target(Some(LINE_FIRST + 29.0 * LINE_PITCH), rule, end, view_h), max_off);
        // Página más corta que la vista: no se desplaza.
        assert_eq!(follow_target(Some(LINE_FIRST), 100.0, 400.0, view_h), PAGE_TAIL);
    }

    #[test]
    fn base_del_fondo_sin_color_de_spotify() {
        assert_eq!(base_from_tint(None), [150, 160, 180]);
        let b = base_from_tint(Some(Color32::from_rgb(30, 39, 87)));
        assert_eq!(b, [123, 160, 255]);
    }
}
