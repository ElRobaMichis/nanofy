//! El proceso de Soloist: arranque, su registro (sin la clave) y lo que se aprende de él.

use std::io::{BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Tope del registro de Soloist; al pasarlo se rota a `soloist.log.1`.
const LOG_MAX: u64 = 8 << 20;

/// Lo que interesa de una línea del registro de Soloist (con `-v`).
#[derive(Debug, Clone, PartialEq)]
pub enum Fact {
    /// Puerto del servicio ZeroConf (el de `getInfo`/`addUser`).
    Zeroconf(u16),
    /// Códec de la canción que empieza a sonar («vorbis», «flac»…).
    Codec(String),
    /// Bits por segundo del archivo (0 en los de tasa variable, como FLAC).
    Bitrate(u32),
    SampleRate(u32),
    /// Lo que suena ahora (cada 10 s y al empezar).
    Playing(String),
    /// Días de vida que le quedan a la build.
    Expires(i64),
    /// Soloist rechaza la clave.
    BadKey,
    LoggedIn,
}

/// El texto de una línea, sin la hora, el nivel ni la referencia del código:
/// `20:31:10.423 I [/f:347                          ]     codec: vorbis` → `    codec: vorbis`.
fn message(line: &str) -> &str {
    match line.find("] ") {
        Some(i) if line[..i].contains(" [") => &line[i + 2..],
        _ => line,
    }
}

pub fn parse_line(line: &str) -> Option<Fact> {
    let msg = message(line);
    let trimmed = msg.trim();
    if let Some(rest) = trimmed.strip_prefix("Started ZeroConf service on port ") {
        return rest.split_whitespace().next()?.parse().ok().map(Fact::Zeroconf);
    }
    if let Some(rest) = trimmed.strip_prefix("codec: ") {
        return Some(Fact::Codec(rest.trim().to_ascii_lowercase()));
    }
    if let Some(rest) = trimmed.strip_prefix("bitrate: ") {
        return rest.split_whitespace().next()?.parse().ok().map(Fact::Bitrate);
    }
    if let Some(rest) = trimmed.strip_prefix("sample rate: ") {
        return rest.split_whitespace().next()?.parse().ok().map(Fact::SampleRate);
    }
    if let Some(rest) = trimmed.strip_prefix("playing spotify:") {
        let uri = rest.split_whitespace().next()?;
        return Some(Fact::Playing(format!("spotify:{uri}")));
    }
    if let Some(rest) = trimmed.strip_prefix("client expires in ") {
        return rest.split_whitespace().next()?.parse().ok().map(Fact::Expires);
    }
    if trimmed.starts_with("login failed: make sure --api-key is valid") {
        return Some(Fact::BadKey);
    }
    if trimmed.starts_with("logged in as ") {
        return Some(Fact::LoggedIn);
    }
    None
}

/// Cómo arrancar Soloist.
pub struct Spawn<'a> {
    pub exe: &'a Path,
    pub name: &'a str,
    pub key: &'a str,
    pub data: &'a Path,
    pub log: &'a Path,
    pub cache_mb: u64,
    pub volume: u8,
}

pub struct Process {
    child: Child,
    pub pid: u32,
    data: PathBuf,
}

impl Process {
    /// Arranca Soloist escuchando solo en 127.0.0.1 (puerto libre que elige el sistema). Cada
    /// línea de su salida va al registro (sin la clave) y a `on_fact` si dice algo útil.
    pub fn spawn(s: &Spawn, on_fact: impl Fn(Fact) + Send + Sync + 'static) -> Result<Self, String> {
        std::fs::create_dir_all(s.data).map_err(|e| e.to_string())?;
        // El puerto anterior no vale: Soloist escribe el nuevo al estar listo.
        let _ = std::fs::remove_file(s.data.join("ws.port"));
        let _ = std::fs::remove_file(s.data.join("ws.addr"));
        let mut cmd = Command::new(s.exe);
        cmd.arg("-n")
            .arg(s.name)
            .arg("-k")
            .arg(s.key)
            .arg("-D")
            .arg(s.data)
            .arg("-z")
            .arg(s.cache_mb.max(100).to_string())
            .arg("-i")
            .arg(s.volume.min(100).to_string())
            .arg("-w")
            .arg("127.0.0.1:0")
            .arg("-v")
            .current_dir(s.data)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        super::install::no_window(&mut cmd);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        let pid = child.id();
        tie_to_us(&child);
        let log = Arc::new(Mutex::new(LogFile::open(s.log)));
        let on_fact = Arc::new(on_fact);
        let key = s.key.to_string();
        let streams: Vec<Box<dyn std::io::Read + Send>> = [
            child.stdout.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
            child.stderr.take().map(|o| Box::new(o) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        .collect();
        for stream in streams {
            let (log, on_fact, key) = (log.clone(), on_fact.clone(), key.clone());
            let _ = std::thread::Builder::new().name("soloist-log".into()).spawn(move || {
                let reader = std::io::BufReader::new(stream);
                for line in reader.split(b'\n').map_while(Result::ok) {
                    let line = String::from_utf8_lossy(&line);
                    let line = redact(line.trim_end_matches('\r'), &key);
                    if let Ok(mut l) = log.lock() {
                        l.write(&line);
                    }
                    if let Some(f) = parse_line(&line) {
                        on_fact(f);
                    }
                }
            });
        }
        Ok(Self { child, pid, data: s.data.to_path_buf() })
    }

    /// Espera a que Soloist publique el puerto de su WebSocket (`ws.port`).
    pub fn wait_port(&mut self, timeout: Duration) -> Result<u16, String> {
        let start = Instant::now();
        loop {
            if let Ok(Some(st)) = self.child.try_wait() {
                return Err(format!("Soloist terminó al arrancar ({st})"));
            }
            if let Some(p) = std::fs::read_to_string(self.data.join("ws.port")).ok().and_then(|s| s.trim().parse().ok()) {
                return Ok(p);
            }
            if start.elapsed() > timeout {
                return Err("Soloist no abrió su conexión local a tiempo".into());
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    pub fn alive(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    /// Lo para. Su sesión queda guardada en su carpeta de datos y vuelve al arrancar.
    pub fn stop(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(self.data.join("ws.port"));
        let _ = std::fs::remove_file(self.data.join("ws.addr"));
    }
}

/// Quita la clave de una línea antes de guardarla.
fn redact(line: &str, key: &str) -> String {
    if key.len() >= 8 && line.contains(key) {
        line.replace(key, "«clave»")
    } else {
        line.to_string()
    }
}

struct LogFile {
    path: PathBuf,
    file: Option<std::fs::File>,
    size: u64,
}

impl LogFile {
    fn open(path: &Path) -> Self {
        let _ = std::fs::rename(path, path.with_extension("log.1"));
        Self { path: path.to_path_buf(), file: std::fs::File::create(path).ok(), size: 0 }
    }

    fn write(&mut self, line: &str) {
        if self.size > LOG_MAX {
            let _ = std::fs::rename(&self.path, self.path.with_extension("log.1"));
            self.file = std::fs::File::create(&self.path).ok();
            self.size = 0;
        }
        if let Some(f) = &mut self.file {
            let _ = writeln!(f, "{line}");
            self.size += line.len() as u64 + 1;
        }
    }
}

/// Windows: Soloist va en un «job» que el sistema cierra con Nanofy, así no queda suelto aunque
/// Nanofy se cierre de golpe. En otros sistemas lo para `Process::stop`.
#[cfg(windows)]
fn tie_to_us(child: &Child) {
    use std::os::windows::io::AsRawHandle;
    use windows::Win32::Foundation::HANDLE;
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
        JobObjectExtendedLimitInformation, SetInformationJobObject,
    };
    static JOB: std::sync::OnceLock<usize> = std::sync::OnceLock::new();
    let job = *JOB.get_or_init(|| unsafe {
        let Ok(job) = CreateJobObjectW(None, None) else { return 0 };
        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let _ = SetInformationJobObject(
            job,
            JobObjectExtendedLimitInformation,
            &info as *const _ as *const std::ffi::c_void,
            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
        );
        // El handle no se cierra nunca: lo cierra el sistema al terminar Nanofy.
        job.0 as usize
    });
    if job != 0 {
        unsafe {
            let _ = AssignProcessToJobObject(HANDLE(job as _), HANDLE(child.as_raw_handle() as _));
        }
    }
}

#[cfg(not(windows))]
fn tie_to_us(_child: &Child) {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn facts() {
        let l = |s: &str| parse_line(s);
        assert_eq!(l("19:42:00.402 I [/f:52                           ] Started ZeroConf service on port 50945 path /zc"), Some(Fact::Zeroconf(50945)));
        assert_eq!(l("20:21:52.150 I [/f:347                          ]     codec: vorbis"), Some(Fact::Codec("vorbis".into())));
        assert_eq!(l("20:21:52.150 I [/f:348                          ]     bitrate: 160000 bits/s"), Some(Fact::Bitrate(160_000)));
        assert_eq!(l("20:21:52.150 I [/f:349                          ]     sample rate: 44100 Hz"), Some(Fact::SampleRate(44_100)));
        assert_eq!(
            l(r#"20:21:51.779 I [/f:81                           ] playing spotify:track:4cOdK2wGLETKBW3PvgPWqT "Never Gonna Give You Up" by "Rick Astley" [0:00 / 3:34]"#),
            Some(Fact::Playing("spotify:track:4cOdK2wGLETKBW3PvgPWqT".into()))
        );
        assert_eq!(l("19:42:00.350 I [/f:128                          ] client expires in 89 days"), Some(Fact::Expires(89)));
        assert_eq!(l("19:57:57.037 W [/f:565                          ] login failed: make sure --api-key is valid"), Some(Fact::BadKey));
        assert_eq!(l("20:17:14.243 I [/f:415                          ] logged in as abc"), Some(Fact::LoggedIn));
        assert_eq!(l("20:21:52.155 I [/f:121                          ] AudioRendererImpl format [32-bit-float-pcm, 44100 Hz]"), None);
        assert_eq!(l("FileStreamer file average bitrate: 0"), None);
    }

    #[test]
    fn key_never_in_log() {
        assert_eq!(redact("args -k spak_SECRETO123 -n x", "spak_SECRETO123"), "args -k «clave» -n x");
        assert_eq!(redact("nada", "spak_SECRETO123"), "nada");
    }
}
