//! Lo que Nanofy le pide a Spotify en nombre de Soloist con la sesión de la cuenta:
//! - vincularlo sin la app de Spotify (intercambio de token de Connect + `addUser` de ZeroConf);
//! - sus ajustes de reproducción (calidad, normalización…) y los de la cuenta (fundido, gapless);
//! - órdenes de Connect que su API local no tiene (empezar en una canción, listas sueltas,
//!   cambiar la cola).

use std::time::Duration;

use base64::Engine;
use librespot_core::session::Session;
use serde_json::{json, Value};

const TOKEN_URL: &str = "https://accounts.spotify.com/api/token";
const SETTINGS: &str = "/playback-settings/spotify.playbacksettings.PlaybackSettingsService/";

fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(10)))
            .http_status_as_error(false)
            .tls_config(
                ureq::tls::TlsConfig::builder()
                    .provider(ureq::tls::TlsProvider::NativeTls)
                    .root_certs(ureq::tls::RootCerts::PlatformVerifier)
                    .build(),
            )
            .build(),
    )
}

/// Agente para el ZeroConf de Soloist: en este equipo y sin proxy.
fn local_agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(8)))
            .http_status_as_error(false)
            .proxy(None)
            .build(),
    )
}

// ------------------------------------------------------------ vinculación

/// Lo que da el `authInfo` de `getInfo`: con qué id y qué reto PKCE y huella DPoP (de la clave de
/// Soloist) debe ir atado el código de autorización.
#[derive(Debug, PartialEq)]
pub struct AuthInfo {
    pub id: String,
    pub jkt: String,
    pub challenge: String,
}

fn read_varint(b: &[u8], p: &mut usize) -> Option<u64> {
    let (mut r, mut s) = (0u64, 0u32);
    loop {
        let c = *b.get(*p)?;
        *p += 1;
        r |= ((c & 0x7f) as u64) << s;
        if c < 0x80 {
            return Some(r);
        }
        s += 7;
        if s > 63 {
            return None;
        }
    }
}

/// Campos de texto (tipo 2) de un mensaje protobuf, en orden y entrando en los anidados.
fn strings(b: &[u8], out: &mut Vec<String>, depth: u8) -> Option<()> {
    let mut p = 0;
    while p < b.len() {
        let key = read_varint(b, &mut p)?;
        match key & 7 {
            0 => {
                read_varint(b, &mut p)?;
            }
            2 => {
                let n = read_varint(b, &mut p)? as usize;
                let v = b.get(p..p.checked_add(n)?)?;
                p += n;
                match std::str::from_utf8(v) {
                    Ok(s) if !s.is_empty() && s.chars().all(|c| !c.is_control()) => out.push(s.to_string()),
                    _ if depth < 4 => strings(v, out, depth + 1)?,
                    _ => {}
                }
            }
            _ => return None,
        }
    }
    Some(())
}

/// `authInfo` (base64 de un protobuf): `{1: id, 2: client_id, 3: {1: {1: jkt, 2: reto PKCE}}}`.
pub fn parse_auth_info(b64: &str) -> Option<AuthInfo> {
    let t = b64.trim().trim_end_matches('=');
    let raw = base64::engine::general_purpose::STANDARD_NO_PAD
        .decode(t)
        .or_else(|_| base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(t))
        .ok()?;
    let mut s = Vec::new();
    strings(&raw, &mut s, 0)?;
    match s.as_slice() {
        [id, _client, jkt, challenge] => Some(AuthInfo { id: id.clone(), jkt: jkt.clone(), challenge: challenge.clone() }),
        _ => None,
    }
}

fn pb_varint(out: &mut Vec<u8>, mut n: u64) {
    while n >= 0x80 {
        out.push((n as u8 & 0x7f) | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

fn pb_bytes(out: &mut Vec<u8>, field: u32, data: &[u8]) {
    pb_varint(out, (field as u64) << 3 | 2);
    pb_varint(out, data.len() as u64);
    out.extend_from_slice(data);
}

/// El `AuthToken` que Soloist espera en `addUser` con `tokenType=auth_token`:
/// `{1: id del authInfo, 10: {1: código atado}}`, en base64.
pub fn auth_token_blob(info_id: &str, code: &str) -> String {
    let mut inner = Vec::new();
    pb_bytes(&mut inner, 1, code.as_bytes());
    let mut out = Vec::new();
    pb_bytes(&mut out, 1, info_id.as_bytes());
    pb_bytes(&mut out, 10, &inner);
    base64::engine::general_purpose::STANDARD.encode(out)
}

/// Bytes al azar sin dependencias (para identificadores, no para secretos).
fn random_bytes(n: usize) -> Vec<u8> {
    use std::hash::{BuildHasher, Hasher};
    let mut out = Vec::with_capacity(n + 8);
    while out.len() < n {
        let mut h = std::collections::hash_map::RandomState::new().build_hasher();
        h.write_usize(out.len());
        out.extend(h.finish().to_le_bytes());
    }
    out.truncate(n);
    out
}

fn random_hex(n: usize) -> String {
    random_bytes(n).iter().map(|b| format!("{b:02x}")).collect()
}

/// `getInfo` del ZeroConf de Soloist.
pub fn zeroconf_info(port: u16) -> Result<Value, String> {
    let mut r = local_agent()
        .get(&format!("http://127.0.0.1:{port}/zc?action=getInfo"))
        .call()
        .map_err(|e| e.to_string())?;
    r.body_mut().read_json::<Value>().map_err(|e| e.to_string())
}

/// Vincula Soloist (en `zc_port`) a la cuenta de `session`, como haría la app de Spotify al
/// elegirlo en su lista, pero sin ella ni la red local:
/// 1. `getInfo` da el `clientID` de Soloist y su `authInfo` (reto PKCE y huella DPoP);
/// 2. Spotify cambia el token de la sesión por un código de autorización para ese `clientID`,
///    atado a ese reto y esa huella (solo Soloist puede canjearlo);
/// 3. `addUser` le entrega el código y Soloist inicia sesión por su cuenta.
pub async fn pair(session: &Session, zc_port: u16, our_name: &str) -> Result<(), String> {
    let subject = session.login5().auth_token().await.map_err(|e| e.to_string())?.access_token;
    let own_client = session.client_id();
    let user = session.username();
    let our_id = session.device_id().to_string();
    let our_name = our_name.to_string();
    tokio::task::spawn_blocking(move || {
        let info = zeroconf_info(zc_port)?;
        let audience = info["clientID"].as_str().unwrap_or_default().to_string();
        let auth = info["authInfo"].as_str().and_then(parse_auth_info).ok_or("getInfo sin authInfo")?;
        if audience.is_empty() {
            return Err("getInfo sin clientID".to_string());
        }
        let form = [
            ("grant_type", "urn:ietf:params:oauth:grant-type:token-exchange"),
            ("subject_token", subject.as_str()),
            ("subject_token_type", "urn:ietf:params:oauth:token-type:access_token"),
            ("requested_token_type", "urn:spotify:params:oauth:authorization_code"),
            ("resource", "urn:spotify:resources:connect"),
            ("client_id", own_client.as_str()),
            ("audience", audience.as_str()),
            ("scope", "streaming"),
            ("code_challenge", auth.challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("dpop_jkt", auth.jkt.as_str()),
        ];
        let mut r = agent().post(TOKEN_URL).send_form(form).map_err(|e| e.to_string())?;
        let status = r.status().as_u16();
        let v: Value = r.body_mut().read_json().unwrap_or(Value::Null);
        let code = v["access_token"]
            .as_str()
            .ok_or_else(|| format!("Spotify no dio el código (HTTP {status}: {})", v["error"].as_str().unwrap_or("?")))?
            .to_string();
        let blob = auth_token_blob(&auth.id, &code);
        // Con un token no hay intercambio de claves, pero el campo tiene que estar.
        let client_key = base64::engine::general_purpose::STANDARD.encode(random_bytes(96));
        let login_id = random_hex(16);
        let form = [
            ("action", "addUser"),
            ("userName", user.as_str()),
            ("blob", blob.as_str()),
            ("clientKey", client_key.as_str()),
            ("tokenType", "auth_token"),
            ("loginId", login_id.as_str()),
            ("deviceName", our_name.as_str()),
            ("deviceId", our_id.as_str()),
            ("version", "2.10.0"),
        ];
        let mut r = local_agent()
            .post(&format!("http://127.0.0.1:{zc_port}/zc"))
            .send_form(form)
            .map_err(|e| e.to_string())?;
        let v: Value = r.body_mut().read_json().unwrap_or(Value::Null);
        match v["status"].as_i64() {
            Some(101) => Ok(()),
            _ => Err(format!("Soloist no aceptó la vinculación ({} {})", v["statusString"].as_str().unwrap_or("?"), v["spotifyError"])),
        }
    })
    .await
    .map_err(|e| e.to_string())?
}

// ------------------------------------------------------------ ajustes de reproducción

/// Calidad de Spotify (`spotify.common.media.AudioQuality`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AudioQuality {
    Normal = 2,
    High = 3,
    VeryHigh = 4,
    /// Sin pérdida, 16 bits (FLAC). Soloist 1.3 no anuncia el de 24 bits.
    Hifi = 5,
}

/// Los ajustes que Nanofy pone en el dispositivo de Soloist.
#[derive(Clone, Debug, PartialEq)]
pub struct DeviceSettings {
    pub quality: AudioQuality,
    pub normalize: bool,
    /// 0 bajo, 1 normal, 2 alto.
    pub normalize_level: i32,
}

/// Cuerpo de `WriteDeviceValue` (JSON de su protobuf).
pub fn device_settings_body(device_id: &str, s: &DeviceSettings) -> Value {
    json!({
        "device_descriptor": {"device_id": device_id},
        "field": [
            {"id": "AUDIO_QUALITY", "value": {"int_value": s.quality as i32}},
            {"id": "NORMALIZE", "value": {"bool_value": s.normalize}},
            {"id": "NORMALIZE_LEVEL", "value": {"int_value": s.normalize_level}},
        ]
    })
}

/// Cuerpo de `WriteUserSettingValue`: ajustes de la cuenta, para todos sus dispositivos.
pub fn user_settings_body(gapless: bool, crossfade_ms: u32) -> Value {
    json!({
        "user_settings": [
            {"id": "GAPLESS", "value": {"bool_value": gapless}},
            {"id": "CROSSFADE", "value": {"bool_value": crossfade_ms > 0}},
            {"id": "CROSSFADE_DURATION_MS", "value": {"int_value": crossfade_ms.max(1000)}},
        ]
    })
}

/// Cabeceras de una petición en JSON: `request_as_json` de librespot solo pone `Accept`, y sin
/// `Content-Type` el servicio de ajustes lee el cuerpo como protobuf (y contesta 404).
fn json_headers() -> http::HeaderMap {
    let mut h = http::HeaderMap::new();
    h.insert(http::header::CONTENT_TYPE, http::HeaderValue::from_static("application/json"));
    h
}

async fn settings_call(session: &Session, method: &str, body: &Value) -> Result<Value, String> {
    let r = session
        .spclient()
        .request_json_plain(&http::Method::POST, &format!("{SETTINGS}{method}"), &body.to_string())
        .await
        .map_err(|e| e.to_string())?;
    Ok(serde_json::from_slice(&r).unwrap_or(Value::Null))
}

/// Lo que Soloist es para el servicio de ajustes (como se presenta él mismo).
#[derive(Clone, Debug, Default)]
pub struct Descriptor {
    pub device_id: String,
    pub name: String,
    pub client_id: String,
}

/// Presenta el dispositivo al servicio de ajustes: hasta entonces escribir sus ajustes da 404.
pub fn get_device_settings_body(d: &Descriptor) -> Value {
    json!({"devices": [{
        "device_descriptor": {"device_id": d.device_id, "device_name": d.name, "client_id": d.client_id, "device_model": "Soloist"},
        "device_capabilities": {"supported_audio_quality": AudioQuality::Hifi as i32, "supports_playback_speed": true},
    }]})
}

pub async fn write_device_settings(session: &Session, d: &Descriptor, s: &DeviceSettings) -> Result<(), String> {
    match settings_call(session, "WriteDeviceValue", &device_settings_body(&d.device_id, s)).await {
        Err(e) if e.contains("404") => {
            let r = settings_call(session, "GetDeviceSettings", &get_device_settings_body(d)).await?;
            log::debug!("[soloist] presentado al servicio de ajustes: {}", r.to_string().chars().take(200).collect::<String>());
            settings_call(session, "WriteDeviceValue", &device_settings_body(&d.device_id, s)).await.map(|_| ())
        }
        r => r.map(|_| ()),
    }
}

pub async fn write_user_settings(session: &Session, gapless: bool, crossfade_ms: u32) -> Result<(), String> {
    settings_call(session, "WriteUserSettingValue", &user_settings_body(gapless, crossfade_ms)).await.map(|_| ())
}

// ------------------------------------------------------------ órdenes de Connect

/// Una canción de la cola de Soloist (de su `get_queue`).
#[derive(Clone, Debug, PartialEq)]
pub struct QueueItem {
    pub uri: String,
    pub uid: String,
    /// Añadida a mano (no del contexto ni de autoplay).
    pub queued: bool,
}

/// Lee la lista `upcoming`/`previous` de un aviso de cola de Soloist.
pub fn queue_items(list: &Value) -> Vec<QueueItem> {
    list.as_array()
        .into_iter()
        .flatten()
        .filter_map(|u| {
            let uri = u["item"]["uri"].as_str()?.to_string();
            if uri.is_empty() || uri.starts_with("spotify:meta:") || uri.starts_with("spotify:delimiter") {
                return None;
            }
            Some(QueueItem { uri, uid: u["uid"].as_str().unwrap_or_default().to_string(), queued: u["source"] == "queue" })
        })
        .collect()
}

/// Orden `set_queue`: la cola tal cual queda. Termina en el delimitador de página: sin él, Soloist
/// vuelve a añadir detrás lo que queda del contexto y se repiten canciones.
pub fn set_queue_cmd(next: &[QueueItem], prev: &[QueueItem]) -> Value {
    let track = |q: &QueueItem| {
        if q.queued {
            json!({"uri": q.uri, "uid": q.uid, "provider": "queue", "metadata": {"is_queued": "true"}})
        } else {
            json!({"uri": q.uri, "uid": q.uid, "provider": "context"})
        }
    };
    let mut next: Vec<Value> = next.iter().map(track).collect();
    next.push(json!({"uri": "spotify:delimiter", "uid": "delimiter0", "provider": "context", "metadata": {"hidden": "true", "iteration": "0"}}));
    json!({"command": {"endpoint": "set_queue", "next_tracks": next, "prev_tracks": prev.iter().map(track).collect::<Vec<_>>()}})
}

/// Qué reproducir con la orden `play` de Connect.
pub struct Play<'a> {
    /// Contexto (playlist, álbum…). Con `tracks` también, si las pistas son de él.
    pub context: Option<&'a str>,
    /// Pistas sueltas (sin contexto que las resuelva).
    pub tracks: Option<&'a [String]>,
    pub track_uri: Option<&'a str>,
    pub index: Option<u32>,
    pub shuffle: bool,
    /// `Some(ms)`: en pausa en ese punto (restaurar la sesión).
    pub paused_at: Option<u32>,
    /// Empezar sonando en ese punto (sin pausa).
    pub seek_to: Option<u32>,
}

pub fn play_cmd(p: &Play) -> Value {
    let uri = p.context.unwrap_or_default();
    // Con pistas propias, sin `url`: con ella el reproductor carga el contexto de esa dirección y
    // no nuestras pistas. Así, «Tus más escuchadas» de un artista (pistas propias con la uri del
    // artista) sonaban como sus populares: la segunda tuya era la segunda popular.
    let url = if uri.is_empty() || p.tracks.is_some() { String::new() } else { format!("context://{uri}") };
    let mut context = json!({"uri": uri, "url": url});
    if let Some(tracks) = p.tracks {
        context["pages"] = json!([{"tracks": tracks.iter().map(|u| json!({"uri": u})).collect::<Vec<_>>()}]);
    }
    let mut skip = serde_json::Map::new();
    // Con pistas propias, también por su uri: aunque el contexto cambiara, suena la pulsada.
    let picked = p.track_uri.or_else(|| p.tracks.zip(p.index).and_then(|(t, i)| t.get(i as usize)).map(String::as_str));
    if let Some(u) = picked {
        skip.insert("track_uri".into(), json!(u));
    }
    if let Some(i) = p.index {
        skip.insert("track_index".into(), json!(i));
    }
    let mut options = json!({
        "player_options_override": {"shuffling_context": p.shuffle, "repeating_context": false, "repeating_track": false},
    });
    if !skip.is_empty() {
        options["skip_to"] = Value::Object(skip);
    }
    if let Some(ms) = p.paused_at {
        options["initially_paused"] = json!(true);
        options["seek_to"] = json!(ms);
    } else if let Some(ms) = p.seek_to {
        options["seek_to"] = json!(ms);
    }
    json!({"command": {"endpoint": "play", "context": context, "play_origin": {"feature_identifier": "nanofy"}, "options": options}})
}

/// Manda una orden de Connect de nuestra sesión al dispositivo `to` (Soloist). Recién arrancado,
/// Spotify tarda unos segundos en registrarlo y contesta 404: se reintenta durante ~6 s.
pub async fn connect_command(session: &Session, to: &str, command: &Value) -> Result<(), String> {
    let endpoint = format!("/connect-state/v1/player/command/from/{}/to/{to}", session.device_id());
    let body = command.to_string();
    let mut attempt = 0;
    loop {
        match session.spclient().request_as_json(&http::Method::POST, &endpoint, Some(json_headers()), Some(&body)).await {
            Ok(_) => return Ok(()),
            // 404: Spotify aún no lo registró; 5xx: fallo pasajero de sus servidores.
            Err(e) if attempt < 6 && ["404", "500", "502", "503", "504"].iter().any(|c| e.to_string().contains(&format!("status code: {c}"))) => {
                attempt += 1;
                log::debug!("[soloist] Connect aún no conoce a Soloist (intento {attempt})");
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
            Err(e) => return Err(e.to_string()),
        }
    }
}

/// Trae a Soloist lo que suene en otro dispositivo de la cuenta.
pub async fn transfer_to(session: &Session, to: &str) -> Result<(), String> {
    session.spclient().transfer(to, to, None).await.map(|_| ()).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn auth_info_and_blob() {
        // El authInfo de un Soloist 1.3.10 de verdad (los dos últimos campos cambian en cada getInfo).
        let mut raw = Vec::new();
        pb_bytes(&mut raw, 1, b"0016d3bb-a70c-4ac0-8a78-2ee334237d27");
        pb_bytes(&mut raw, 2, b"334d00fed24f4e7b9abbe02ee28e0b5f");
        let mut dpop = Vec::new();
        pb_bytes(&mut dpop, 1, b"NsvzeoT07rkxdPed8x8sRiniwQm7yeLwWFypa0ifcks");
        pb_bytes(&mut dpop, 2, b"x9-_0Dw3uhSfLPO7A_UXn9C6G2wRTd8S1qCML1061UM");
        let mut info = Vec::new();
        pb_bytes(&mut info, 1, &dpop);
        pb_bytes(&mut raw, 3, &info);
        let b64 = base64::engine::general_purpose::STANDARD.encode(&raw);
        let a = parse_auth_info(&b64).unwrap();
        assert_eq!(a.id, "0016d3bb-a70c-4ac0-8a78-2ee334237d27");
        assert_eq!(a.jkt, "NsvzeoT07rkxdPed8x8sRiniwQm7yeLwWFypa0ifcks");
        assert_eq!(a.challenge, "x9-_0Dw3uhSfLPO7A_UXn9C6G2wRTd8S1qCML1061UM");
        assert!(parse_auth_info("no es base64!").is_none());

        let blob = base64::engine::general_purpose::STANDARD.decode(auth_token_blob("ID", "CODIGO")).unwrap();
        assert_eq!(blob, [&[0x0a, 2][..], b"ID", &[0x52, 8, 0x0a, 6], b"CODIGO"].concat());
    }

    #[test]
    fn queue_round_trip() {
        let v = json!([
            {"uid": "q0", "source": "queue", "item": {"uri": "spotify:track:a"}},
            {"uid": "x1", "source": "context", "item": {"uri": "spotify:track:b"}},
            {"uid": "node", "source": "context", "item": {"uri": "spotify:meta:node_rules_placeholder"}},
        ]);
        let items = queue_items(&v);
        assert_eq!(items.len(), 2);
        assert!(items[0].queued && !items[1].queued);
        let cmd = set_queue_cmd(&items, &[]);
        let next = cmd["command"]["next_tracks"].as_array().unwrap();
        assert_eq!(next.len(), 3);
        assert_eq!(next[0]["provider"], "queue");
        assert_eq!(next[0]["metadata"]["is_queued"], "true");
        assert_eq!(next[1]["uid"], "x1");
        assert_eq!(next[2]["uri"], "spotify:delimiter");
    }

    #[test]
    fn play_commands() {
        let c = play_cmd(&Play { context: Some("spotify:album:x"), tracks: None, track_uri: Some("spotify:track:t"), index: Some(4), shuffle: false, paused_at: None, seek_to: None });
        assert_eq!(c["command"]["context"]["url"], "context://spotify:album:x");
        assert_eq!(c["command"]["options"]["skip_to"]["track_index"], 4);
        assert_eq!(c["command"]["options"]["skip_to"]["track_uri"], "spotify:track:t");
        assert!(c["command"]["options"].get("initially_paused").is_none());
        let tracks = vec!["spotify:track:1".to_string(), "spotify:track:2".to_string()];
        let c = play_cmd(&Play { context: None, tracks: Some(&tracks), track_uri: None, index: Some(1), shuffle: true, paused_at: Some(5000), seek_to: None });
        assert_eq!(c["command"]["context"]["pages"][0]["tracks"][1]["uri"], "spotify:track:2");
        assert_eq!(c["command"]["options"]["initially_paused"], true);
        assert_eq!(c["command"]["options"]["seek_to"], 5000);
        assert_eq!(c["command"]["options"]["player_options_override"]["shuffling_context"], true);
        // Pistas propias con la uri de otro contexto («Tus más escuchadas» del artista): sin
        // dirección que el reproductor resuelva, y la pulsada también por su uri.
        let c = play_cmd(&Play { context: Some("spotify:artist:a"), tracks: Some(&tracks), track_uri: None, index: Some(1), shuffle: false, paused_at: None, seek_to: None });
        assert_eq!(c["command"]["context"]["uri"], "spotify:artist:a");
        assert_eq!(c["command"]["context"]["url"], "");
        assert_eq!(c["command"]["options"]["skip_to"]["track_uri"], "spotify:track:2");
        assert_eq!(c["command"]["options"]["skip_to"]["track_index"], 1);
    }

    #[test]
    fn settings_bodies() {
        let b = device_settings_body("dev", &DeviceSettings { quality: AudioQuality::Hifi, normalize: true, normalize_level: 1 });
        assert_eq!(b["field"][0]["value"]["int_value"], 5);
        assert_eq!(b["field"][1]["id"], "NORMALIZE");
        let u = user_settings_body(true, 0);
        assert_eq!(u["user_settings"][1]["value"]["bool_value"], false);
    }
}
