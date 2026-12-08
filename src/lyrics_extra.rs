//! Traducción y pronunciación de la letra (el botón de traducir de la página de una canción).
//!
//! - Pronunciación: la de Apple Music (a través de Lyrics+, la API pública que ya da la letra de
//!   Musixmatch), que trae la romanización de cada verso y, en las letras por sílabas, también la
//!   de cada sílaba con su tiempo: así va debajo de cada palabra, como en Apple Music. Si solo trae
//!   el verso entero, en japonés los kana de la letra hacen de anclas (su romaji se sabe) y cada
//!   grupo de kanji se queda con lo que hay entre ellas. Sin Apple, el coreano, el cirílico y el
//!   griego se pasan a letras latinas aquí mismo.
//! - Traducción: la de Apple si ya está en el idioma de la interfaz; si no, MyMemory (gratuita,
//!   sin clave, con un cupo diario de caracteres): cada renglón distinto una vez, en tandas.

use std::collections::{HashMap, HashSet};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Lo que hay para una letra en un idioma.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct LyricsExtra {
    /// `lines_key` de la letra y el idioma: si la letra cambia, se vuelve a pedir.
    pub key: u64,
    /// Idioma de la traducción (el de la interfaz).
    pub tl: String,
    /// Idioma de la letra, si se sabe («ja», «ko»…).
    pub src: String,
    /// Pronunciación de cada renglón (vacía en los que ya van en letras latinas o sin ella).
    pub pron: Vec<String>,
    /// La pronunciación palabra a palabra: (carácter del renglón, sin los espacios de los lados,
    /// donde empieza la palabra, y su pronunciación, vacía si no lleva). `None`: va entera debajo.
    pub units: Vec<Option<Vec<(usize, String)>>>,
    /// La pronunciación es de Apple Music (si no, calculada aquí).
    pub pron_apple: bool,
    /// Traducción de cada renglón (vacía si no hay o si es igual que el original).
    pub trans: Vec<String>,
    /// Ya se intentó traducir (la pronunciación sola no gasta el cupo de MyMemory).
    pub trans_done: bool,
    /// De dónde sale la traducción («Apple Music», «MyMemory»).
    pub trans_by: String,
    /// Por qué no hay traducción (o no entera): ya en tu idioma, cupo agotado, sin conexión.
    pub trans_note: String,
}

impl LyricsExtra {
    /// Hay pronunciación para algún renglón.
    pub fn has_pron(&self) -> bool {
        self.pron.iter().any(|p| !p.is_empty())
    }

    /// Hay traducción para algún renglón.
    pub fn has_trans(&self) -> bool {
        self.trans.iter().any(|p| !p.is_empty())
    }
}

/// Huella de los renglones y el idioma (FNV-1a: estable entre versiones, para la copia en disco).
pub fn lines_key(lines: &[&str], tl: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for part in lines.iter().copied().chain([tl]) {
        for b in part.bytes().chain([0xff]) {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
    }
    h
}

/// Lleva letras que no son latinas (kana, kanji, hangul, cirílico, griego, árabe…).
pub fn non_latin(s: &str) -> bool {
    s.chars().any(|c| c.is_alphabetic() && !is_latin(c))
}

fn is_latin(c: char) -> bool {
    (c as u32) < 0x250 || ('\u{1E00}'..='\u{1EFF}').contains(&c) || ('\u{FF21}'..='\u{FF5A}').contains(&c)
}

/// Mismo idioma (sin la región: «en-US» y «en»).
pub fn same_lang(a: &str, b: &str) -> bool {
    let base = |s: &str| s.split(['-', '_']).next().unwrap_or("").to_ascii_lowercase();
    !a.is_empty() && base(a) == base(b)
}

/// Espacios de más fuera.
fn tidy(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Las letras y cifras, en minúscula (para comparar renglones de fuentes distintas).
fn alnum_key(s: &str) -> String {
    s.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// Igual salvo mayúsculas, espacios y signos.
fn same_text(a: &str, b: &str) -> bool {
    alnum_key(a) == alnum_key(b)
}

/// Todo junto: lo de Apple (`apple`, la respuesta de Lyrics+ con `source=apple`, si la tiene),
/// lo calculado aquí y, con `translate`, la traducción a `tl`.
pub fn build(agent: &ureq::Agent, lines: &[&str], tl: &str, apple: Option<&Value>, translate: bool) -> LyricsExtra {
    let n = lines.len();
    let mut x = LyricsExtra { key: lines_key(lines, tl), tl: tl.to_string(), pron: vec![String::new(); n], units: vec![None; n], trans: vec![String::new(); n], trans_done: translate, ..Default::default() };
    let apple_lines = apple.map(|v| from_apple(lines, v)).unwrap_or_default();
    if let Some(lang) = apple.and_then(|v| v.pointer("/metadata/language")).and_then(|l| l.as_str()) {
        x.src = lang.to_string();
    }
    let ja = same_lang(&x.src, "ja") || lines.iter().any(|l| l.chars().any(|c| matches!(script(c), Script::Hira | Script::Kata)));
    let mut apple_trans = 0;
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim();
        if let Some(Some(a)) = apple_lines.get(i) {
            if !a.pron.is_empty() && non_latin(l) && !same_text(&a.pron, l) {
                x.pron[i] = a.pron.clone();
                x.units[i] = a.units.clone().or_else(|| if ja { align_japanese(l, &a.pron) } else { align_words(l, &a.pron) });
                x.pron_apple = true;
            }
            if let Some((lang, t)) = &a.trans {
                if same_lang(lang, tl) && !same_text(t, l) {
                    x.trans[i] = t.clone();
                    apple_trans += 1;
                }
            }
        }
        if x.pron[i].is_empty() && non_latin(l) {
            if let Some((p, u)) = romanize_line(l) {
                x.pron[i] = p;
                x.units[i] = Some(u);
            }
        }
    }
    if !translate {
        return x;
    }
    if same_lang(&x.src, tl) {
        x.trans_note = SAME.into();
        x.trans.iter_mut().for_each(String::clear);
        return x;
    }
    if apple_trans > 0 {
        x.trans_by = "Apple Music".into();
    }
    // Lo que Apple no tradujo, con MyMemory: cada renglón distinto una vez.
    let mut todo: Vec<&str> = Vec::new();
    let mut seen = HashSet::new();
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim();
        if x.trans[i].is_empty() && l.chars().any(char::is_alphabetic) && seen.insert(l) {
            todo.push(l);
        }
    }
    if todo.is_empty() {
        return x;
    }
    let (got, note) = mymemory(agent, &todo, &x.src, tl);
    x.trans_note = note;
    if !got.is_empty() {
        x.trans_by = if apple_trans > 0 { "Apple Music y MyMemory".into() } else { "MyMemory".into() };
    }
    for (i, l) in lines.iter().enumerate() {
        let l = l.trim();
        if x.trans[i].is_empty() {
            if let Some(t) = got.get(l).filter(|t| !same_text(t, l)) {
                x.trans[i] = t.clone();
            }
        }
    }
    x
}

// ------------------------------------------------------------------ Apple Music

/// Lo que trae Apple de un renglón.
#[derive(Clone, Debug, Default)]
struct AppleLine {
    pron: String,
    units: Option<Vec<(usize, String)>>,
    /// (idioma, texto)
    trans: Option<(String, String)>,
}

/// Los renglones de Apple que corresponden a cada uno de `lines`, por el texto: la letra puede
/// ser de otra fuente, con otros signos o espacios (los repetidos, en orden).
fn from_apple(lines: &[&str], v: &Value) -> Vec<Option<AppleLine>> {
    let arr: Vec<&Value> = v.get("lyrics").and_then(|l| l.as_array()).map(|a| a.iter().collect()).unwrap_or_default();
    // Texto de cada renglón de Apple: sus sílabas (sin los coros de fondo) o `text`.
    let keys: Vec<String> = arr
        .iter()
        .map(|l| {
            let syl: String = l.get("syllabus").and_then(|s| s.as_array()).into_iter().flatten().filter(|s| !is_bg(s)).filter_map(|s| s.get("text").and_then(|t| t.as_str())).collect();
            alnum_key(if syl.is_empty() { l.get("text").and_then(|t| t.as_str()).unwrap_or("") } else { &syl })
        })
        .collect();
    let mut used = vec![false; arr.len()];
    let mut next = 0;
    lines
        .iter()
        .map(|l| {
            let k = alnum_key(l);
            if k.is_empty() {
                return None;
            }
            let j = (next..arr.len()).chain(0..next.min(arr.len())).find(|&j| !used[j] && keys[j] == k)?;
            used[j] = true;
            next = j + 1;
            let a = arr[j];
            let tr = a.get("transliteration");
            let pron = tidy(tr.and_then(|t| t.get("text")).and_then(|t| t.as_str()).unwrap_or(""));
            let units = tr.and_then(|t| apple_units(l.trim(), a, t));
            let trans = a.get("translation").and_then(|t| Some((t.get("lang")?.as_str()?.to_string(), tidy(t.get("text")?.as_str()?))));
            Some(AppleLine { pron, units, trans })
        })
        .collect()
}

fn is_bg(s: &Value) -> bool {
    s.get("isBackground").and_then(|b| b.as_bool()).unwrap_or(false)
}

/// La romanización de Apple palabra a palabra con los tiempos de sus sílabas: cada sílaba de la
/// romanización va con la sílaba del original que empieza a la vez (o justo antes), y cada
/// palabra (hasta un espacio) empieza donde empieza el original de su primera sílaba.
fn apple_units(line: &str, a: &Value, tr: &Value) -> Option<Vec<(usize, String)>> {
    let ms = |v: &Value| v.get("time").and_then(|x| x.as_f64().or_else(|| x.as_str().and_then(|s| s.parse().ok())));
    // Sílabas del original: cuándo empiezan y cuántas letras o cifras van delante.
    let mut orig: Vec<(f64, usize)> = Vec::new();
    let mut count = 0;
    for s in a.get("syllabus")?.as_array()?.iter().filter(|s| !is_bg(s)) {
        orig.push((ms(s)?, count));
        count += s.get("text").and_then(|t| t.as_str()).unwrap_or("").chars().filter(|c| c.is_alphanumeric()).count();
    }
    let syl = tr.get("syllabus")?.as_array()?;
    if orig.is_empty() || syl.is_empty() {
        return None;
    }
    // Palabras de la romanización: (letras delante en el original, texto).
    let mut words: Vec<(usize, String)> = Vec::new();
    let mut open = false;
    for s in syl {
        let t = s.get("text").and_then(|t| t.as_str()).unwrap_or("");
        let at = ms(s)?;
        let o = orig.iter().rev().find(|(t0, _)| *t0 <= at + 5.0).map_or(0, |&(_, c)| c);
        match words.last_mut() {
            Some(w) if open => w.1.push_str(t),
            _ => words.push((o, t.to_string())),
        }
        open = !t.ends_with(char::is_whitespace);
    }
    // Dos palabras que empiezan en la misma sílaba del original, juntas.
    let mut merged: Vec<(usize, String)> = Vec::new();
    for (o, t) in words {
        match merged.last_mut() {
            Some(m) if m.0 >= o => {
                m.1.push(' ');
                m.1.push_str(&t);
            }
            _ => merged.push((o, t)),
        }
    }
    // De «letras delante» al carácter de nuestro renglón; la primera palabra, desde el principio
    // (el renglón puede empezar con un signo).
    let pos: Vec<usize> = line.chars().enumerate().filter(|(_, c)| c.is_alphanumeric()).map(|(i, _)| i).collect();
    let mut out: Vec<(usize, String)> = merged.into_iter().map(|(o, t)| (pos.get(o).copied().unwrap_or(0), tidy(&t))).collect();
    if let Some(f) = out.first_mut() {
        f.0 = 0;
    }
    Some(out)
}

// ------------------------------------------------------------------ MyMemory

const MYMEMORY: &str = "https://api.mymemory.translated.net/get";
/// Bytes de texto por petición (MyMemory admite 500).
const MM_BYTES: usize = 480;
pub const QUOTA: &str = "se acabó el cupo diario de traducciones gratuitas";
pub const SAME: &str = "ya está en tu idioma";

/// Traducción de `lines` (distintos) a `tl` con MyMemory, en tandas unidas por saltos de línea
/// (si no vuelven los mismos renglones, uno a uno). Lo traducido y, si no se pudo todo, por qué.
fn mymemory(agent: &ureq::Agent, lines: &[&str], src: &str, tl: &str) -> (HashMap<String, String>, String) {
    let mut out = HashMap::new();
    let sl = if src.is_empty() { "Autodetect".to_string() } else { src.split(['-', '_']).next().unwrap_or(src).to_string() };
    let mut batches: Vec<Vec<&str>> = Vec::new();
    let mut size = 0;
    for l in lines {
        let n = l.len() + 1;
        if batches.is_empty() || size + n > MM_BYTES {
            batches.push(Vec::new());
            size = 0;
        }
        batches.last_mut().unwrap().push(l);
        size += n;
    }
    // Cuatro tandas a la vez; con el cupo agotado (o la letra ya en tu idioma), no se sigue.
    let mut results: Vec<Result<Vec<(String, String)>, String>> = Vec::new();
    for chunk in batches.chunks(4) {
        std::thread::scope(|s| {
            let hs: Vec<_> = chunk.iter().map(|b| s.spawn(|| mm_batch(agent, b, &sl, tl))).collect();
            for h in hs {
                results.push(h.join().unwrap_or_else(|_| Err("hilo".into())));
            }
        });
        if results.iter().any(|r| r.as_ref().is_err_and(|e| e == QUOTA || e == SAME)) {
            break;
        }
    }
    let mut note = String::new();
    for r in results {
        match r {
            Ok(pairs) => out.extend(pairs),
            Err(e) if note.is_empty() || e == SAME => note = e,
            Err(_) => {}
        }
    }
    if note == SAME {
        out.clear();
    }
    (out, note)
}

fn mm_batch(agent: &ureq::Agent, batch: &[&str], sl: &str, tl: &str) -> Result<Vec<(String, String)>, String> {
    let joined = batch.iter().map(|l| l.replace('\n', " ")).collect::<Vec<_>>().join("\n");
    let (t, detected) = mm_call(agent, &joined, sl, tl)?;
    if sl == "Autodetect" && same_lang(&detected, tl) {
        return Err(SAME.into());
    }
    let parts: Vec<&str> = t.split('\n').collect();
    if parts.len() == batch.len() {
        return Ok(batch.iter().zip(parts).map(|(l, p)| (l.to_string(), p.trim().to_string())).collect());
    }
    log::info!("[traducción] {} renglones y vuelven {}: uno a uno", batch.len(), parts.len());
    let mut out = Vec::new();
    for l in batch {
        out.push((l.to_string(), mm_call(agent, l, sl, tl)?.0.trim().to_string()));
    }
    Ok(out)
}

/// Una petición: el texto traducido y el idioma que detectó.
fn mm_call(agent: &ureq::Agent, q: &str, sl: &str, tl: &str) -> Result<(String, String), String> {
    let url = format!("{MYMEMORY}?langpair={}%7C{}&q={}", sl, tl, crate::api::urlencode(q));
    let mut resp = agent
        .get(&url)
        .config()
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .header("User-Agent", "Nanofy (cliente nativo de Spotify)")
        .call()
        .map_err(|e| format!("sin conexión con el traductor ({e})"))?;
    let status = resp.status().as_u16();
    let v: Value = resp.body_mut().read_json().map_err(|e| format!("respuesta rara del traductor ({e})"))?;
    let rs = v.get("responseStatus").and_then(|s| s.as_u64().or_else(|| s.as_str().and_then(|s| s.parse().ok()))).unwrap_or(status as u64);
    let quota = v.get("quotaFinished").and_then(|q| q.as_bool()).unwrap_or(false);
    let text = v.pointer("/responseData/translatedText").and_then(|t| t.as_str()).unwrap_or("");
    if quota || rs == 429 || text.contains("MYMEMORY WARNING") {
        return Err(QUOTA.into());
    }
    if rs != 200 {
        let why = v.get("responseDetails").and_then(|d| d.as_str()).unwrap_or("");
        log::info!("[traducción] MyMemory {rs}: {why}");
        return Err(format!("el traductor respondió {rs}"));
    }
    let detected = v.pointer("/responseData/detectedLanguage").and_then(|d| d.as_str()).unwrap_or("").to_string();
    Ok((unescape(text), detected))
}

/// Las entidades de HTML que a veces trae MyMemory.
fn unescape(s: &str) -> String {
    s.replace("&#39;", "'").replace("&quot;", "\"").replace("&lt;", "<").replace("&gt;", ">").replace("&amp;", "&")
}

// ------------------------------------------------------------------ sin Apple: coreano, cirílico, griego

/// Un renglón en coreano, cirílico o griego en letras latinas, palabra a palabra (las que ya van
/// en latinas, sin nada). `None` si lleva algo que no se sabe pasar (kanji, kana, árabe…).
pub fn romanize_line(line: &str) -> Option<(String, Vec<(usize, String)>)> {
    let chars: Vec<char> = line.chars().collect();
    let mut units: Vec<(usize, String)> = Vec::new();
    let mut words: Vec<String> = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if chars[i].is_whitespace() {
            i += 1;
            continue;
        }
        let s = i;
        while i < chars.len() && !chars[i].is_whitespace() {
            i += 1;
        }
        let word: String = chars[s..i].iter().collect();
        if non_latin(&word) {
            let r = romanize_word(&word)?;
            words.push(r.clone());
            units.push((s, r));
        } else {
            words.push(word);
            units.push((s, String::new()));
        }
    }
    Some((words.join(" "), units))
}

fn romanize_word(w: &str) -> Option<String> {
    const INI: [&str; 19] = ["g", "kk", "n", "d", "tt", "r", "m", "b", "pp", "s", "ss", "", "j", "jj", "ch", "k", "t", "p", "h"];
    const MED: [&str; 21] = ["a", "ae", "ya", "yae", "eo", "e", "yeo", "ye", "o", "wa", "wae", "oe", "yo", "u", "wo", "we", "wi", "yu", "eu", "ui", "i"];
    const FIN: [&str; 28] = ["", "k", "k", "k", "n", "n", "n", "t", "l", "k", "m", "l", "l", "l", "p", "l", "m", "p", "p", "t", "t", "ng", "t", "t", "k", "t", "p", "t"];
    // La final cuando la sílaba siguiente empieza por ㅇ muda (pasa a ella).
    const LINK: [&str; 28] = ["", "g", "kk", "ks", "n", "nj", "nh", "d", "r", "lg", "lm", "lb", "ls", "lt", "lp", "lh", "m", "b", "bs", "s", "ss", "ng", "j", "ch", "k", "t", "p", "h"];
    let hangul = |c: char| ('\u{AC00}'..='\u{D7A3}').contains(&c);
    let chars: Vec<char> = w.chars().collect();
    let mut out = String::new();
    let mut carry = String::new();
    for (k, &c) in chars.iter().enumerate() {
        if hangul(c) {
            let n = c as u32 - 0xAC00;
            let (ini, med, fin) = ((n / 588) as usize, ((n % 588) / 28) as usize, (n % 28) as usize);
            out.push_str(&std::mem::take(&mut carry));
            out.push_str(INI[ini]);
            out.push_str(MED[med]);
            let next_silent = chars.get(k + 1).is_some_and(|&n| hangul(n) && (n as u32 - 0xAC00) / 588 == 11);
            if next_silent && fin != 0 && fin != 21 {
                carry = LINK[fin].to_string();
            } else {
                out.push_str(FIN[fin]);
            }
            continue;
        }
        out.push_str(&std::mem::take(&mut carry));
        let lc = c.to_lowercase().next().unwrap_or(c);
        let r: &str = match lc {
            'а' => "a", 'б' => "b", 'в' => "v", 'г' | 'ґ' => "g", 'д' => "d", 'е' => "e", 'ё' => "yo", 'є' => "ye", 'ж' => "zh", 'з' => "z", 'и' | 'і' => "i", 'ї' => "yi", 'й' => "y",
            'ј' => "j", 'к' => "k", 'л' => "l", 'љ' => "lj", 'м' => "m", 'н' => "n", 'њ' => "nj", 'о' => "o", 'п' => "p", 'р' => "r", 'с' => "s", 'т' => "t", 'ћ' => "ć", 'ђ' => "đ",
            'у' => "u", 'ў' => "w", 'ф' => "f", 'х' => "kh", 'ц' => "ts", 'ч' => "ch", 'џ' => "dž", 'ш' => "sh", 'щ' => "shch", 'ъ' | 'ь' => "", 'ы' => "y", 'э' => "e", 'ю' => "yu", 'я' => "ya",
            'α' | 'ά' => "a", 'β' => "v", 'γ' => "g", 'δ' => "d", 'ε' | 'έ' => "e", 'ζ' => "z", 'η' | 'ή' => "i", 'θ' => "th", 'ι' | 'ί' | 'ϊ' | 'ΐ' => "i", 'κ' => "k", 'λ' => "l",
            'μ' => "m", 'ν' => "n", 'ξ' => "x", 'ο' | 'ό' => "o", 'π' => "p", 'ρ' => "r", 'σ' | 'ς' => "s", 'τ' => "t", 'υ' | 'ύ' | 'ϋ' | 'ΰ' => "y", 'φ' => "f", 'χ' => "ch", 'ψ' => "ps",
            'ω' | 'ώ' => "o",
            c if !c.is_alphabetic() || is_latin(c) => {
                out.push(c);
                continue;
            }
            _ => return None,
        };
        out.push_str(r);
    }
    out.push_str(&carry);
    Some(out)
}

// ------------------------------------------------------------------ palabra a palabra

/// Idiomas con espacios: la n-ésima palabra del renglón con la n-ésima de la pronunciación, si
/// salen las mismas. Las palabras en letras latinas no llevan.
pub fn align_words(line: &str, pron: &str) -> Option<Vec<(usize, String)>> {
    let mut words = Vec::new();
    let mut start = None;
    for (i, c) in line.chars().chain([' ']).enumerate() {
        match (c.is_whitespace(), start) {
            (false, None) => start = Some(i),
            (true, Some(s)) => {
                words.push((s, i));
                start = None;
            }
            _ => {}
        }
    }
    let p: Vec<&str> = pron.split_whitespace().collect();
    if words.len() != p.len() || words.len() < 2 {
        return None;
    }
    let chars: Vec<char> = line.chars().collect();
    Some(
        words
            .iter()
            .zip(p)
            .map(|(&(s, e), r)| {
                let w: String = chars[s..e].iter().collect();
                (s, if non_latin(&w) { r.to_string() } else { String::new() })
            })
            .collect(),
    )
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Script {
    Kanji,
    Hira,
    Kata,
    /// Letras latinas y cifras.
    Other,
    /// Espacios y signos.
    Sep,
}

fn script(c: char) -> Script {
    match c {
        '々' | '〆' | '〇' | '\u{3400}'..='\u{4DBF}' | '\u{4E00}'..='\u{9FFF}' | '\u{F900}'..='\u{FAFF}' => Script::Kanji,
        '\u{3041}'..='\u{309F}' => Script::Hira,
        '\u{30A0}'..='\u{30FF}' | '\u{31F0}'..='\u{31FF}' | '\u{FF66}'..='\u{FF9F}' => Script::Kata,
        c if c.is_alphanumeric() => Script::Other,
        _ => Script::Sep,
    }
}

/// Romaji de un kana (hiragana o katakana), con las otras formas que puede dar Google.
fn kana(c: char) -> &'static [&'static str] {
    let c = match c {
        '\u{30A1}'..='\u{30F6}' => char::from_u32(c as u32 - 0x60).unwrap_or(c),
        c => c,
    };
    match c {
        'あ' | 'ぁ' => &["a"],
        'い' | 'ぃ' => &["i"],
        'う' | 'ぅ' => &["u"],
        'え' | 'ぇ' => &["e"],
        'お' | 'ぉ' => &["o"],
        'か' | 'ゕ' => &["ka"],
        'き' => &["ki"],
        'く' => &["ku"],
        'け' | 'ゖ' => &["ke"],
        'こ' => &["ko"],
        'が' => &["ga"],
        'ぎ' => &["gi"],
        'ぐ' => &["gu"],
        'げ' => &["ge"],
        'ご' => &["go"],
        'さ' => &["sa"],
        'し' => &["shi", "si"],
        'す' => &["su"],
        'せ' => &["se"],
        'そ' => &["so"],
        'ざ' => &["za"],
        'じ' => &["ji", "zi"],
        'ず' => &["zu"],
        'ぜ' => &["ze"],
        'ぞ' => &["zo"],
        'た' => &["ta"],
        'ち' => &["chi", "ti"],
        'つ' => &["tsu", "tu"],
        'て' => &["te"],
        'と' => &["to"],
        'だ' => &["da"],
        'ぢ' => &["ji", "di", "dji"],
        'づ' => &["zu", "du", "dzu"],
        'で' => &["de"],
        'ど' => &["do"],
        'な' => &["na"],
        'に' => &["ni"],
        'ぬ' => &["nu"],
        'ね' => &["ne"],
        'の' => &["no"],
        'は' => &["ha", "wa"],
        'ひ' => &["hi"],
        'ふ' => &["fu", "hu"],
        'へ' => &["he", "e"],
        'ほ' => &["ho"],
        'ば' => &["ba"],
        'び' => &["bi"],
        'ぶ' => &["bu"],
        'べ' => &["be"],
        'ぼ' => &["bo"],
        'ぱ' => &["pa"],
        'ぴ' => &["pi"],
        'ぷ' => &["pu"],
        'ぺ' => &["pe"],
        'ぽ' => &["po"],
        'ま' => &["ma"],
        'み' => &["mi"],
        'む' => &["mu"],
        'め' => &["me"],
        'も' => &["mo"],
        'や' | 'ゃ' => &["ya"],
        'ゆ' | 'ゅ' => &["yu"],
        'よ' | 'ょ' => &["yo"],
        'ら' => &["ra"],
        'り' => &["ri"],
        'る' => &["ru"],
        'れ' => &["re"],
        'ろ' => &["ro"],
        'わ' | 'ゎ' => &["wa"],
        'ゐ' => &["i", "wi"],
        'ゑ' => &["e", "we"],
        'を' => &["o", "wo"],
        'ん' => &["n", "m"],
        'ゔ' => &["vu", "bu"],
        // Katakana sin hiragana.
        'ヷ' => &["va"],
        'ヸ' => &["vi"],
        'ヹ' => &["ve"],
        'ヺ' => &["vo"],
        _ => &[""],
    }
}

fn vowel(s: &str) -> Option<char> {
    s.chars().last().filter(|c| "aiueo".contains(*c))
}

/// Las moras de un tramo de kana: cada una, las formas que puede tener en la pronunciación.
fn moras(run: &[char]) -> Vec<Vec<String>> {
    let mut out: Vec<Vec<String>> = Vec::new();
    let small = |c: char| "ゃゅょャュョぁぃぅぇぉァィゥェォ".contains(c);
    let mut i = 0;
    while i < run.len() {
        let c = run[i];
        let next = run.get(i + 1).copied();
        let prev_vowel = out.last().and_then(|m| m.first()).and_then(|s| vowel(s));
        // Sílaba con una pequeña detrás (kya, sha, fa, ti…).
        if let Some(n) = next.filter(|&n| small(n)) {
            let base = kana(c)[0];
            let tail = kana(n)[0];
            if !base.is_empty() {
                let stem = if base.len() >= 2 { &base[..base.len() - 1] } else { "" };
                let mut forms = Vec::new();
                if "ゃゅょャュョ".contains(n) {
                    // き+ゃ → kya; し+ゃ → sha; ち+ゃ → cha; じ+ゃ → ja.
                    if stem.ends_with("sh") || stem.ends_with("ch") || stem == "j" {
                        forms.push(format!("{stem}{}", &tail[1..]));
                    }
                    forms.push(format!("{stem}{tail}"));
                } else {
                    // ふぁ → fa; てぃ → ti; うぃ → wi; しぇ → she.
                    let stem = if base == "u" { "w" } else if base == "te" || base == "de" { &base[..1] } else { stem };
                    forms.push(format!("{stem}{tail}"));
                    forms.push(format!("{base}{tail}"));
                }
                out.push(forms);
                i += 2;
                continue;
            }
        }
        let m: Vec<String> = match c {
            'っ' | 'ッ' => {
                // Dobla la consonante siguiente (tch delante de ch).
                let after = next.map(|n| kana(n)[0]).unwrap_or("");
                let mut f = vec![String::new()];
                if let Some(k) = after.chars().next().filter(|k| !"aiueon".contains(*k)) {
                    f.insert(0, k.to_string());
                    if after.starts_with("ch") {
                        f.insert(0, "t".into());
                    }
                }
                f
            }
            'ー' | '〜' | '～' => {
                let mut f = vec![String::new()];
                if let Some(v) = prev_vowel {
                    f.push(v.to_string());
                }
                f
            }
            c => {
                let mut f: Vec<String> = kana(c).iter().map(|s| s.to_string()).collect();
                // Vocal larga: la misma vocal, う tras o, い tras e, que Google junta en ō, ē…
                if let (Some(v), [one]) = (prev_vowel, kana(c)) {
                    let long = (one.len() == 1 && one.starts_with(v)) || (*one == "u" && v == 'o') || (*one == "i" && v == 'e');
                    if long {
                        f.push(String::new());
                    }
                }
                f
            }
        };
        out.push(m);
        i += 1;
    }
    out
}

/// Lo que se busca en la pronunciación, en orden.
#[derive(Debug)]
enum Piece {
    /// Kanji: cualquier cosa (de preferencia, algo).
    Any,
    /// Una mora o un trozo en letras latinas, con sus formas.
    Fixed(Vec<String>),
}

/// La pronunciación sin mayúsculas ni signos (las vocales largas, sin la raya) y, de cada letra,
/// dónde estaba y si iba tras un espacio o un signo (posible frontera de palabra).
fn normalize(pron: &str) -> (Vec<char>, Vec<usize>, Vec<bool>) {
    let (mut text, mut at, mut word) = (Vec::new(), Vec::new(), Vec::new());
    let mut gap = true;
    for (i, c) in pron.chars().enumerate() {
        let c = match c {
            'ā' | 'â' | 'Ā' | 'Â' => 'a',
            'ī' | 'î' | 'Ī' | 'Î' => 'i',
            'ū' | 'û' | 'Ū' | 'Û' => 'u',
            'ē' | 'ê' | 'Ē' | 'Ê' => 'e',
            'ō' | 'ô' | 'Ō' | 'Ô' => 'o',
            c => c.to_ascii_lowercase(),
        };
        if c.is_ascii_alphanumeric() {
            text.push(c);
            at.push(i);
            word.push(gap);
            gap = false;
        } else {
            gap = true;
        }
    }
    (text, at, word)
}

/// Busca las piezas en el texto; `starts[k]`: dónde empieza la pieza `k` en el texto.
fn matches(pieces: &[Piece], text: &[char], word: &[bool], k: usize, pos: usize, starts: &mut [usize], dead: &mut HashSet<(usize, usize)>) -> bool {
    if k == pieces.len() {
        return pos == text.len();
    }
    if dead.contains(&(k, pos)) {
        return false;
    }
    starts[k] = pos;
    let ok = match &pieces[k] {
        Piece::Fixed(forms) => forms.iter().any(|f| {
            let f: Vec<char> = f.chars().collect();
            text.len() >= pos + f.len() && text[pos..pos + f.len()] == f[..] && matches(pieces, text, word, k + 1, pos + f.len(), starts, dead)
        }),
        Piece::Any => {
            let rest = text.len() - pos;
            // Dos grupos de kanji seguidos (separados por un espacio o un signo): antes por las
            // fronteras de palabra de Google.
            let before_any = matches!(pieces.get(k + 1), Some(Piece::Any));
            let at_word = |len: usize| pos + len >= text.len() || word[pos + len];
            let mut order: Vec<usize> = Vec::with_capacity(rest + 1);
            if before_any {
                order.extend((1..=rest).filter(|&l| at_word(l)));
                order.extend((1..=rest).filter(|&l| !at_word(l)));
            } else {
                order.extend(1..=rest);
            }
            order.push(0);
            order.into_iter().any(|len| {
                starts[k] = pos;
                matches(pieces, text, word, k + 1, pos + len, starts, dead)
            })
        }
    };
    if !ok {
        dead.insert((k, pos));
    }
    ok
}

/// Japonés: la pronunciación de cada palabra (un grupo de kanji o de katakana con los hiragana que lo siguen,
/// un tramo de hiragana o de letras latinas) de `line`, con los kana como anclas.
pub fn align_japanese(line: &str, pron: &str) -> Option<Vec<(usize, String)>> {
    let chars: Vec<char> = line.chars().collect();
    let pron_chars: Vec<char> = pron.chars().collect();
    let (text, at, word) = normalize(pron);
    // Tramos del mismo tipo de letra (los signos no cuentan).
    let mut runs: Vec<(usize, usize, Script)> = Vec::new();
    for (i, &c) in chars.iter().enumerate() {
        let s = script(c);
        if s == Script::Sep {
            continue;
        }
        match runs.last_mut() {
            Some(r) if r.2 == s && r.1 == i => r.1 = i + 1,
            _ => runs.push((i, i + 1, s)),
        }
    }
    if runs.is_empty() {
        return None;
    }
    // Las piezas y en qué tramo empieza cada una.
    let mut pieces: Vec<Piece> = Vec::new();
    let mut run_piece: Vec<usize> = Vec::new();
    for &(a, b, s) in &runs {
        run_piece.push(pieces.len());
        match s {
            Script::Kanji => pieces.push(Piece::Any),
            Script::Hira | Script::Kata => pieces.extend(moras(&chars[a..b]).into_iter().map(Piece::Fixed)),
            _ => {
                let lit: String = chars[a..b]
                    .iter()
                    .map(|&c| if ('\u{FF01}'..='\u{FF5E}').contains(&c) { char::from_u32(c as u32 - 0xFEE0).unwrap_or(c) } else { c })
                    .flat_map(char::to_lowercase)
                    .filter(|c| c.is_ascii_alphanumeric())
                    .collect();
                pieces.push(Piece::Fixed(vec![lit]));
            }
        }
    }
    let mut starts = vec![0; pieces.len()];
    if !matches(&pieces, &text, &word, 0, 0, &mut starts, &mut HashSet::new()) {
        return None;
    }
    // Palabras: empieza una en cada tramo salvo los hiragana que siguen a un kanji o a un katakana
    // (sin signo en medio: los okurigana y las partículas).
    let mut units: Vec<(usize, usize)> = Vec::new(); // (carácter, tramo)
    for (k, &(a, _, s)) in runs.iter().enumerate() {
        let joined = k > 0 && s == Script::Hira && matches!(runs[k - 1].2, Script::Kanji | Script::Kata) && runs[k - 1].1 == a;
        if !joined {
            units.push((a, k));
        }
    }
    let pron_at = |norm: usize| if norm < at.len() { at[norm] } else { pron_chars.len() };
    let out = units
        .iter()
        .enumerate()
        .map(|(u, &(a, k))| {
            let from = pron_at(starts[run_piece[k]]);
            let to = units.get(u + 1).map_or(pron_chars.len(), |&(_, k2)| pron_at(starts[run_piece[k2]]));
            let latin = runs[k].2 == Script::Other;
            let r: String = if latin || to <= from { String::new() } else { pron_chars[from..to].iter().collect() };
            (a, tidy(r.trim_matches(|c: char| !c.is_alphanumeric() && c != '\'')))
        })
        .collect();
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn show(v: &[(usize, String)]) -> Vec<String> {
        v.iter().map(|(a, r)| format!("{a}:{r}")).collect()
    }

    #[test]
    fn kanji_y_kana() {
        let u = align_japanese("何万回何億回君に", "nan mankai nan okukai kimi ni").unwrap();
        assert_eq!(show(&u), ["0:nan mankai nan okukai kimi ni"]);
        let u = align_japanese("恋をしてんだろ", "koi o shite ndaro").unwrap();
        assert_eq!(show(&u), ["0:koi o shite ndaro"]);
        let u = align_japanese("星をなぞった夜の果て", "hoshi o nazotta yoru no hate").unwrap();
        assert_eq!(show(&u), ["0:hoshi o nazotta", "6:yoru no", "8:hate"]);
        let u = align_japanese("汚れを貴方は隠してる", "yogore o anata wa kakushi teru").unwrap();
        assert_eq!(show(&u), ["0:yogore o", "3:anata wa", "6:kakushi teru"]);
    }

    #[test]
    fn vocales_largas_katakana_y_latinas() {
        let u = align_japanese("東京へ行こう", "tōkyō e ikou").unwrap();
        assert_eq!(show(&u), ["0:tōkyō e", "3:ikou"]);
        let u = align_japanese("ラーメンを食べた", "rāmen o tabeta").unwrap();
        assert_eq!(show(&u), ["0:rāmen o", "5:tabeta"]);
        let u = align_japanese("ちょっと待ってジャンプ", "chottomatte janpu").unwrap();
        assert_eq!(show(&u), ["0:chotto", "4:matte", "7:janpu"]);
        let u = align_japanese("I love you 世界", "i love you sekai").unwrap();
        assert_eq!(show(&u), ["0:", "2:", "7:", "11:sekai"]);
    }

    #[test]
    fn dos_grupos_de_kanji_por_las_palabras() {
        let u = align_japanese("君 僕", "kimi boku").unwrap();
        assert_eq!(show(&u), ["0:kimi", "2:boku"]);
    }

    #[test]
    fn coreano_palabra_a_palabra() {
        let u = align_words("나른해진 이 순간", "naleunhaejin i sungan").unwrap();
        assert_eq!(show(&u), ["0:naleunhaejin", "5:i", "7:sungan"]);
        assert!(align_words("나른해진 이 순간", "naleunhaejin isungan").is_none());
    }

    #[test]
    fn coreano_cirilico_griego_aqui() {
        let (p, u) = romanize_line("잘 빗은 머리가").unwrap();
        assert_eq!(p, "jal biseun meoriga");
        assert_eq!(show(&u), ["0:jal", "2:biseun", "5:meoriga"]);
        assert_eq!(romanize_line("Привет мир").unwrap().0, "privet mir");
        assert_eq!(romanize_line("Σ' αγαπώ").unwrap().0, "s' agapo");
        assert!(romanize_line("君に恋を").is_none());
        assert_eq!(romanize_line("Shoes on, 나른해진").unwrap().1[2].1, "nareunhaejin");
    }

    #[test]
    fn apple_por_silabas() {
        let v: Value = serde_json::from_str(
            r#"{"lyrics":[{"time":0,"text":"そんな質問","syllabus":[{"time":100,"text":"そ"},{"time":200,"text":"ん"},{"time":300,"text":"な"},{"time":400,"text":"質"},{"time":500,"text":"問"}],
            "transliteration":{"text":"sonna shitsumon","syllabus":[{"time":100,"text":"so"},{"time":200,"text":"n"},{"time":300,"text":"na "},{"time":400,"text":"shitsu"},{"time":500,"text":"mon"}]},
            "translation":{"lang":"en-US","text":"Such a question"}}],"metadata":{"language":"ja"}}"#,
        )
        .unwrap();
        let lines = ["", "「そんな 質問」"];
        let a = from_apple(&lines, &v);
        assert!(a[0].is_none());
        let l = a[1].as_ref().unwrap();
        assert_eq!(l.pron, "sonna shitsumon");
        assert_eq!(show(l.units.as_ref().unwrap()), ["0:sonna", "5:shitsumon"]);
        assert_eq!(l.trans.as_ref().unwrap().0, "en-US");
    }

    #[test]
    fn escrituras() {
        assert!(non_latin("何万回"));
        assert!(non_latin("Привет"));
        assert!(!non_latin("Canción de amor ñ"));
        assert!(same_lang("zh-CN", "zh"));
    }
}
