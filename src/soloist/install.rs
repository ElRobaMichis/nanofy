//! Descarga e instalación de Soloist desde el servidor de Spotify, versión y caducidad.
//!
//! Spotify publica una única build por plataforma en `soloist-builds.spotifycdn.com` y cada build
//! caduca a los 90 días de su fecha. Nanofy no la incluye ni la redistribuye: la baja el propio
//! usuario al activar Soloist. Cada versión queda en su carpeta (`builds/<versión>`) y `current`
//! dice cuál usar; así una actualización no toca la que está sonando.

use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use crate::i18n::t;

const CDN: &str = "https://soloist-builds.spotifycdn.com/";
/// Las builds caducan a los 90 días de su fecha (la imprime `soloist -V`).
pub const LIFETIME_DAYS: i64 = 90;
/// En sus últimos 30 días se busca a diario una build más nueva.
pub const RENEW_WITHIN_DAYS: i64 = 30;
/// Tope de la descarga: el zip de Windows ronda los 10 MB.
const MAX_DOWNLOAD: u64 = 200 << 20;

/// El archivo de esta plataforma en el servidor de Spotify. `None`: Spotify no publica Soloist
/// para ella (Mac con Intel, Windows en ARM…).
pub fn asset_name() -> Option<&'static str> {
    match (std::env::consts::OS, std::env::consts::ARCH) {
        ("windows", "x86_64") => Some("soloist_release_windows_x86_64.zip"),
        ("linux", "x86_64") => Some("soloist_release_x86_64.tar.gz"),
        ("macos", "aarch64") => Some("soloist_release_osx_arm64.tar.gz"),
        _ => None,
    }
}

pub fn supported() -> bool {
    asset_name().is_some()
}

fn exe_name() -> &'static str {
    if cfg!(windows) {
        "soloist.exe"
    } else {
        "soloist"
    }
}

/// Carpetas de Soloist dentro de las de Nanofy.
#[derive(Clone, Debug)]
pub struct Dirs {
    pub root: PathBuf,
}

impl Dirs {
    pub fn new(paths: &crate::config::Paths) -> Self {
        Self { root: paths.state_dir.join("soloist") }
    }
    pub fn builds(&self) -> PathBuf {
        self.root.join("builds")
    }
    /// Datos de Soloist: su sesión vinculada, sus ajustes y su caché.
    pub fn data(&self) -> PathBuf {
        self.root.join("data")
    }
    pub fn log(&self) -> PathBuf {
        self.root.join("soloist.log")
    }
    pub fn key(&self) -> PathBuf {
        self.root.join("key.bin")
    }
    fn current_file(&self) -> PathBuf {
        self.root.join("current")
    }
    fn etag_file(&self) -> PathBuf {
        self.root.join("etag")
    }
}

/// Una build instalada.
#[derive(Clone, Debug, PartialEq)]
pub struct Build {
    pub exe: PathBuf,
    /// «1.3.10.55».
    pub version: String,
    /// Fecha de la build (año, mes, día): de ella sale la caducidad.
    pub date: (i32, u32, u32),
}

impl Build {
    /// Días que le quedan (negativo: ya caducó).
    pub fn days_left(&self) -> i64 {
        days_left(self.date, today())
    }
}

/// La build en uso, si está instalada y su ejecutable sigue ahí.
pub fn current(dirs: &Dirs) -> Option<Build> {
    let name = std::fs::read_to_string(dirs.current_file()).ok()?;
    let exe = dirs.builds().join(name.trim()).join(exe_name());
    if !exe.is_file() {
        return None;
    }
    let (version, date) = exe_version(&exe).ok()?;
    Some(Build { exe, version, date })
}

/// Versión y fecha de una build, con `soloist -V`:
/// `soloist 1.3.10.55 build 1794247288 (20261109) (g19412df6ea) (windows/x86_64)`.
///
/// Lanzar el proceso cuesta decenas de ms (más si el antivirus lo mira) y se pedía varias veces
/// en el arranque, antes de enseñar la ventana, y luego cada 90 s. El resultado se recuerda en
/// memoria y en un fichero junto al ejecutable, ligado a su tamaño y fecha de modificación: si
/// el ejecutable cambia, se vuelve a preguntar.
pub fn exe_version(exe: &Path) -> Result<(String, (i32, u32, u32)), String> {
    use std::collections::HashMap;
    use std::sync::{Mutex, OnceLock};
    static MEMO: OnceLock<Mutex<HashMap<(PathBuf, String), (String, (i32, u32, u32))>>> = OnceLock::new();
    let stamp = std::fs::metadata(exe).ok().map(|m| {
        let mtime = m.modified().ok().and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok()).map_or(0, |d| d.as_nanos());
        format!("{} {mtime}", m.len())
    });
    let memo = MEMO.get_or_init(Default::default);
    let key = stamp.as_ref().map(|s| (exe.to_path_buf(), s.clone()));
    if let Some(hit) = key.as_ref().and_then(|k| memo.lock().unwrap_or_else(|p| p.into_inner()).get(k).cloned()) {
        return Ok(hit);
    }
    let sidecar = exe.with_extension("version");
    let from_disk = stamp.as_ref().and_then(|s| {
        let text = std::fs::read_to_string(&sidecar).ok()?;
        let (first, rest) = text.split_once('\n')?;
        (first == s).then(|| parse_version(rest)).flatten()
    });
    let found = match from_disk {
        Some(v) => v,
        None => {
            let mut cmd = std::process::Command::new(exe);
            cmd.arg("-V").stdin(std::process::Stdio::null());
            no_window(&mut cmd);
            let out = cmd.output().map_err(|e| e.to_string())?;
            let text = String::from_utf8_lossy(&out.stdout).to_string() + &String::from_utf8_lossy(&out.stderr);
            let v = parse_version(&text).ok_or_else(|| format!("versión no reconocida: {}", text.trim()))?;
            if let Some(s) = &stamp {
                let line = text.lines().find(|l| l.trim_start().starts_with("soloist ")).unwrap_or_default();
                let _ = std::fs::write(&sidecar, format!("{s}\n{}\n", line.trim()));
            }
            v
        }
    };
    if let Some(k) = key {
        memo.lock().unwrap_or_else(|p| p.into_inner()).insert(k, found.clone());
    }
    Ok(found)
}

/// Saca la versión y la fecha de la salida de `soloist -V`.
pub fn parse_version(text: &str) -> Option<(String, (i32, u32, u32))> {
    let line = text.lines().find(|l| l.trim_start().starts_with("soloist "))?;
    let mut words = line.split_whitespace();
    words.next()?;
    let version = words.next()?.to_string();
    let date = line.split(['(', ')']).map(str::trim).find(|w| w.len() == 8 && w.bytes().all(|b| b.is_ascii_digit()))?;
    let (y, m, d) = (date[..4].parse().ok()?, date[4..6].parse().ok()?, date[6..].parse().ok()?);
    ((1..=12).contains(&m) && (1..=31).contains(&d)).then_some((version, (y, m, d)))
}

/// Días desde 1970-01-01 de una fecha del calendario gregoriano (algoritmo de Howard Hinnant).
fn days_from_civil((y, m, d): (i32, u32, u32)) -> i64 {
    let y = if m <= 2 { y - 1 } else { y } as i64;
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let m = m as i64;
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Días de vida que le quedan a una build de fecha `date` el día `today` (días desde 1970).
pub fn days_left(date: (i32, u32, u32), today: i64) -> i64 {
    LIFETIME_DAYS - (today - days_from_civil(date))
}

fn today() -> i64 {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    (secs / 86_400) as i64
}

#[cfg(windows)]
pub(super) fn no_window(cmd: &mut std::process::Command) {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    cmd.creation_flags(CREATE_NO_WINDOW);
}

#[cfg(not(windows))]
pub(super) fn no_window(_cmd: &mut std::process::Command) {}

fn agent() -> ureq::Agent {
    ureq::Agent::new_with_config(
        ureq::Agent::config_builder()
            .timeout_connect(Some(Duration::from_secs(15)))
            .timeout_recv_response(Some(Duration::from_secs(30)))
            .timeout_recv_body(Some(Duration::from_secs(600)))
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

fn url() -> Result<String, String> {
    asset_name()
        .map(|a| format!("{CDN}{a}"))
        .ok_or_else(|| t("Spotify no publica Soloist para este sistema").to_string())
}

/// Marca de la build publicada ahora (su ETag), para saber sin bajarla si cambió.
pub fn remote_tag() -> Result<String, String> {
    let resp = agent().head(&url()?).call().map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("HTTP {}", resp.status().as_u16()));
    }
    Ok(resp
        .headers()
        .get("ETag")
        .or_else(|| resp.headers().get("Last-Modified"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string())
}

/// Marca de la última build descargada.
pub fn local_tag(dirs: &Dirs) -> Option<String> {
    std::fs::read_to_string(dirs.etag_file()).ok().map(|s| s.trim().to_string())
}

/// Baja la build publicada, la instala en su carpeta y la deja como la que se usa. `progress`
/// recibe lo descargado y el total (si se sabe). No toca la build que esté sonando.
pub fn download(dirs: &Dirs, cancel: &AtomicBool, progress: &mut dyn FnMut(u64, Option<u64>)) -> Result<Build, String> {
    let url = url()?;
    std::fs::create_dir_all(dirs.builds()).map_err(|e| e.to_string())?;
    let mut resp = agent().get(&url).call().map_err(|e| tr!("Sin conexión con Spotify ({})", e))?;
    if !resp.status().is_success() {
        return Err(tr!("Spotify respondió HTTP {}", resp.status().as_u16()));
    }
    let tag = resp
        .headers()
        .get("ETag")
        .or_else(|| resp.headers().get("Last-Modified"))
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default()
        .to_string();
    let total = resp
        .headers()
        .get("Content-Length")
        .and_then(|v| v.to_str().ok())
        .and_then(|s| s.parse::<u64>().ok());
    let part = dirs.builds().join(format!("download-{}.part", std::process::id()));
    let result = (|| {
        let mut file = std::fs::File::create(&part).map_err(|e| e.to_string())?;
        let mut reader = resp.body_mut().as_reader();
        let mut buf = vec![0u8; 64 * 1024];
        let mut done = 0u64;
        progress(0, total);
        loop {
            if cancel.load(Ordering::Relaxed) {
                return Err(t("Descarga cancelada").to_string());
            }
            let n = reader.read(&mut buf).map_err(|e| tr!("Descarga interrumpida: {}", e))?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n]).map_err(|e| e.to_string())?;
            done += n as u64;
            if done > MAX_DOWNLOAD {
                return Err(t("La descarga es mayor de lo esperado y se descartó").to_string());
            }
            progress(done, total);
        }
        if let Some(t) = total.filter(|t| done < *t) {
            return Err(tr!("Descarga incompleta ({} de {} bytes)", done, t));
        }
        drop(file);
        install(dirs, &part)
    })();
    let _ = std::fs::remove_file(&part);
    let build = result?;
    let _ = std::fs::write(dirs.etag_file(), tag);
    Ok(build)
}

/// Desempaqueta la descarga en una carpeta nueva, comprueba que el ejecutable arranca y dice su
/// versión, y la deja como la que se usa.
fn install(dirs: &Dirs, archive: &Path) -> Result<Build, String> {
    let tmp = dirs.builds().join(format!("tmp-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;
    let result = (|| {
        if archive_is_zip(archive) {
            unzip(archive, &tmp)?;
        } else {
            untar(archive, &tmp)?;
        }
        let exe = find_exe(&tmp).ok_or_else(|| t("La descarga no trae el programa de Soloist").to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755));
        }
        let (version, date) = exe_version(&exe)?;
        // Todo lo que trae (avisos de licencia incluidos) va junto, en la carpeta de la versión.
        let folder = exe.parent().unwrap_or(&tmp).to_path_buf();
        let target = dirs.builds().join(&version);
        if target.exists() {
            // La misma versión otra vez (reinstalar): se sustituye si no está en uso.
            let aside = dirs.builds().join(format!("old-{}-{}", version, std::process::id()));
            if std::fs::rename(&target, &aside).is_ok() {
                let _ = std::fs::remove_dir_all(&aside);
            }
        }
        if !target.exists() {
            std::fs::rename(&folder, &target).map_err(|e| e.to_string())?;
        }
        std::fs::write(dirs.current_file(), &version).map_err(|e| e.to_string())?;
        Ok(Build { exe: target.join(exe_name()), version, date })
    })();
    let _ = std::fs::remove_dir_all(&tmp);
    result
}

fn archive_is_zip(path: &Path) -> bool {
    let mut magic = [0u8; 2];
    std::fs::File::open(path).and_then(|mut f| f.read_exact(&mut magic)).is_ok() && &magic == b"PK"
}

fn unzip(archive: &Path, out: &Path) -> Result<(), String> {
    let file = std::fs::File::open(archive).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i).map_err(|e| e.to_string())?;
        // Solo rutas dentro de la carpeta: nada de «..» ni rutas absolutas.
        let Some(rel) = entry.enclosed_name() else { continue };
        let dest = out.join(rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&dest).map_err(|e| e.to_string())?;
            continue;
        }
        if let Some(parent) = dest.parent() {
            std::fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut f = std::fs::File::create(&dest).map_err(|e| e.to_string())?;
        std::io::copy(&mut entry.by_ref().take(MAX_DOWNLOAD), &mut f).map_err(|e| e.to_string())?;
    }
    Ok(())
}

/// Linux y macOS: el `tar` del sistema (sin enlaces ni rutas fuera de la carpeta).
fn untar(archive: &Path, out: &Path) -> Result<(), String> {
    let list = std::process::Command::new("tar")
        .arg("-tzf")
        .arg(archive)
        .output()
        .map_err(|e| tr!("No se pudo ejecutar tar: {}", e))?;
    for name in String::from_utf8_lossy(&list.stdout).lines() {
        if name.starts_with('/') || name.split('/').any(|c| c == "..") {
            return Err(t("La descarga trae rutas no válidas").to_string());
        }
    }
    let st = std::process::Command::new("tar")
        .arg("-xzf")
        .arg(archive)
        .arg("-C")
        .arg(out)
        .status()
        .map_err(|e| tr!("No se pudo ejecutar tar: {}", e))?;
    if !st.success() {
        return Err(t("No se pudo descomprimir Soloist").to_string());
    }
    Ok(())
}

fn find_exe(dir: &Path) -> Option<PathBuf> {
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).ok()?.flatten() {
            let p = e.path();
            if e.file_type().map(|t| t.is_symlink()).unwrap_or(true) {
                continue;
            }
            if p.is_dir() {
                stack.push(p);
            } else if p.file_name().is_some_and(|n| n == exe_name()) {
                return Some(p);
            }
        }
    }
    None
}

/// Borra las builds que ya no se usan (no la actual ni la que esté abierta: en Windows su
/// carpeta no se deja borrar).
pub fn prune(dirs: &Dirs, keep: &str) {
    let Ok(rd) = std::fs::read_dir(dirs.builds()) else { return };
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if name != keep && e.path().is_dir() {
            let _ = std::fs::remove_dir_all(e.path());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_line() {
        let out = "soloist 1.3.10.55 build 1794247288 (20261109) (g19412df6ea) (windows/x86_64)\n";
        assert_eq!(parse_version(out), Some(("1.3.10.55".to_string(), (2026, 11, 9))));
        assert_eq!(parse_version("algo\nsoloist 2.0.1 build 1 (20270131) (x)"), Some(("2.0.1".to_string(), (2027, 1, 31))));
        assert_eq!(parse_version("soloist 1.0 build 1 (20261399)"), None);
        assert_eq!(parse_version(""), None);
    }

    #[test]
    fn expiry() {
        let build = (2026, 11, 9);
        let day0 = days_from_civil(build);
        assert_eq!(days_left(build, day0), 90);
        assert_eq!(days_left(build, day0 + 89), 1);
        assert_eq!(days_left(build, day0 + 91), -1);
        assert_eq!(days_from_civil((1970, 1, 1)), 0);
        assert_eq!(days_from_civil((2000, 3, 1)), 11_017);
    }
}
