//! Spotify Soloist como motor de audio opcional: el reproductor oficial de Spotify Connect sin
//! interfaz (el mismo motor que sus apps: sin pérdida donde Spotify lo ofrece, sus claves y su
//! caché). Nanofy lo descarga de Spotify, lo arranca oculto, lo vincula a la cuenta sin la app de
//! Spotify y lo maneja como si fuera su propio reproductor: la interfaz recibe los mismos eventos
//! que con el integrado (librespot), que queda de mando oculto y de respaldo si Soloist falla.

pub mod install;
pub mod key;
mod process;
pub mod web;
mod ws;

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use librespot_core::session::Session;
use serde_json::{json, Value};

use crate::backend::{Cmd, Event};
use crate::bus::{Msg, UiTx};
use crate::config::Settings;
use crate::i18n::t;
use crate::model::{AudioInfo, NowPlaying};

use install::{Build, Dirs};
use process::{Fact, Process};
use web::QueueItem;
use ws::Ws;

/// Donde cada usuario saca su clave personal de Soloist.
pub const KEY_URL: &str = "https://developer.spotify.com/dashboard/soloist";

/// Reinicios seguidos antes de rendirse y volver al reproductor integrado (tras 2, 10 y 30 s).
const RESTART_DELAYS: [u64; 3] = [2, 10, 30];
/// Cada cuánto se mira el dispositivo de salida predeterminado de Windows (ver `DefaultWatch`).
const DEFAULT_POLL: Duration = Duration::from_secs(1);
/// Cuánto debe durar un predeterminado nuevo para tomarlo en serio: al conectar unos auriculares
/// Bluetooth Windows puede pasar por varios antes de quedarse con uno.
const DEFAULT_STABLE: Duration = Duration::from_millis(1500);

/// Sigue el dispositivo de salida predeterminado y dice cuándo mudar Soloist a uno nuevo.
#[derive(Default)]
struct DefaultWatch {
    known: Option<String>,
    candidate: Option<(String, Instant)>,
}

impl DefaultWatch {
    /// Con el predeterminado de ahora (`current`), `(de, a)` si hay que mudarse: el nuevo lleva
    /// `DEFAULT_STABLE` y el anterior sigue conectado (`present`). Si el anterior desapareció
    /// (se fueron los auriculares) no hace falta: Soloist se pasa solo al ver que muere.
    fn observe(&mut self, current: Option<String>, now: Instant, present: impl Fn(&str) -> bool) -> Option<(String, String)> {
        let current = current?;
        let Some(known) = &self.known else {
            self.known = Some(current);
            return None;
        };
        if *known == current {
            self.candidate = None;
            return None;
        }
        match &self.candidate {
            Some((c, since)) if *c == current => {
                if now.duration_since(*since) < DEFAULT_STABLE {
                    return None;
                }
            }
            _ => {
                self.candidate = Some((current, now));
                return None;
            }
        }
        self.candidate = None;
        let from = self.known.replace(current.clone()).unwrap_or_default();
        present(&from).then_some((from, current))
    }
}
/// Lo que se espera, como poco, a que una carga recién pedida cambie el estado de Soloist.
const LOAD_SETTLE: Duration = Duration::from_millis(600);
/// Vacío más que esto tras pedirle una carga: no la encontró.
const LOAD_EMPTY: Duration = Duration::from_millis(2500);
/// Lo que puede tardar Soloist en iniciar sesión tras arrancar o vincularse.
const LOGIN_WAIT: Duration = Duration::from_secs(25);

/// En qué está el motor Soloist.
#[derive(Clone, Debug, PartialEq, Default)]
pub enum Phase {
    /// Apagado (el integrado reproduce).
    #[default]
    Off,
    Downloading { done: u64, total: Option<u64> },
    Starting,
    /// Vinculándolo a la cuenta.
    Pairing,
    Ready,
    Restarting { attempt: u32 },
    /// No funciona: suena el integrado. `message` dice por qué.
    Failed,
}

/// Lo que la interfaz enseña de Soloist.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct Status {
    pub phase: Phase,
    pub supported: bool,
    pub has_key: bool,
    pub version: Option<String>,
    pub days_left: Option<i64>,
    /// Su id en Spotify Connect (cuando está listo): para la interfaz, «este equipo».
    pub device_id: Option<String>,
    pub message: Option<String>,
}

/// Órdenes de la interfaz para el motor (`Cmd::Soloist`).
#[derive(Clone, Debug)]
pub enum SoloistCmd {
    /// Activar Soloist; con `key`, guardarla antes (sustituye la anterior).
    Enable { key: Option<String> },
    /// Volver al integrado (la clave y la vinculación se quedan para la próxima vez).
    Disable,
    /// Volver a intentarlo tras un fallo.
    Retry,
    /// Bajar ahora la build publicada.
    Update,
    /// Olvidar la clave.
    ForgetKey,
    /// Fundido y gapless son de la cuenta en Spotify (todos sus dispositivos): solo se escriben
    /// cuando el usuario los cambia.
    Account { gapless: bool, crossfade_ms: u32 },
}

/// Cambios en la cola de Soloist (`Cmd::QueueEdit`). Con el integrado no llegan.
#[derive(Clone, Debug)]
pub enum QueueEdit {
    /// Añadir una canción (por la API local de Soloist).
    Add { uri: String },
    Remove { uri: String },
    /// Quita lo añadido a mano.
    Clear,
    /// Quita lo que queda de la lista en curso (lo añadido a mano sigue).
    DropContext,
}

/// Lo que se sabe de lo que suena en Soloist (para traducir sus avisos y retomar tras un reinicio).
#[derive(Default)]
struct Mirror {
    now: Option<NowPlaying>,
    context: Option<String>,
    status: String,
    position_ms: u32,
    position_at: Option<Instant>,
    volume: Option<u8>,
    shuffle: Option<bool>,
    repeat: Option<(bool, bool)>,
    next: Vec<QueueItem>,
    prev: Vec<QueueItem>,
    /// Es el dispositivo activo de la cuenta (avisos `device_changed` y `playback_state`).
    active: bool,
    /// Lo que va contando su registro de la canción que empieza: códec y bits por segundo.
    codec: Option<String>,
    bitrate: Option<u32>,
}

impl Mirror {
    fn position(&self) -> u32 {
        match (self.status.as_str(), self.position_at) {
            ("playing", Some(at)) => self.position_ms.saturating_add(at.elapsed().as_millis() as u32),
            _ => self.position_ms,
        }
    }
}

/// Lo último que Soloist tuvo cargado. Sobrevive a que se quede vacío y a sus reinicios: con ello
/// «reproducir» siempre tiene qué reproducir y una canción que ya no está en su playlist se retoma.
#[derive(Clone, Debug, PartialEq)]
struct Kept {
    now: String,
    context: Option<String>,
    /// Las siguientes del contexto (lo añadido a mano sigue en la cola de la cuenta).
    next: Vec<String>,
    position_ms: u32,
    duration_ms: u32,
}

impl Kept {
    /// Lo que hay cargado ahora, o `None` si no hay nada (vale lo anterior). Al vaciarse, la cola y
    /// el contexto pueden llegar vacíos antes que el estado: con la misma canción no borran.
    fn of(m: &Mirror, prev: Option<&Kept>) -> Option<Kept> {
        if m.status.is_empty() || m.status == "idle" {
            return None;
        }
        let now = m.now.as_ref()?;
        let prev = prev.filter(|p| p.now == now.uri);
        let mut next: Vec<String> = m.next.iter().filter(|q| !q.queued).map(|q| q.uri.clone()).collect();
        let mut context = m.context.clone().filter(|c| !c.is_empty());
        if let Some(p) = prev {
            if next.is_empty() {
                next = p.next.clone();
            }
            context = context.or_else(|| p.context.clone());
        }
        Some(Kept { now: now.uri.clone(), context, next, position_ms: m.position(), duration_ms: now.duration_ms })
    }

    /// Todo ello como lista de pistas propia, que no depende de lo que traiga hoy el contexto.
    fn tracks(&self) -> Vec<String> {
        std::iter::once(&self.now).chain(self.next.iter().skip_while(|u| **u == self.now)).cloned().collect()
    }

    /// Dónde seguir: en su punto, o desde el principio si ya había terminado.
    fn start_at(&self) -> u32 {
        if self.duration_ms > 0 && self.position_ms.saturating_add(2000) >= self.duration_ms { 0 } else { self.position_ms }
    }
}

struct State {
    status: Status,
    proc: Option<Process>,
    ws: Option<Ws>,
    zc_port: Option<u16>,
    logged_in: Option<bool>,
    bad_key: bool,
    session: Option<Session>,
    settings: Settings,
    /// Volumen de la interfaz (0..=65535) para arrancar y reaplicar.
    volume: u16,
    mirror: Mirror,
    /// La carga pedida mientras arrancaba: se hace al quedar listo.
    pending: Option<Cmd>,
    /// Lo que sonaba al caerse, para retomarlo al volver.
    resume: Option<Cmd>,
    /// La misma carga que `pending` (la de `remember_resume`) sin depender del contexto.
    fallback: Option<Cmd>,
    kept: Option<Kept>,
    queue_waiters: Vec<tokio::sync::oneshot::Sender<Value>>,
    /// Se pidió la cola entera: la próxima lista es completa aunque traiga 10.
    full_queue_pending: bool,
}

struct Inner {
    dirs: Dirs,
    ui: UiTx,
    st: Mutex<State>,
    /// Se quiere Soloist en marcha (ajuste activado y sin rendirse).
    wanted: AtomicBool,
    /// Generación del proceso: los avisos de uno anterior se ignoran.
    gen: AtomicU64,
    wake: tokio::sync::Notify,
    cancel_download: AtomicBool,
    /// Al abrir con Soloist ya activado, el integrado arranca oculto desde el principio; al
    /// activarlo desde Ajustes, sigue sonando hasta que Soloist esté listo.
    hidden_from_start: AtomicBool,
    /// Para avisar al backend de que el integrado debe cambiar de modo (`Cmd::EngineMode`).
    backend: Mutex<Option<tokio::sync::mpsc::UnboundedSender<Cmd>>>,
    /// Último modo avisado.
    last_hide: AtomicBool,
    jobs: Mutex<Option<tokio::sync::mpsc::UnboundedSender<(Job, Session)>>>,
    /// Ya se volvieron a escribir sus ajustes al activarse (con este proceso).
    settings_applied: AtomicBool,
    /// El runtime del backend: los hilos del WebSocket y del registro no son de tokio.
    rt: Mutex<Option<tokio::runtime::Handle>>,
    /// Sube con cada «actívalo» o «reintenta»: el fallo de un intento anterior (con otra clave)
    /// no anula lo que se pidió después.
    epoch: AtomicU64,
    /// Sube con cada orden que cambia lo cargado: una carga anterior deja de vigilarse.
    load_seq: AtomicU64,
    /// La carga que se está comprobando (`watch_load`), o 0.
    settling: AtomicU64,
    /// Se pidió reproducir mientras tanto: se hace al terminar de comprobarla.
    play_when_settled: AtomicBool,
    /// Se quedó vacío mientras tanto y no se ha dicho a la interfaz.
    stopped_quietly: AtomicBool,
}

enum Job {
    Cmd(Cmd),
    Edit(QueueEdit),
}

#[derive(Clone)]
pub struct Engine {
    inner: Arc<Inner>,
}

impl Engine {
    pub fn new(paths: &crate::config::Paths, settings: &Settings, ui: UiTx) -> Self {
        let dirs = Dirs::new(paths);
        let status = Status {
            supported: install::supported(),
            has_key: key::exists(&dirs),
            ..Status::default()
        };
        let engine = Self {
            inner: Arc::new(Inner {
                dirs,
                ui,
                st: Mutex::new(State {
                    status,
                    proc: None,
                    ws: None,
                    zc_port: None,
                    logged_in: None,
                    bad_key: false,
                    session: None,
                    settings: settings.clone(),
                    volume: crate::config::vol_pct_to_raw(settings.volume as f32),
                    mirror: Mirror::default(),
                    pending: None,
                    resume: None,
                    fallback: None,
                    kept: None,
                    queue_waiters: Vec::new(),
                    full_queue_pending: false,
                }),
                wanted: AtomicBool::new(false),
                gen: AtomicU64::new(0),
                wake: tokio::sync::Notify::new(),
                cancel_download: AtomicBool::new(false),
                hidden_from_start: AtomicBool::new(false),
                backend: Mutex::new(None),
                last_hide: AtomicBool::new(false),
                jobs: Mutex::new(None),
                settings_applied: AtomicBool::new(false),
                rt: Mutex::new(None),
                epoch: AtomicU64::new(0),
                load_seq: AtomicU64::new(0),
                settling: AtomicU64::new(0),
                play_when_settled: AtomicBool::new(false),
                stopped_quietly: AtomicBool::new(false),
            }),
        };
        if let Some(b) = install::current(&engine.inner.dirs) {
            let mut st = engine.lock();
            st.status.version = Some(b.version.clone());
            st.status.days_left = Some(b.days_left());
        }
        engine
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, State> {
        self.inner.st.lock().unwrap_or_else(|p| p.into_inner())
    }

    pub fn status(&self) -> Status {
        self.lock().status.clone()
    }

    fn publish(&self) {
        let s = self.status();
        self.inner.ui.send(Msg::Backend(Event::Soloist(s)));
        self.check_mode();
    }

    fn set_phase(&self, phase: Phase, message: Option<String>) {
        {
            let mut st = self.lock();
            st.status.phase = phase;
            st.status.message = message;
            if st.status.phase != Phase::Ready {
                st.status.device_id = None;
            }
        }
        self.publish();
    }

    /// ¿Van a Soloist las órdenes de reproducción? Mientras el integrado esté de mando oculto: si
    /// Soloist aún arranca o se reinicia, las cargas esperan a que esté listo.
    pub fn routes(&self) -> bool {
        self.hides_builtin()
    }

    /// Encola una orden de reproducción: se hacen de una en una, en orden (una carga y luego
    /// buscar un punto no se adelantan).
    pub fn submit(&self, cmd: Cmd, session: Session) {
        if let Some(tx) = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = tx.send((Job::Cmd(cmd), session));
        }
    }

    pub fn submit_edit(&self, edit: QueueEdit, session: Session) {
        if let Some(tx) = self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
            let _ = tx.send((Job::Edit(edit), session));
        }
    }

    async fn jobs_loop(self, mut rx: tokio::sync::mpsc::UnboundedReceiver<(Job, Session)>) {
        while let Some((job, session)) = rx.recv().await {
            let r = match job {
                Job::Cmd(cmd) => self.handle(cmd, &session).await,
                Job::Edit(edit) => self.queue_edit(edit, &session).await,
            };
            if let Err(e) = r {
                log::warn!("[soloist] orden: {e}");
                self.inner.ui.error(tr!("Error de reproducción: {}", e));
            }
        }
    }

    /// ¿Debe el integrado quedarse de mando oculto? Con Soloist listo, o arrancando si ya se abrió
    /// Nanofy con él activado. Nunca si falló: entonces suena el integrado.
    pub fn hides_builtin(&self) -> bool {
        let phase = self.lock().status.phase.clone();
        self.inner.wanted.load(Ordering::Relaxed)
            && phase != Phase::Failed
            && (phase == Phase::Ready || self.inner.hidden_from_start.load(Ordering::Relaxed))
    }

    /// Avisa al backend si el modo del integrado tiene que cambiar.
    fn check_mode(&self) {
        let hide = self.hides_builtin();
        if self.inner.last_hide.swap(hide, Ordering::Relaxed) != hide {
            if let Some(tx) = self.inner.backend.lock().unwrap_or_else(|p| p.into_inner()).as_ref() {
                let _ = tx.send(Cmd::EngineMode);
            }
        }
    }

    pub fn ready(&self) -> bool {
        self.lock().status.phase == Phase::Ready
    }

    /// La sesión de la cuenta (cambia con cada reconexión del integrado).
    pub fn set_session(&self, session: Option<Session>) {
        self.lock().session = session;
        self.inner.wake.notify_one();
    }

    pub fn set_settings(&self, settings: &Settings) {
        self.lock().settings = settings.clone();
    }

    pub fn set_volume(&self, v: u16) {
        self.lock().volume = v;
    }

    /// Arranca la supervisión (una vez, al crear el backend). Si el ajuste está puesto y hay
    /// clave y build, Soloist arranca en cuanto haya sesión.
    pub fn spawn(&self, handle: &tokio::runtime::Handle, backend: tokio::sync::mpsc::UnboundedSender<Cmd>) {
        let want = self.lock().settings.soloist && install::supported() && key::exists(&self.inner.dirs) && install::current(&self.inner.dirs).is_some();
        self.inner.wanted.store(want, Ordering::Relaxed);
        self.inner.hidden_from_start.store(want, Ordering::Relaxed);
        self.inner.last_hide.store(want, Ordering::Relaxed);
        *self.inner.backend.lock().unwrap_or_else(|p| p.into_inner()) = Some(backend);
        *self.inner.rt.lock().unwrap_or_else(|p| p.into_inner()) = Some(handle.clone());
        if want {
            self.lock().status.phase = Phase::Starting;
        }
        let (jobs_tx, jobs_rx) = tokio::sync::mpsc::unbounded_channel();
        *self.inner.jobs.lock().unwrap_or_else(|p| p.into_inner()) = Some(jobs_tx);
        let me = self.clone();
        handle.spawn(async move { me.jobs_loop(jobs_rx).await });
        let me = self.clone();
        handle.spawn(async move { me.supervise().await });
        let me = self.clone();
        handle.spawn(async move { me.renew_loop().await });
        self.publish();
    }

    /// Órdenes de la interfaz sobre el propio motor. Los cambios de modo del integrado (oculto o
    /// normal) se avisan aparte (`Cmd::EngineMode`).
    pub async fn command(&self, cmd: SoloistCmd) {
        match cmd {
            SoloistCmd::Enable { key: new_key } => {
                if let Some(k) = new_key {
                    if !key::plausible(&k) {
                        self.set_phase(Phase::Off, Some(t("Esa clave no parece una clave de Soloist").to_string()));
                        return;
                    }
                    if let Err(e) = key::save(&self.inner.dirs, &k) {
                        self.set_phase(Phase::Failed, Some(tr!("No se pudo guardar la clave: {}", e)));
                        return;
                    }
                    let mut st = self.lock();
                    st.status.has_key = true;
                    st.bad_key = false;
                }
                if !key::exists(&self.inner.dirs) {
                    self.set_phase(Phase::Off, Some(t("Falta tu clave de Soloist").to_string()));
                    return;
                }
                self.lock().settings.soloist = true;
                self.inner.epoch.fetch_add(1, Ordering::Relaxed);
                self.inner.wanted.store(true, Ordering::Relaxed);
                self.set_phase(Phase::Starting, None);
                self.inner.wake.notify_one();
            }
            SoloistCmd::Disable => {
                self.inner.wanted.store(false, Ordering::Relaxed);
                self.inner.hidden_from_start.store(false, Ordering::Relaxed);
                self.inner.cancel_download.store(true, Ordering::Relaxed);
                self.lock().settings.soloist = false;
                self.deactivate().await;
                self.stop_process();
                self.set_phase(Phase::Off, None);
                self.inner.wake.notify_one();
            }
            SoloistCmd::Retry => {
                if self.lock().settings.soloist {
                    self.inner.epoch.fetch_add(1, Ordering::Relaxed);
                    self.inner.wanted.store(true, Ordering::Relaxed);
                    self.set_phase(Phase::Starting, None);
                    self.inner.wake.notify_one();
                }
            }
            SoloistCmd::Update => {
                let me = self.clone();
                tokio::task::spawn_blocking(move || me.download_blocking()).await.ok();
                // La nueva entra al reiniciarse Soloist: si está parado o falló, ya.
                if self.inner.wanted.load(Ordering::Relaxed) && !self.ready() {
                    self.inner.wake.notify_one();
                }
            }
            SoloistCmd::ForgetKey => {
                key::remove(&self.inner.dirs);
                self.inner.wanted.store(false, Ordering::Relaxed);
                self.inner.hidden_from_start.store(false, Ordering::Relaxed);
                self.deactivate().await;
                self.stop_process();
                {
                    let mut st = self.lock();
                    st.status.has_key = false;
                    st.settings.soloist = false;
                }
                self.set_phase(Phase::Off, None);
            }
            SoloistCmd::Account { gapless, crossfade_ms } => {
                let session = self.lock().session.clone();
                if let (true, Some(s)) = (self.ready(), session) {
                    if let Err(e) = web::write_user_settings(&s, gapless, crossfade_ms).await {
                        log::warn!("[soloist] ajustes de la cuenta: {e}");
                    }
                }
            }
        }
        self.check_mode();
    }

    /// Baja (o actualiza) la build, informando del progreso.
    fn download_blocking(&self) -> Result<Build, String> {
        self.inner.cancel_download.store(false, Ordering::Relaxed);
        let prev = self.lock().status.phase.clone();
        let me = self.clone();
        let mut last = Instant::now() - Duration::from_secs(1);
        let r = install::download(&self.inner.dirs, &self.inner.cancel_download, &mut |done, total| {
            if last.elapsed() >= Duration::from_millis(150) || total == Some(done) {
                last = Instant::now();
                me.lock().status.phase = Phase::Downloading { done, total };
                me.publish();
            }
        });
        match &r {
            Ok(b) => {
                log::info!("[soloist] instalada la build {} ({} días de vida)", b.version, b.days_left());
                let mut st = self.lock();
                st.status.version = Some(b.version.clone());
                st.status.days_left = Some(b.days_left());
                st.status.phase = if prev == Phase::Ready { Phase::Ready } else { Phase::Starting };
            }
            Err(e) => {
                log::warn!("[soloist] descarga: {e}");
                let mut st = self.lock();
                st.status.phase = if prev == Phase::Ready { Phase::Ready } else { Phase::Failed };
                st.status.message = Some(tr!("No se pudo descargar Soloist: {}", e));
            }
        }
        self.publish();
        r
    }

    /// Deja de ser el dispositivo activo antes de pararlo: si no, Spotify lo sigue dando por
    /// activo un rato y la interfaz creería que la música suena en otro sitio.
    async fn deactivate(&self) {
        if let (true, Some(ws)) = (self.ready(), self.ws()) {
            // Sus avisos ya no cuentan: la pausa que provoca no es una pausa del usuario (la
            // interfaz retoma en el integrado lo que sonaba, sonando).
            self.inner.gen.fetch_add(1, Ordering::Relaxed);
            ws.cmd("deactivate", json!({}));
            tokio::time::sleep(Duration::from_millis(400)).await;
        }
    }

    fn stop_process(&self) {
        self.inner.gen.fetch_add(1, Ordering::Relaxed);
        self.drop_load_watch();
        let (proc, _ws) = {
            let mut st = self.lock();
            st.zc_port = None;
            st.logged_in = None;
            (st.proc.take(), st.ws.take())
        };
        if let Some(p) = proc {
            p.stop();
        }
    }

    /// Para Soloist al cerrar Nanofy.
    pub fn shutdown(&self) {
        self.inner.wanted.store(false, Ordering::Relaxed);
        self.stop_process();
    }

    /// ¿Hay que despedirse de Spotify al cerrar? (Soloist es el dispositivo activo de la cuenta).
    pub fn needs_farewell(&self) -> bool {
        self.ready() && self.lock().mirror.active
    }

    /// Al cerrar Nanofy: si Soloist es el dispositivo activo, se pausa y se desactiva, y se
    /// espera (como mucho `limit`) a que Spotify lo confirme antes de pararlo. Sin esto, la cuenta
    /// lo seguía dando por activo un rato y el móvil decía «sonando en Nanofy». En Windows Soloist
    /// no atiende ninguna señal de cierre: su API es la única despedida posible.
    pub async fn farewell(&self, limit: Duration) {
        let ws = self.ws();
        if let (true, Some(ws)) = (self.needs_farewell(), ws) {
            let start = Instant::now();
            ws.cmd("pause", json!({}));
            ws.cmd("deactivate", json!({}));
            while start.elapsed() < limit && self.lock().mirror.active {
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
            log::info!(
                "[soloist] despedida: {} en {} ms",
                if self.lock().mirror.active { "sin confirmar" } else { "inactivo" },
                start.elapsed().as_millis()
            );
        }
        self.shutdown();
    }

    /// Al cerrar sesión: Soloist se para y se olvidan su vinculación y la clave (son de esa cuenta).
    pub fn forget_account(&self) {
        self.shutdown();
        self.inner.hidden_from_start.store(false, Ordering::Relaxed);
        key::remove(&self.inner.dirs);
        let _ = std::fs::remove_dir_all(self.inner.dirs.data());
        {
            let mut st = self.lock();
            st.status.has_key = false;
            st.settings.soloist = false;
            st.pending = None;
            st.resume = None;
            st.fallback = None;
            st.kept = None;
        }
        self.set_phase(Phase::Off, None);
    }

    /// Bucle de vida: arranca Soloist cuando se quiere, lo vigila y lo reinicia si se cae.
    async fn supervise(self) {
        let mut attempt = 0u32;
        loop {
            // Con su sesión guardada, Soloist no necesita la de Nanofy para arrancar: arranca a la
            // vez que el integrado conecta (solo vincularlo y mandarle órdenes la necesitan).
            if !self.inner.wanted.load(Ordering::Relaxed) {
                self.inner.wake.notified().await;
                continue;
            }
            let epoch = self.inner.epoch.load(Ordering::Relaxed);
            match self.start_once().await {
                Ok(()) => {
                    attempt = 0;
                    let mut watch = DefaultWatch::default();
                    let mut polled = Instant::now() - DEFAULT_POLL;
                    let mut moved = false;
                    // Listo: se vigila hasta que se caiga o se pida pararlo.
                    loop {
                        tokio::select! {
                            _ = self.inner.wake.notified() => {},
                            _ = tokio::time::sleep(Duration::from_millis(500)) => {},
                        }
                        if !self.inner.wanted.load(Ordering::Relaxed) {
                            break;
                        }
                        // Soloist abre la salida una vez y solo la cambia si el dispositivo muere:
                        // si Windows pasa a otro predeterminado (vuelven los auriculares), seguiría
                        // sonando en el anterior. Se reinicia en el mismo punto para que lo siga.
                        if polled.elapsed() >= DEFAULT_POLL {
                            polled = Instant::now();
                            let now = tokio::task::block_in_place(crate::backend::default_audio_output_name);
                            let change = tokio::task::block_in_place(|| watch.observe(now, Instant::now(), crate::backend::audio_output_present));
                            if let Some((from, to)) = change {
                                if self.lock().mirror.now.is_some() {
                                    log::info!("[soloist] la salida predeterminada pasa de «{from}» a «{to}»; se reinicia para usarla");
                                    self.remember_resume();
                                    self.stop_process();
                                    moved = true;
                                    break;
                                }
                            }
                        }
                        let dead = {
                            let mut st = self.lock();
                            let alive = st.proc.as_mut().map(|p| p.alive()).unwrap_or(false);
                            !alive || !st.ws.as_ref().map(Ws::alive).unwrap_or(false) || st.logged_in == Some(false)
                        };
                        if dead {
                            log::warn!("[soloist] se cayó; se reinicia");
                            self.remember_resume();
                            self.stop_process();
                            break;
                        }
                    }
                    if moved || !self.inner.wanted.load(Ordering::Relaxed) {
                        // Mudanza de salida: se vuelve a arrancar ya, sin la espera de un fallo.
                        continue;
                    }
                }
                Err(_) if epoch != self.inner.epoch.load(Ordering::Relaxed) => {
                    // Mientras arrancaba se pidió otra cosa (otra clave): se empieza de nuevo.
                    log::info!("[soloist] intento anterior descartado; se empieza otra vez");
                    self.stop_process();
                    attempt = 0;
                    continue;
                }
                Err(e) => {
                    log::warn!("[soloist] no arrancó: {e}");
                    self.stop_process();
                    let bad_key = self.lock().bad_key;
                    if bad_key || attempt as usize >= RESTART_DELAYS.len() {
                        let msg = if bad_key { t("Spotify no acepta tu clave de Soloist. Revísala en developer.spotify.com.").to_string() } else { e };
                        self.inner.wanted.store(false, Ordering::Relaxed);
                        self.inner.hidden_from_start.store(false, Ordering::Relaxed);
                        self.set_phase(Phase::Failed, Some(msg));
                        continue;
                    }
                }
            }
            // Reintento con espera creciente.
            let delay = RESTART_DELAYS[(attempt as usize).min(RESTART_DELAYS.len() - 1)];
            attempt += 1;
            self.set_phase(Phase::Restarting { attempt }, None);
            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(delay)) => {},
                _ = self.inner.wake.notified() => {},
            }
            if !self.inner.wanted.load(Ordering::Relaxed) {
                continue;
            }
        }
    }

    /// Lo que sonaba, para retomarlo en su punto cuando Soloist vuelva. Solo si sonaba (o estaba en
    /// pausa) aquí: inactivo cuenta lo de la cuenta, y cargarlo le quitaría la música al móvil. En
    /// ese caso Soloist recupera solo lo que tenía en pausa.
    fn remember_resume(&self) {
        let mut st = self.lock();
        let m = &st.mirror;
        if !m.active {
            return;
        }
        let Some(now) = m.now.clone() else { return };
        let playing = m.status == "playing" || m.status == "buffering";
        let pos = m.position();
        let cmd = match m.context.clone().filter(|c| !c.is_empty() && !c.starts_with("spotify:track:")) {
            Some(uri) => Cmd::LoadContext { uri, track_uri: Some(now.uri.clone()), index: None, shuffle: m.shuffle.unwrap_or(false), resume: Some(pos), first: None },
            None => Cmd::LoadTracks { uris: vec![now.uri.clone()], index: Some(0), shuffle: false, resume: Some(pos), first: None, context: None },
        };
        // `resume` carga en pausa: si sonaba, se reanuda después (ver `start_once`).
        st.resume = Some(if playing { Cmd::Play } else { Cmd::Pause });
        if st.pending.is_none() {
            st.fallback = st.kept.as_ref().filter(|k| k.now == now.uri).map(|k| Cmd::LoadTracks {
                uris: k.tracks(),
                index: Some(0),
                shuffle: false,
                resume: Some(pos),
                first: None,
                context: k.context.clone(),
            });
            st.pending = Some(cmd);
        }
    }

    /// Arranca, conecta, vincula si hace falta y aplica los ajustes.
    async fn start_once(&self) -> Result<(), String> {
        let dirs = self.inner.dirs.clone();
        let build = match install::current(&dirs) {
            Some(b) if b.days_left() > 0 => b,
            other => {
                if other.is_some() {
                    log::info!("[soloist] la build caducó; se baja la publicada");
                }
                let me = self.clone();
                tokio::task::spawn_blocking(move || me.download_blocking()).await.map_err(|e| e.to_string())??
            }
        };
        install::prune(&dirs, &build.version);
        let key = key::load(&dirs).ok_or_else(|| t("No se pudo leer tu clave de Soloist").to_string())?;
        let gen = self.inner.gen.fetch_add(1, Ordering::Relaxed) + 1;
        self.inner.settings_applied.store(false, Ordering::Relaxed);
        let (name, cache_mb, volume) = {
            let mut st = self.lock();
            st.status.version = Some(build.version.clone());
            st.status.days_left = Some(build.days_left());
            st.status.phase = Phase::Starting;
            st.logged_in = None;
            st.bad_key = false;
            st.mirror = Mirror::default();
            let pct = crate::config::vol_raw_to_pct(st.volume).round() as u8;
            (st.settings.device_name.clone(), st.settings.audio_cache_mb, pct)
        };
        self.publish();
        let me = self.clone();
        let mut proc = Process::spawn(
            &process::Spawn { exe: &build.exe, name: &name, key: &key, data: &dirs.data(), log: &dirs.log(), cache_mb, volume },
            move |f| me.on_fact(gen, f),
        )?;
        drop(key);
        let port = tokio::task::block_in_place(|| proc.wait_port(Duration::from_secs(15)))?;
        self.lock().proc = Some(proc);
        let me = self.clone();
        let me2 = self.clone();
        let ws = Ws::connect(port, move |v| me.on_ws(gen, v), move || me2.inner.wake.notify_one())?;
        ws.cmd("get_auth_state", json!({}));
        self.lock().ws = Some(ws);
        // ¿Ya tiene sesión guardada? Si no, se vincula.
        let logged = self.wait_login(Duration::from_secs(4)).await;
        if !logged {
            if self.lock().bad_key {
                return Err(t("Spotify no acepta tu clave de Soloist").to_string());
            }
            self.set_phase(Phase::Pairing, None);
            let zc = self.wait_zeroconf(Duration::from_secs(10)).await.ok_or("Soloist no abrió su servicio de vinculación")?;
            let session = self.session_soon(Duration::from_secs(60)).await.ok_or("sin sesión de Spotify")?;
            web::pair(&session, zc, "Nanofy").await?;
            if !self.wait_login(LOGIN_WAIT).await {
                return Err(t("Soloist no inició sesión").to_string());
            }
        }
        // Su id está en su carpeta (el mismo que da `getInfo`): sin otra petición.
        let device_id = std::fs::read_to_string(dirs.data().join(".device_id"))
            .ok()
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
            .or_else(|| {
                let port = self.lock().zc_port.unwrap_or(0);
                web::zeroconf_info(port).ok().and_then(|i| i["deviceID"].as_str().map(str::to_string))
            })
            .ok_or("Soloist no dijo su id de dispositivo")?;
        {
            let me = self.clone();
            let id = device_id.clone();
            tokio::spawn(async move { me.apply_device_settings_to(&id).await });
        }
        {
            let mut st = self.lock();
            st.status.device_id = Some(device_id.clone());
            st.status.phase = Phase::Ready;
            st.status.message = None;
        }
        // Ya sonó una vez: si se cae y se reinicia, el integrado sigue oculto (salir y volver a
        // entrar serían dos reconexiones y un momento sonando por el integrado).
        self.inner.hidden_from_start.store(true, Ordering::Relaxed);
        log::info!("[soloist] listo: {} ({} días de vida)", build.version, build.days_left());
        self.publish();
        let ws = self.lock().ws.clone();
        if let Some(ws) = ws {
            ws.cmd("get_state", json!({}));
            self.request_full_queue();
        }
        // Lo pedido mientras arrancaba (o lo que sonaba antes de caerse).
        let (pending, resume) = {
            let mut st = self.lock();
            (st.pending.take(), st.resume.take())
        };
        if let Some(cmd) = pending {
            if let Some(s) = self.session_soon(Duration::from_secs(30)).await {
                let _ = self.handle(cmd, &s).await;
                if let Some(Cmd::Play) = resume {
                    // Espera a que la carga esté comprobada (`watch_load`).
                    let _ = self.handle(Cmd::Play, &s).await;
                }
            }
        }
        Ok(())
    }

    /// La sesión de la cuenta, esperándola si el integrado aún está conectando.
    async fn session_soon(&self, limit: Duration) -> Option<Session> {
        let start = Instant::now();
        loop {
            if let Some(s) = self.lock().session.clone() {
                return Some(s);
            }
            if start.elapsed() >= limit || !self.inner.wanted.load(Ordering::Relaxed) {
                return None;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    }

    async fn wait_login(&self, limit: Duration) -> bool {
        let start = Instant::now();
        while start.elapsed() < limit {
            let (logged, bad_key) = {
                let st = self.lock();
                (st.logged_in, st.bad_key)
            };
            if logged == Some(true) {
                return true;
            }
            if bad_key {
                return false;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        false
    }

    async fn wait_zeroconf(&self, limit: Duration) -> Option<u16> {
        let start = Instant::now();
        while start.elapsed() < limit {
            if let Some(p) = self.lock().zc_port {
                return Some(p);
            }
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
        None
    }

    /// Calidad y normalización del dispositivo de Soloist, desde los ajustes de Nanofy.
    async fn apply_device_settings_to(&self, device_id: &str) {
        let (session, settings) = {
            let st = self.lock();
            (st.session.clone(), st.settings.clone())
        };
        let session = match session {
            Some(s) => s,
            None => match self.session_soon(Duration::from_secs(30)).await {
                Some(s) => s,
                None => return,
            },
        };
        let s = device_settings(&settings);
        let zc = self.lock().zc_port;
        let client_id = zc
            .and_then(|p| web::zeroconf_info(p).ok())
            .and_then(|i| i["clientID"].as_str().map(str::to_string))
            .unwrap_or_default();
        let d = web::Descriptor { device_id: device_id.to_string(), name: settings.device_name.clone(), client_id };
        // Spotify no conoce el dispositivo hasta que ha estado activo (404): entonces se repite
        // al activarse (aviso `device_changed`).
        for attempt in 0..3u32 {
            match web::write_device_settings(&session, &d, &s).await {
                Ok(()) => {
                    log::info!("[soloist] ajustes: calidad {:?}, normalización {} (nivel {})", s.quality, s.normalize, s.normalize_level);
                    return;
                }
                Err(e) if attempt < 2 => {
                    log::debug!("[soloist] ajustes (intento {}): {e}", attempt + 1);
                    tokio::time::sleep(Duration::from_secs(2)).await;
                }
                Err(e) => log::info!("[soloist] sus ajustes se pondrán al activarse ({e})"),
            }
        }
    }

    /// Ajustes nuevos de la interfaz (calidad, normalización): al instante si está listo.
    pub async fn apply_settings(&self, settings: &Settings) {
        self.set_settings(settings);
        let id = self.lock().status.device_id.clone();
        if let (true, Some(id)) = (self.ready(), id) {
            self.apply_device_settings_to(&id).await;
        }
    }

    /// Lo que cuenta el registro de Soloist.
    fn on_fact(&self, gen: u64, f: Fact) {
        if gen != self.inner.gen.load(Ordering::Relaxed) {
            return;
        }
        let mut info = None;
        {
            let mut st = self.lock();
            match f {
                Fact::Zeroconf(p) => st.zc_port = Some(p),
                Fact::Expires(d) => st.status.days_left = Some(d),
                Fact::BadKey => st.bad_key = true,
                Fact::LoggedIn => st.logged_in = Some(true),
                Fact::Codec(c) => {
                    st.mirror.codec = Some(c);
                    st.mirror.bitrate = None;
                }
                Fact::Bitrate(b) => st.mirror.bitrate = Some(b),
                // La frecuencia llega la última: ya se sabe todo de la canción que empieza.
                Fact::SampleRate(rate) => {
                    let uri = st.mirror.now.as_ref().map(|n| n.uri.clone());
                    if let (Some(codec), Some(uri)) = (st.mirror.codec.take(), uri) {
                        let bitrate = st.mirror.bitrate.take().unwrap_or(0);
                        info = Some(audio_info(&uri, &codec, bitrate, rate, &st.settings));
                    }
                }
                Fact::Playing(_) => {}
            }
        }
        if let Some(i) = info {
            self.inner.ui.send(Msg::Backend(Event::AudioFormat(i)));
        }
    }

    /// Un aviso del WebSocket de Soloist, en los eventos de la interfaz.
    fn on_ws(&self, gen: u64, v: Value) {
        if gen != self.inner.gen.load(Ordering::Relaxed) {
            return;
        }

        let kind = v["type"].as_str().unwrap_or_default();
        match kind {
            "auth_state" => {
                let logged = v["logged_in"].as_bool();
                self.lock().logged_in = logged;
                if logged == Some(false) && self.ready() {
                    // Spotify lo desvinculó: se vuelve a vincular.
                    log::warn!("[soloist] perdió la sesión; se vuelve a vincular");
                    self.inner.wake.notify_one();
                }
            }
            "playback_state" => {
                let active = v["is_active"].as_bool();
                if let Some(now) = now_playing(&v["item"]) {
                    self.track_changed(now);
                }
                self.lock().mirror.context = v["context"]["uri"].as_str().map(str::to_string);
                self.position(&v["position"]);
                if let Some(s) = v["status"].as_str() {
                    self.status_changed(s);
                }
                if let Some(vol) = v["volume"].as_u64() {
                    self.volume_changed(vol as u8);
                }
                self.options_changed(&v["options"]);
                if let Some(a) = active {
                    self.set_active(a);
                }
            }
            "track_changed" => {
                if let Some(now) = now_playing(&v["item"]) {
                    self.track_changed(now);
                }
            }
            "context_changed" => self.lock().mirror.context = v["context"]["uri"].as_str().map(str::to_string),
            "playback_changed" => {
                if let Some(s) = v["status"].as_str() {
                    self.status_changed(s);
                }
            }
            "position_sync" => {
                self.position(&v["position"]);
                let pos = self.lock().mirror.position_ms;
                self.emit(Event::Position(pos));
            }
            "volume_changed" => {
                if let Some(vol) = v["volume"].as_u64() {
                    self.volume_changed(vol as u8);
                }
            }
            "options_changed" => self.options_changed(&v["options"]),
            "queue_changed" | "queue" => {
                // Llegan igual los avisos (como mucho 10 siguientes) y la respuesta a `get_queue`
                // (todas). Con 10 justas puede faltar el resto: se pide la cola entera.
                let next = web::queue_items(&v["upcoming"]);
                let prev = web::queue_items(&v["previous"]);
                let raw_len = v["upcoming"].as_array().map(Vec::len).unwrap_or(0);
                let (complete, waiters) = {
                    let mut st = self.lock();
                    let complete = raw_len != 10 || st.full_queue_pending;
                    st.full_queue_pending = false;
                    st.mirror.next = next;
                    st.mirror.prev = prev;
                    let waiters = if complete { std::mem::take(&mut st.queue_waiters) } else { Vec::new() };
                    (complete, waiters)
                };
                if !complete {
                    self.request_full_queue();
                    return;
                }
                for w in waiters {
                    let _ = w.send(v.clone());
                }
                let current = self.lock().mirror.now.as_ref().map(|n| n.uri.clone()).unwrap_or_default();
                let all = self.lock().mirror.next.clone();
                self.emit(Event::EngineQueue {
                    current,
                    next: all.iter().map(|q| q.uri.clone()).collect(),
                    queued: all.iter().filter(|q| q.queued).map(|q| q.uri.clone()).collect(),
                });
            }
            "device_changed" => {
                if let Some(a) = v["is_active"].as_bool() {
                    self.set_active(a);
                }
                // Spotify no acepta sus ajustes hasta que el dispositivo ha estado activo: se
                // vuelven a poner la primera vez que lo está.
                // Recién vinculado, lo escrito antes de activarse no le llega: la primera vez que
                // se activa se escriben otra vez.
                if v["is_active"].as_bool() == Some(true) && !self.inner.settings_applied.swap(true, Ordering::Relaxed) {
                    let me = self.clone();
                    let rt = self.inner.rt.lock().unwrap_or_else(|p| p.into_inner()).clone();
                    if let (Some(id), Some(rt)) = (self.device_id(), rt) {
                        rt.spawn(async move { me.apply_device_settings_to(&id).await });
                    }
                }
            }
            "error" => log::warn!("[soloist] {}", v["message"].as_str().unwrap_or_default()),
            _ => {}
        }
        if matches!(kind, "playback_state" | "track_changed" | "context_changed" | "playback_changed" | "queue_changed" | "queue") {
            self.keep();
        }
    }

    /// Guarda lo que hay cargado (`Kept`), si hay algo.
    fn keep(&self) {
        let mut st = self.lock();
        if let Some(k) = Kept::of(&st.mirror, st.kept.as_ref()) {
            st.kept = Some(k);
        }
    }

    /// Manda un evento a la interfaz solo si Soloist es el dispositivo activo. Inactivo, Soloist
    /// sigue contando el estado de la cuenta (lo que suena en el móvil, p. ej.): eso no suena aquí.
    fn emit(&self, e: Event) {
        if self.lock().mirror.active {
            self.inner.ui.send(Msg::Backend(e));
        }
    }

    /// Cambia si Soloist es el dispositivo activo. Al serlo (le pasaron la música o empezó a
    /// sonar), la interfaz recibe su estado entero; al dejar de serlo, que aquí ya no suena.
    fn set_active(&self, active: bool) {
        let (was, now, status, pos) = {
            let mut st = self.lock();
            let was = st.mirror.active;
            st.mirror.active = active;
            (was, st.mirror.now.clone(), st.mirror.status.clone(), st.mirror.position())
        };
        if was == active {
            return;
        }
        log::info!("[soloist] {}", if active { "pasa a ser el dispositivo activo" } else { "deja de ser el dispositivo activo" });
        let ui = &self.inner.ui;
        if active {
            if let Some(n) = now {
                ui.send(Msg::Backend(Event::TrackChanged(n)));
            }
            match status.as_str() {
                "playing" => ui.send(Msg::Backend(Event::Playing { position_ms: pos })),
                "paused" => ui.send(Msg::Backend(Event::Paused { position_ms: pos })),
                "buffering" => ui.send(Msg::Backend(Event::Loading)),
                _ => {}
            }
        } else {
            ui.send(Msg::Backend(Event::Paused { position_ms: pos }));
        }
    }

    fn track_changed(&self, now: NowPlaying) {
        let changed = {
            let mut st = self.lock();
            let changed = st.mirror.now.as_ref().map(|n| n.uri != now.uri).unwrap_or(true);
            st.mirror.now = Some(now.clone());
            changed
        };
        if changed {
            self.emit(Event::TrackChanged(now));
        }
    }

    fn position(&self, p: &Value) {
        if let Some(ms) = p["position_ms"].as_u64() {
            let mut st = self.lock();
            st.mirror.position_ms = ms.min(u32::MAX as u64) as u32;
            st.mirror.position_at = Some(Instant::now());
        }
    }

    fn status_changed(&self, s: &str) {
        // Antes de quedarse vacío: su punto de ahora.
        self.keep();
        let (pos, changed) = {
            let mut st = self.lock();
            let pos = st.mirror.position();
            let changed = st.mirror.status != s;
            st.mirror.status = s.to_string();
            st.mirror.position_ms = pos;
            st.mirror.position_at = Some(Instant::now());
            (pos, changed)
        };
        if !changed {
            return;
        }
        let e = match s {
            "playing" => Event::Playing { position_ms: pos },
            "paused" => Event::Paused { position_ms: pos },
            "buffering" => Event::Loading,
            // Recién pedida una carga, quedarse vacío no es parar: `watch_load` decide.
            "idle" if self.inner.settling.load(Ordering::Relaxed) != 0 => {
                self.inner.stopped_quietly.store(true, Ordering::Relaxed);
                return;
            }
            "idle" => Event::Stopped,
            _ => return,
        };
        self.emit(e);
    }

    fn volume_changed(&self, pct: u8) {
        let changed = {
            let mut st = self.lock();
            let c = st.mirror.volume != Some(pct);
            st.mirror.volume = Some(pct);
            c
        };
        if changed {
            let raw = crate::config::vol_pct_to_raw(pct as f32);
            self.lock().volume = raw;
            self.emit(Event::Volume(raw));
        }
    }

    fn options_changed(&self, o: &Value) {
        if !o.is_object() {
            return;
        }
        let shuffle = o["shuffle"].as_bool();
        let repeat = o["repeat"].as_str().map(|r| (r == "context", r == "track"));
        let (s_changed, r_changed) = {
            let mut st = self.lock();
            let s = shuffle.is_some() && st.mirror.shuffle != shuffle;
            let r = repeat.is_some() && st.mirror.repeat != repeat;
            if s {
                st.mirror.shuffle = shuffle;
            }
            if r {
                st.mirror.repeat = repeat;
            }
            (s, r)
        };
        if let (true, Some(on)) = (s_changed, shuffle) {
            self.emit(Event::Shuffle(on));
        }
        if let (true, Some((context, track))) = (r_changed, repeat) {
            self.emit(Event::Repeat { context, track });
        }
    }

    fn ws(&self) -> Option<Ws> {
        self.lock().ws.clone()
    }

    /// Pide a Soloist la cola entera (los avisos solo traen las 10 primeras).
    fn request_full_queue(&self) {
        if let Some(ws) = self.ws() {
            self.lock().full_queue_pending = true;
            ws.cmd("get_queue", json!({"limit": 0}));
        }
    }

    fn device_id(&self) -> Option<String> {
        self.lock().status.device_id.clone()
    }

    /// Deja de comprobar la carga en curso: manda otra orden.
    fn drop_load_watch(&self) {
        self.inner.load_seq.fetch_add(1, Ordering::Relaxed);
        self.inner.settling.store(0, Ordering::Relaxed);
        self.inner.play_when_settled.store(false, Ordering::Relaxed);
        if self.inner.stopped_quietly.swap(false, Ordering::Relaxed) {
            self.emit(Event::Stopped);
        }
    }

    fn settling(&self) -> bool {
        self.inner.settling.load(Ordering::Relaxed) != 0
    }

    /// Empieza una carga (antes de mandarla): su número, para `watch_load`.
    fn begin_load(&self) -> u64 {
        let seq = self.inner.load_seq.fetch_add(1, Ordering::Relaxed) + 1;
        self.inner.stopped_quietly.store(false, Ordering::Relaxed);
        self.inner.play_when_settled.store(false, Ordering::Relaxed);
        self.inner.settling.store(seq, Ordering::Relaxed);
        seq
    }

    /// Comprueba que la carga `seq` deja algo cargado. Si se pide una canción que ya no está en su
    /// playlist (las de Spotify cambian: «Descubrimiento semanal», cada lunes), Soloist acepta la
    /// orden, no la encuentra y se queda vacío sin decir nada; en ese estado «reproducir» tampoco
    /// hace nada. Entonces se carga `fallback` (lista de pistas propia) o, si no hay, se le pide a
    /// la interfaz, que tiene la lista que se pulsó (`Event::LoadEmpty`).
    fn watch_load(&self, seq: u64, load: Cmd, before: Option<String>, fallback: Option<Cmd>, session: &Session) {
        let (me, session) = (self.clone(), session.clone());
        tokio::spawn(async move {
            let mut loaded = me.settled(seq, &load, before).await;
            let mut handed_over = false;
            if !loaded {
                let by_track = matches!(load, Cmd::LoadContext { ref track_uri, index, .. } if track_uri.is_some() || index.is_some());
                match (fallback, me.device_id()) {
                    (Some(Cmd::LoadTracks { uris, index, shuffle, resume, context, .. }), Some(dev)) if me.current(seq) => {
                        log::warn!("[soloist] la canción ya no está en su lista: se retoma con las {} pistas que había", uris.len());
                        let p = web::Play { context: context.as_deref(), tracks: Some(&uris), track_uri: None, index, shuffle, paused_at: resume, seek_to: None };
                        match web::connect_command(&session, &dev, &web::play_cmd(&p)).await {
                            Ok(()) => loaded = me.settled(seq, &load, None).await,
                            Err(e) => log::warn!("[soloist] no se pudo retomar: {e}"),
                        }
                    }
                    _ if by_track && me.current(seq) => {
                        log::warn!("[soloist] se quedó vacío: la canción pedida ya no está en su lista");
                        handed_over = true;
                    }
                    _ => {}
                }
            }
            if me.inner.settling.compare_exchange(seq, 0, Ordering::Relaxed, Ordering::Relaxed).is_err() {
                return;
            }
            let stopped = me.inner.stopped_quietly.swap(false, Ordering::Relaxed);
            let play = me.inner.play_when_settled.swap(false, Ordering::Relaxed);
            if handed_over {
                me.inner.ui.send(Msg::Backend(Event::LoadEmpty(Box::new(load))));
            } else if stopped && !loaded {
                me.emit(Event::Stopped);
            } else if play {
                if let Some(ws) = me.ws() {
                    ws.cmd("play", json!({}));
                }
            }
        });
    }

    fn current(&self, seq: u64) -> bool {
        self.inner.load_seq.load(Ordering::Relaxed) == seq
    }

    /// Espera el resultado de una carga: `false` si Soloist se queda vacío. `before`: lo que había
    /// cargado al pedirla. Si entretanto manda otra orden, no hay nada que decir (`true`).
    async fn settled(&self, seq: u64, load: &Cmd, before: Option<String>) -> bool {
        let wanted = match load {
            Cmd::LoadContext { track_uri, .. } => track_uri.clone(),
            Cmd::LoadTracks { uris, index, .. } => index.and_then(|i| uris.get(i as usize)).cloned(),
            _ => None,
        };
        let start = Instant::now();
        let mut asked = false;
        loop {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if !self.current(seq) {
                return true;
            }
            let (idle, now) = {
                let st = self.lock();
                (matches!(st.mirror.status.as_str(), "" | "idle"), st.mirror.now.as_ref().map(|n| n.uri.clone()))
            };
            let t = start.elapsed();
            if !idle && t >= LOAD_SETTLE && (now == wanted || now != before || t >= LOAD_EMPTY) {
                return true;
            }
            if idle && !asked && t >= LOAD_EMPTY / 2 {
                asked = true;
                if let Some(ws) = self.ws() {
                    ws.cmd("get_state", json!({}));
                }
            }
            if idle && t >= LOAD_EMPTY {
                return false;
            }
        }
    }

    /// «Reproducir» con Soloist vacío no hace nada: se vuelve a cargar lo último que tuvo, sonando.
    /// `false` si no hacía falta (o no hay qué cargar).
    async fn revive(&self, session: &Session, dev: &str) -> Result<bool, String> {
        let kept = {
            let st = self.lock();
            st.kept.clone().filter(|_| st.mirror.status == "idle")
        };
        let Some(k) = kept else { return Ok(false) };
        let uris = k.tracks();
        log::info!("[soloist] estaba vacío: se carga lo último que tuvo ({} pistas)", uris.len());
        let p = web::Play { context: k.context.as_deref(), tracks: Some(&uris), track_uri: None, index: Some(0), shuffle: false, paused_at: None, seek_to: Some(k.start_at()) };
        web::connect_command(session, dev, &web::play_cmd(&p)).await?;
        // La barra puede enseñar otra (una carga que no llegó): para el motor no hay canción nueva.
        let now = self.lock().mirror.now.clone().filter(|n| n.uri == k.now);
        if let Some(n) = now {
            self.emit(Event::TrackChanged(n));
        }
        Ok(true)
    }

    /// Una orden de reproducción de la interfaz, en Soloist. Mientras arranca, las cargas se
    /// guardan (la última) y se hacen al quedar listo.
    pub async fn handle(&self, cmd: Cmd, session: &Session) -> Result<(), String> {
        log::debug!("[soloist] orden {cmd:?}");
        if let Cmd::Volume(v) | Cmd::VolumePreview(v) = cmd {
            self.set_volume(v);
        }
        let (Some(ws), Some(dev), true) = (self.ws(), self.device_id(), self.ready()) else {
            match cmd {
                Cmd::LoadContext { .. } | Cmd::LoadTracks { .. } | Cmd::TransferHere => {
                    let mut st = self.lock();
                    st.pending = Some(cmd);
                    st.resume = None;
                    st.fallback = None;
                }
                Cmd::Play | Cmd::PlayPause => {
                    let mut st = self.lock();
                    if st.pending.is_some() {
                        st.resume = Some(Cmd::Play);
                    }
                }
                _ => {}
            }
            return Ok(());
        };
        match cmd {
            // Con una carga recién pedida: en cuanto se sepa que está.
            Cmd::Play | Cmd::Reload if self.settling() => self.inner.play_when_settled.store(true, Ordering::Relaxed),
            Cmd::Play | Cmd::Reload => {
                if !self.revive(session, &dev).await? {
                    ws.cmd("play", json!({}));
                }
            }
            Cmd::Pause => {
                self.drop_load_watch();
                ws.cmd("pause", json!({}));
            }
            Cmd::PlayPause => {
                let playing = self.settling() || matches!(self.lock().mirror.status.as_str(), "playing" | "buffering");
                if playing {
                    self.drop_load_watch();
                    ws.cmd("pause", json!({}));
                } else if !self.revive(session, &dev).await? {
                    ws.cmd("play", json!({}));
                }
            }
            Cmd::Next { .. } | Cmd::DjJump => {
                self.drop_load_watch();
                ws.cmd("skip_next", json!({}));
            }
            Cmd::Prev => {
                self.drop_load_watch();
                ws.cmd("skip_prev", json!({}));
            }
            Cmd::Seek(ms) => {
                ws.cmd("seek", json!({"position_ms": ms}));
            }
            Cmd::Volume(v) | Cmd::VolumePreview(v) => {
                let pct = crate::config::vol_raw_to_pct(v).round() as u8;
                self.lock().mirror.volume = Some(pct);
                ws.cmd("set_volume", json!({"volume": pct}));
            }
            Cmd::Shuffle(on) => {
                ws.cmd("set_shuffle", json!({"enabled": on}));
            }
            Cmd::Repeat { context, track } => {
                // Dos órdenes, en el orden que evita pasar por un estado intermedio raro.
                if track {
                    ws.cmd("set_repeat_context", json!({"enabled": false}));
                    ws.cmd("set_repeat_track", json!({"enabled": true}));
                } else {
                    ws.cmd("set_repeat_track", json!({"enabled": false}));
                    ws.cmd("set_repeat_context", json!({"enabled": context}));
                }
            }
            Cmd::TransferHere | Cmd::ResumeSession => {
                self.drop_load_watch();
                let ok = web::transfer_to(session, &dev).await;
                if let Cmd::ResumeSession = cmd {
                    self.inner.ui.send(Msg::Backend(Event::SessionResumed(ok.is_ok())));
                }
                ok?;
            }
            Cmd::LoadContext { .. } | Cmd::LoadTracks { .. } => {
                let (fallback, before) = {
                    let mut st = self.lock();
                    (st.fallback.take(), st.mirror.now.as_ref().map(|n| n.uri.clone()))
                };
                let seq = self.begin_load();
                let p = match &cmd {
                    Cmd::LoadContext { uri, track_uri, index, shuffle, resume, .. } => {
                        web::Play { context: Some(uri), tracks: None, track_uri: track_uri.as_deref(), index: *index, shuffle: *shuffle, paused_at: *resume, seek_to: None }
                    }
                    Cmd::LoadTracks { uris, index, shuffle, resume, context, .. } => {
                        web::Play { context: context.as_deref(), tracks: Some(uris), track_uri: None, index: *index, shuffle: *shuffle, paused_at: *resume, seek_to: None }
                    }
                    _ => return Ok(()),
                };
                let sent = web::connect_command(session, &dev, &web::play_cmd(&p)).await;
                if let Err(e) = sent {
                    self.drop_load_watch();
                    return Err(e);
                }
                self.watch_load(seq, cmd, before, fallback, session);
            }
            Cmd::MoveNext { uri, before, after } => {
                self.edit_queue(session, &dev, |next| {
                    let Some(i) = next.iter().position(|q| q.uri == uri) else { return false };
                    let item = next.remove(i);
                    let at = before
                        .as_ref()
                        .and_then(|b| next.iter().position(|q| &q.uri == b))
                        .or_else(|| after.as_ref().and_then(|a| next.iter().position(|q| &q.uri == a).map(|j| j + 1)))
                        .unwrap_or(next.len());
                    next.insert(at.min(next.len()), item);
                    true
                })
                .await?;
            }
            _ => {}
        }
        Ok(())
    }

    /// Cambios de la cola que la API local de Soloist no tiene: `set_queue` de Connect con la
    /// cola entera tal cual queda.
    pub async fn queue_edit(&self, edit: QueueEdit, session: &Session) -> Result<(), String> {
        let dev = self.device_id().ok_or_else(|| t("Soloist no está listo").to_string())?;
        if let QueueEdit::Add { uri } = &edit {
            let ws = self.ws().ok_or_else(|| t("Soloist no está listo").to_string())?;
            ws.cmd("add_to_queue", json!({"uri": uri}));
            return Ok(());
        }
        if let QueueEdit::DropContext = edit {
            // Spotify no deja vaciar lo que queda de un álbum o playlist (lo vuelve a rellenar):
            // se sigue con la canción que suena, sola y en su punto. Lo añadido a mano sigue en la
            // cola de la cuenta.
            let (now, pos) = {
                let st = self.lock();
                (st.mirror.now.as_ref().map(|n| n.uri.clone()), st.mirror.position())
            };
            let Some(now) = now else { return Ok(()) };
            let tracks = [now];
            let p = web::Play { context: None, tracks: Some(&tracks), track_uri: None, index: Some(0), shuffle: false, paused_at: None, seek_to: Some(pos) };
            log::info!("[soloist] cola: se quita lo que queda de la lista");
            return web::connect_command(session, &dev, &web::play_cmd(&p)).await;
        }
        self.edit_queue(session, &dev, |next| {
            let before = next.len();
            match &edit {
                QueueEdit::Remove { uri } => {
                    if let Some(i) = next.iter().position(|q| &q.uri == uri) {
                        next.remove(i);
                    }
                }
                QueueEdit::Clear => next.retain(|q| !q.queued),
                QueueEdit::Add { .. } | QueueEdit::DropContext => {}
            }
            next.len() != before
        })
        .await
    }

    async fn edit_queue(&self, session: &Session, dev: &str, change: impl FnOnce(&mut Vec<QueueItem>) -> bool) -> Result<(), String> {
        // La cola entera (los avisos traen solo las 10 primeras).
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.ws().ok_or("Soloist no está listo")?;
        self.lock().queue_waiters.push(tx);
        self.request_full_queue();
        let _ = tokio::time::timeout(Duration::from_secs(3), rx).await;
        let (mut next, prev) = {
            let st = self.lock();
            (st.mirror.next.clone(), st.mirror.prev.clone())
        };
        let before = next.len();
        if !change(&mut next) {
            log::info!("[soloist] cola: nada que cambiar ({before} siguientes)");
            return Ok(());
        }
        let r = web::connect_command(session, dev, &web::set_queue_cmd(&next, &prev)).await;
        log::info!("[soloist] cola: {before} → {} siguientes: {:?}", next.len(), r.as_ref().map(|_| "aceptado"));
        r?;
        Ok(())
    }

    /// Mantiene la build al día: en sus últimos 30 días se mira a diario si Spotify publicó otra.
    async fn renew_loop(self) {
        loop {
            tokio::time::sleep(Duration::from_secs(90)).await;
            let wanted = self.lock().settings.soloist;
            let days = install::current(&self.inner.dirs).map(|b| b.days_left());
            if wanted && days.is_some_and(|d| d <= install::RENEW_WITHIN_DAYS) {
                let dirs = self.inner.dirs.clone();
                let newer = tokio::task::spawn_blocking(move || {
                    let remote = install::remote_tag().ok()?;
                    (Some(&remote) != install::local_tag(&dirs).as_ref()).then_some(remote)
                })
                .await
                .ok()
                .flatten();
                if newer.is_some() {
                    log::info!("[soloist] hay build nueva ({} días de vida le quedaban a la actual)", days.unwrap_or(0));
                    let me = self.clone();
                    let _ = tokio::task::spawn_blocking(move || me.download_blocking()).await;
                }
            }
            tokio::time::sleep(Duration::from_secs(24 * 3600)).await;
        }
    }
}

/// Los ajustes de dispositivo de Soloist a partir de los de Nanofy.
pub fn device_settings(s: &Settings) -> web::DeviceSettings {
    use crate::config::{Loudness, Quality};
    web::DeviceSettings {
        quality: match s.quality {
            Quality::Low => web::AudioQuality::Normal,
            Quality::Normal => web::AudioQuality::High,
            Quality::High => web::AudioQuality::VeryHigh,
            Quality::Hifi => web::AudioQuality::Hifi,
        },
        normalize: s.normalisation,
        normalize_level: match s.loudness {
            Loudness::Quiet => 0,
            Loudness::Normal => 1,
            Loudness::Loud => 2,
        },
    }
}

/// La canción de un aviso de Soloist (`item` con sus `decorations`).
pub fn now_playing(item: &Value) -> Option<NowPlaying> {
    let uri = item["uri"].as_str().filter(|u| u.starts_with("spotify:"))?.to_string();
    let d = &item["decorations"];
    let id_of = |uri: &str| uri.rsplit(':').next().map(str::to_string);
    let name = d["identity"]["name"].as_str().unwrap_or_default().to_string();
    let artists = d["creators"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|c| {
            let e = if c["entity"].is_object() { &c["entity"] } else { c };
            let name = e["decorations"]["identity"]["name"].as_str().unwrap_or_default().to_string();
            (name, e["uri"].as_str().and_then(id_of))
        })
        .filter(|(n, _)| !n.is_empty())
        .collect();
    let parent = &d["parent"]["entity"];
    let covers = d["visual_identity"]["cover"].as_array().cloned().unwrap_or_default();
    let cover = |size: &str| covers.iter().find(|c| c["size"] == size).and_then(|c| c["url"].as_str()).map(str::to_string);
    Some(NowPlaying {
        id: id_of(&uri),
        uri,
        name,
        artists,
        album: parent["decorations"]["identity"]["name"].as_str().unwrap_or_default().to_string(),
        album_id: parent["uri"].as_str().filter(|u| u.starts_with("spotify:album:")).and_then(id_of),
        cover_url: cover("default").or_else(|| cover("large")).or_else(|| cover("small")),
        duration_ms: d["playback"]["duration_ms"].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32,
    })
}

/// Lo que cuenta el registro de Soloist de la canción que empieza, en el formato de la interfaz.
pub fn audio_info(uri: &str, codec: &str, bitrate: u32, sample_rate: u32, settings: &Settings) -> AudioInfo {
    let kbps = (bitrate > 0).then(|| ((bitrate + 500) / 1000) as u16);
    let (name, format) = match codec {
        "vorbis" => ("Ogg Vorbis", kbps.map(|k| format!("OGG_VORBIS_{k}"))),
        "flac" => ("FLAC", Some("FLAC_FLAC".to_string())),
        "aac" => ("AAC", kbps.map(|k| format!("AAC_{k}"))),
        "mp3" => ("MP3", kbps.map(|k| format!("MP3_{k}"))),
        _ => (codec, None),
    };
    AudioInfo {
        uri: uri.to_string(),
        format,
        codec: name.to_string(),
        kbps: if codec == "flac" { None } else { kbps },
        bits: None,
        sample_rate,
        requested_kbps: match settings.quality {
            crate::config::Quality::Hifi => None,
            q => Some(q.kbps()),
        },
        from_cache: false,
        episode: uri.starts_with("spotify:episode:"),
        gain_db: None,
        album_gain: false,
        gain_data: false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sigue_al_predeterminado_nuevo() {
        let t0 = Instant::now();
        let at = |ms: u64| t0 + Duration::from_millis(ms);
        let s = |x: &str| Some(x.to_string());
        let all = |_: &str| true;
        let mut w = DefaultWatch::default();
        assert_eq!(w.observe(s("BT"), at(0), all), None);
        // Se van los auriculares: Soloist se pasa solo (el anterior ya no existe).
        assert_eq!(w.observe(s("Realtek"), at(1000), |n| n != "BT"), None);
        assert_eq!(w.observe(s("Realtek"), at(3000), |n| n != "BT"), None);
        // Vuelven: Realtek sigue ahí, así que hay que mudarse, pero solo si dura.
        assert_eq!(w.observe(s("BT"), at(5000), all), None);
        assert_eq!(w.observe(s("BT"), at(5500), all), None);
        assert_eq!(w.observe(s("BT"), at(6600), all), Some(("Realtek".into(), "BT".into())));
        assert_eq!(w.observe(s("BT"), at(9000), all), None);
        // Un cambio que no dura (Windows pasando por otro) no cuenta; sin predeterminado, tampoco.
        assert_eq!(w.observe(s("Manos libres"), at(10000), all), None);
        assert_eq!(w.observe(s("BT"), at(11000), all), None);
        assert_eq!(w.observe(None, at(12000), all), None);
        assert_eq!(w.observe(s("Manos libres"), at(13000), all), None);
        assert_eq!(w.observe(s("BT"), at(15000), all), None);
    }

    fn song(uri: &str) -> NowPlaying {
        now_playing(&json!({"uri": uri, "decorations": {"playback": {"duration_ms": 200_000}}})).unwrap()
    }

    fn item(uri: &str, queued: bool) -> QueueItem {
        QueueItem { uri: uri.into(), uid: String::new(), queued }
    }

    #[test]
    fn guarda_lo_ultimo_cargado() {
        let mut m = Mirror { now: Some(song("spotify:track:a")), context: Some("spotify:playlist:p".into()), status: "paused".into(), position_ms: 34_758, ..Default::default() };
        m.next = vec![item("spotify:track:q", true), item("spotify:track:b", false), item("spotify:track:c", false)];
        let k = Kept::of(&m, None).unwrap();
        // Lo añadido a mano no: sigue en la cola de la cuenta.
        assert_eq!(k.tracks(), ["spotify:track:a", "spotify:track:b", "spotify:track:c"]);
        assert_eq!((k.context.as_deref(), k.start_at()), (Some("spotify:playlist:p"), 34_758));
        // Al vaciarse, la cola y el contexto llegan vacíos antes que el estado.
        m.next.clear();
        m.context = Some(String::new());
        assert_eq!(Kept::of(&m, Some(&k)), Some(k.clone()));
        m.status = "idle".into();
        assert_eq!(Kept::of(&m, Some(&k)), None);
        // Otra canción sin siguientes no hereda las de la anterior.
        m.status = "playing".into();
        m.now = Some(song("spotify:track:z"));
        assert_eq!(Kept::of(&m, Some(&k)).unwrap().tracks(), ["spotify:track:z"]);
        // Terminada: desde el principio.
        assert_eq!(Kept { position_ms: 199_000, ..k }.start_at(), 0);
    }

    #[test]
    fn track_from_soloist() {
        // Un `track_changed` de verdad (Soloist 1.3.10).
        let item = json!({
            "uri": "spotify:track:6b5P51m8xx2XA6U7sdNZ5E", "entity_type": "track",
            "decorations": {
                "identity": {"name": "Alone Again"},
                "visual_identity": {"cover": [
                    {"url": "https://i.scdn.co/image/small", "size": "small"},
                    {"url": "https://i.scdn.co/image/default", "size": "default"},
                    {"url": "https://i.scdn.co/image/large", "size": "large"}]},
                "parent": {"entity": {"uri": "spotify:album:4yP0hdKOZPNshxUOjY0cZj", "entity_type": "album", "decorations": {"identity": {"name": "After Hours"}}}},
                "creators": [{"entity": {"uri": "spotify:artist:1Xyo4u8uXC1ZmMpatF05PJ", "entity_type": "artist", "decorations": {"identity": {"name": "The Weeknd"}}}}],
                "playback": {"duration_ms": 250000, "content_ratings": []}
            }
        });
        let n = now_playing(&item).unwrap();
        assert_eq!(n.id.as_deref(), Some("6b5P51m8xx2XA6U7sdNZ5E"));
        assert_eq!(n.name, "Alone Again");
        assert_eq!(n.artists, vec![("The Weeknd".to_string(), Some("1Xyo4u8uXC1ZmMpatF05PJ".to_string()))]);
        assert_eq!(n.album, "After Hours");
        assert_eq!(n.album_id.as_deref(), Some("4yP0hdKOZPNshxUOjY0cZj"));
        assert_eq!(n.cover_url.as_deref(), Some("https://i.scdn.co/image/default"));
        assert_eq!(n.duration_ms, 250_000);
        assert!(now_playing(&json!({"uri": "", "decorations": {}})).is_none());
    }

    #[test]
    fn formats() {
        let s = Settings::default();
        let a = audio_info("spotify:track:x", "vorbis", 320_000, 44_100, &s);
        assert_eq!((a.codec.as_str(), a.kbps, a.format.as_deref()), ("Ogg Vorbis", Some(320), Some("OGG_VORBIS_320")));
        let f = audio_info("spotify:track:x", "flac", 0, 44_100, &s);
        assert_eq!((f.codec.as_str(), f.kbps, f.format.as_deref()), ("FLAC", None, Some("FLAC_FLAC")));
        let mut s = Settings::default();
        s.quality = crate::config::Quality::Hifi;
        assert_eq!(device_settings(&s).quality, web::AudioQuality::Hifi);
        assert_eq!(audio_info("spotify:track:x", "flac", 0, 44_100, &s).requested_kbps, None);
    }
}
