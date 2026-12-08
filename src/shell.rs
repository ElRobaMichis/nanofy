//! Ventana y bucle de eventos: winit + egui-winit + softbuffer. Todo el dibujo lo hace
//! `raster` en la CPU, así que no se crea ningún contexto OpenGL/Vulkan/DirectX y el
//! proceso no carga el driver gráfico (decenas o cientos de MB de RAM menos).
//!
//! Repintado bajo demanda: solo cuando hay entrada, cuando egui anima algo o cuando un hilo
//! de fondo pide un repintado. Durante animaciones se respeta el límite de FPS configurado.

use std::ffi::c_void;
use std::num::NonZeroU32;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use egui::{ViewportId, ViewportInfo};
use winit::application::ApplicationHandler;
use winit::dpi::LogicalSize;
use winit::event::{StartCause, WindowEvent};
use winit::event_loop::{ActiveEventLoop, ControlFlow, EventLoop, EventLoopProxy};
use winit::raw_window_handle::{HasWindowHandle, RawWindowHandle};
use winit::window::{Icon, Window, WindowAttributes, WindowId};

use crate::raster::Raster;

/// Clave en la memoria de egui con el límite de FPS pedido por la app.
pub const FPS_CAP_KEY: &str = "nanofy_fps_cap";
/// Clave con el coste del último fotograma en milisegundos (ui + rasterizado + presentación).
pub const FRAME_MS_KEY: &str = "nanofy_frame_ms";
/// [ui, teselado, rasterizado, presentación] del último fotograma, en ms.
pub const FRAME_PHASES_KEY: &str = "nanofy_frame_phases";
/// Ms entre el comienzo de este fotograma y el del anterior (para medir el ritmo).
pub const FRAME_GAP_KEY: &str = "nanofy_frame_gap";
static LAST_FRAME_START: Mutex<Option<Instant>> = Mutex::new(None);
/// Fotogramas por segundo para animaciones de fondo largas (spinners) cuando hace rato que el
/// usuario no toca nada. Las animaciones normales (transiciones, desplazamiento suave, hover) van
/// a la frecuencia del monitor: ver `INTERACTIVE_WINDOW`.
const IDLE_FPS: u32 = 30;
/// Lo que tarda presentar cuando Windows lo hizo esperar al refresco (sin espera, ~0,4 ms).
const PRESENT_BLOCKED_MS: f32 = 2.0;
/// Hasta cuándo (segundos de `RawInput::time`) hay una animación que debe verse fluida aunque no
/// se esté tocando nada (el desplazamiento de la letra al cambiar de renglón): mientras tanto, a la
/// frecuencia completa (la del monitor) en vez de `IDLE_FPS`.
pub const ANIM_UNTIL_KEY: &str = "nanofy_anim_until";
/// Tiempo tras la última entrada durante el que las animaciones van a la frecuencia completa.
/// Con 400 ms, una transición o el desplazamiento con inercia que duraban algo más acababan a
/// 24 fps y se veían a saltos.
const INTERACTIVE_WINDOW: Duration = Duration::from_millis(1500);
/// Frecuencia supuesta si el sistema no dice la del monitor.
const FALLBACK_HZ: u32 = 60;

pub trait UiApp {
    fn ui(&mut self, ui: &mut egui::Ui);
    fn on_exit(&mut self);
    /// Procesa lógica en segundo plano (ventana minimizada) sin pintar. Por defecto no hace nada.
    fn pump(&mut self, _ctx: &egui::Context) {}
    /// Lo último que la app pidió a la ventana (además de mandarlo con `send_viewport_cmd`), y se
    /// olvida: con la ventana minimizada no hay pasada de egui que aplique sus órdenes.
    fn take_window_request(&mut self) -> Option<WindowRequest> {
        None
    }
}

/// Captura pedida por el modo de control (`screenshot`): el próximo fotograma rasterizado se guarda
/// en PNG en esta ruta. Sale de nuestro propio búfer, así que funciona con la ventana tapada por
/// otras (no con ella minimizada: entonces no se pinta nada).
static SCREENSHOT: std::sync::Mutex<Option<std::path::PathBuf>> = std::sync::Mutex::new(None);

pub fn request_screenshot(path: std::path::PathBuf) {
    if let Ok(mut s) = SCREENSHOT.lock() {
        *s = Some(path);
    }
}

fn screenshot_pending() -> bool {
    SCREENSHOT.lock().map(|s| s.is_some()).unwrap_or(false)
}

/// Eventos sintéticos del modo de control (`scroll_bench`): uno por fotograma, como los mandaría
/// winit, para medir el scroll de verdad (los clics y la rueda que manda Windows a otra ventana no
/// llegan a egui).
static INJECT: Mutex<std::collections::VecDeque<Vec<egui::Event>>> = Mutex::new(std::collections::VecDeque::new());

pub fn inject_events(frames: impl IntoIterator<Item = Vec<egui::Event>>) {
    if let Ok(mut q) = INJECT.lock() {
        q.extend(frames);
    }
}

fn take_injected() -> Option<Vec<egui::Event>> {
    INJECT.lock().ok().and_then(|mut q| q.pop_front())
}

/// Guarda `pixels` (0x00RRGGBB, como el búfer de softbuffer) en PNG, en otro hilo.
fn save_screenshot(path: std::path::PathBuf, pixels: &[u32], w: u32, h: u32) {
    let rgb: Vec<u8> = pixels.iter().flat_map(|p| [(p >> 16) as u8, (p >> 8) as u8, *p as u8]).collect();
    std::thread::spawn(move || match image::RgbImage::from_raw(w, h, rgb).map(|img| img.save(&path)) {
        Some(Ok(())) => log::info!("[control] captura en {}", path.display()),
        other => log::warn!("[control] no se pudo guardar la captura en {}: {other:?}", path.display()),
    });
}

/// Lo que la app pide a la ventana y debe cumplirse aunque esté minimizada (ver
/// `UiApp::take_window_request`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum WindowRequest {
    /// Cerrar la aplicación (atajo, modo de control, reinicio tras actualizar, `--diag`).
    Close,
    /// Minimizarla (`true`) o volver a mostrarla (modo de control). Solo por aquí, no también
    /// como orden de egui: esa se quedaría en su cola y se aplicaría tarde, al restaurar.
    Minimized(bool),
}

pub struct WindowConfig {
    pub title: String,
    pub size: (f32, f32),
    pub min_size: (f32, f32),
    /// RGBA de 32×32.
    pub icon_rgba: Option<Vec<u8>>,
}

#[derive(Debug)]
pub enum UserEvent {
    Repaint { when: Instant },
    /// Latido del vigilante: comprueba que el hilo de la interfaz sigue atendiendo eventos.
    Ping,
}

/// Última vez (ms desde el arranque) que el bucle de la interfaz atendió algo.
static UI_BEAT: AtomicU64 = AtomicU64::new(0);
/// Qué estaba haciendo la interfaz, para saber dónde se quedó si deja de responder.
static UI_PHASE: Mutex<(&'static str, String)> = Mutex::new(("arranque", String::new()));

/// Anota la fase en curso de la interfaz (con un detalle opcional, p. ej. el evento).
pub fn ui_phase(phase: &'static str, detail: impl FnOnce() -> String) {
    if let Ok(mut p) = UI_PHASE.lock() {
        *p = (phase, detail());
    }
}

/// Termina el proceso ya, sin destructores ni avisos de descarga a las DLL. En Windows,
/// `std::process::exit` (ExitProcess) mata primero los demás hilos, el seguro de 3 s incluido, y
/// luego avisa a cada DLL y corre los destructores de los `thread_local` de este hilo: si algo ahí
/// se queda esperando un cerrojo de un hilo ya muerto, el proceso no termina nunca y no queda
/// nadie que lo corte. Lo persistente ya está escrito (el registro va directo al fichero).
fn terminate_process() -> ! {
    #[cfg(windows)]
    unsafe {
        use windows::Win32::System::Threading::{GetCurrentProcess, TerminateProcess};
        let _ = TerminateProcess(GetCurrentProcess(), 0);
    }
    std::process::exit(0);
}

/// Vigilante: cada 2 s pide un latido a la interfaz; si no lo atiende en 10 s, deja en el registro
/// en qué fase se quedó (y avisa de nuevo cuando se recupera). Sin esto, un bloqueo del hilo de la
/// interfaz no deja rastro: la ventana simplemente deja de responder.
fn spawn_ui_watchdog(proxy: EventLoopProxy<UserEvent>) {
    let _ = std::thread::Builder::new()
        .name("nanofy-vigilante".into())
        .stack_size(64 * 1024)
        .spawn(move || {
            let mut stalled_since: Option<u64> = None;
            loop {
                std::thread::sleep(Duration::from_secs(2));
                if proxy.send_event(UserEvent::Ping).is_err() {
                    return;
                }
                let now = crate::since_start_ms();
                let beat = UI_BEAT.load(Ordering::Relaxed);
                if beat == 0 {
                    continue;
                }
                let behind = now.saturating_sub(beat);
                match (behind > 10_000, stalled_since) {
                    (true, None) => {
                        stalled_since = Some(beat);
                        let (phase, detail) = UI_PHASE.lock().map(|p| (p.0, p.1.clone())).unwrap_or_default();
                        log::error!("[vigilante] la interfaz no responde desde hace {} s; fase: {phase} {detail}", behind / 1000);
                    }
                    (false, Some(since)) => {
                        stalled_since = None;
                        log::warn!("[vigilante] la interfaz vuelve a responder tras {} s", now.saturating_sub(since) / 1000);
                    }
                    _ => {}
                }
            }
        });
}

/// Recursos nativos que la app puede necesitar (p. ej. el HWND para las teclas multimedia).
#[derive(Clone, Copy, Default)]
pub struct NativeHandles {
    pub hwnd: Option<*mut c_void>,
}

type MakeApp<A> = Box<dyn FnOnce(&egui::Context, NativeHandles) -> A>;

struct Shell<A: UiApp> {
    ctx: egui::Context,
    config: WindowConfig,
    make_app: Option<MakeApp<A>>,
    app: Option<A>,
    window: Option<Arc<Window>>,
    egui_winit: Option<egui_winit::State>,
    sb_context: Option<softbuffer::Context<Arc<Window>>>,
    surface: Option<softbuffer::Surface<Arc<Window>, Arc<Window>>>,
    surface_size: (u32, u32),
    /// Escala con la que se anotó el tamaño de la ventana en el registro (para diagnosticar
    /// diseños que dependen del ancho: la escala de Windows cambia el ancho útil).
    logged_scale: f32,
    /// Tamaño anotado y cuándo anotar el nuevo (tras dos segundos sin cambiar: no a cada paso
    /// mientras se arrastra el borde).
    logged_size: (u32, u32),
    size_log_at: Option<std::time::Instant>,
    raster: Raster,
    info: ViewportInfo,
    start: Instant,
    last_paint: Instant,
    /// Última entrada del usuario: las animaciones sin interacción (spinners, letras) se
    /// limitan a `IDLE_FPS`; el límite alto solo se usa mientras el usuario interactúa.
    last_input: Instant,
    next_repaint: Option<Instant>,
    exited: bool,
    frames: u64,
    /// Frecuencia de refresco del monitor en el que está la ventana (Hz; 0 si no se sabe).
    monitor_hz: u32,
    /// El último fotograma esperó al refresco del monitor (DwmFlush): el siguiente puede
    /// empezar enseguida, el ritmo lo marca el monitor y no un temporizador.
    vsynced: bool,
    /// Firma del último fotograma presentado (primitivas, tamaño, escala y fondo). Si el
    /// siguiente sale igual, no se rasteriza ni se presenta: la ventana ya lo muestra.
    /// `None` obliga a pintar (cambio de tamaño, de escala, ventana que vuelve a verse...).
    last_sig: Option<u64>,
    /// Último fotograma presentado de verdad: como seguro, nunca se pasa más de `MAX_SKIP` sin
    /// presentar aunque todo siga igual (por si el sistema perdió el contenido sin avisar).
    last_present: Instant,
    /// El repintado lo pidió la propia app (temporizador o entrada); si no, lo pidió el sistema y
    /// hay que presentar aunque nada haya cambiado.
    self_requested: bool,
    /// Ráfaga de fotogramas presentados (scroll, animación) para el registro de fluidez.
    burst: Burst,
}

/// Mide una ráfaga de fotogramas presentados seguidos y, al acabar, la deja en el registro
/// (`[fluidez]`): intervalos, refrescos saltados, trabajo, presentar y espera al refresco. Es lo
/// que pasa de verdad con la ventana a la vista, que la rueda sintética del modo de control no
/// reproduce (con la ventana tapada, Windows presenta de otra manera).
#[derive(Default)]
struct Burst {
    last: Option<Instant>,
    /// [intervalo desde el anterior, trabajo, presentar, espera, vsync (0/1)] en ms.
    frames: Vec<[f32; 5]>,
}

impl Burst {
    /// Fin de la ráfaga: sin presentar en este tiempo.
    const GAP_END: Duration = Duration::from_millis(150);

    fn push(&mut self, t0: Instant, work: f32, present: f32, wait: f32, vsynced: bool, hz: u32, fps: u32) {
        let gap = self.last.map(|l| t0.saturating_duration_since(l));
        if gap.is_none_or(|g| g > Self::GAP_END) || self.frames.len() >= 2000 {
            self.flush(hz, fps);
        }
        let gap_ms = gap.filter(|g| *g <= Self::GAP_END).map_or(0.0, |g| g.as_secs_f32() * 1000.0);
        self.frames.push([gap_ms, work, present, wait, if vsynced { 1.0 } else { 0.0 }]);
        self.last = Some(t0);
    }

    fn flush(&mut self, hz: u32, fps: u32) {
        let f = std::mem::take(&mut self.frames);
        if f.len() < 30 {
            return;
        }
        let period = if hz > 0 { 1000.0 / hz as f32 } else { 1000.0 / 60.0 };
        let col = |k: usize| {
            let mut v: Vec<f32> = f.iter().skip(1).map(|x| x[k]).collect();
            v.sort_by(f32::total_cmp);
            v
        };
        let at = |v: &[f32], q: f32| v.get(((v.len().max(1) - 1) as f32 * q).round() as usize).copied().unwrap_or(0.0);
        let gaps = col(0);
        // Un refresco perdido son 2-4 periodos; más es una pausa entre golpes de rueda (no había
        // nada que pintar), no un tirón.
        let skipped = gaps.iter().filter(|g| **g > period * 1.5 && **g < period * 4.5).count();
        let (work, present, wait) = (col(1), col(2), col(3));
        let vsync = f.iter().filter(|x| x[4] > 0.5).count();
        log::info!(
            "[fluidez] {} fotogramas a {hz} Hz (límite {fps}): intervalo p50 {:.1} p95 {:.1} max {:.1} ms, {skipped} saltados ({:.0} %); trabajo p95 {:.1}, presentar p50 {:.1} p95 {:.1}, espera p50 {:.1} p95 {:.1} ms; vsync {}/{}",
            f.len(),
            at(&gaps, 0.5),
            at(&gaps, 0.95),
            at(&gaps, 1.0),
            skipped as f32 * 100.0 / gaps.len().max(1) as f32,
            at(&work, 0.95),
            at(&present, 0.5),
            at(&present, 0.95),
            at(&wait, 0.5),
            at(&wait, 0.95),
            vsync,
            f.len(),
        );
    }
}

/// Lo más que se deja sin presentar una ventana cuyo contenido no cambia.
const MAX_SKIP: Duration = Duration::from_millis(500);

/// Firma rápida (no criptográfica) de lo que se va a pintar: vértices, índices, recortes y
/// texturas de cada malla, y los callbacks de desenfoque. Cuesta una fracción de lo que cuesta
/// rasterizar y presentar la ventana entera.
pub(crate) fn frame_signature(primitives: &[egui::ClippedPrimitive], w: u32, h: u32, ppp: f32, clear: egui::Color32) -> u64 {
    struct Fx(u64);
    impl Fx {
        #[inline]
        fn add(&mut self, x: u64) {
            self.0 = (self.0.rotate_left(5) ^ x).wrapping_mul(0x51_7c_c1_b7_27_22_0a_95);
        }
        #[inline]
        fn rect(&mut self, r: egui::Rect) {
            self.add(((r.min.x.to_bits() as u64) << 32) | r.min.y.to_bits() as u64);
            self.add(((r.max.x.to_bits() as u64) << 32) | r.max.y.to_bits() as u64);
        }
    }
    let mut fx = Fx(0);
    fx.add(((w as u64) << 32) | h as u64);
    fx.add(((ppp.to_bits() as u64) << 32) | u32::from_ne_bytes(clear.to_array()) as u64);
    for p in primitives {
        fx.rect(p.clip_rect);
        match &p.primitive {
            egui::epaint::Primitive::Mesh(m) => {
                fx.add(match m.texture_id {
                    egui::TextureId::Managed(id) => id << 1,
                    egui::TextureId::User(id) => (id << 1) | 1,
                });
                fx.add(m.vertices.len() as u64);
                for v in &m.vertices {
                    fx.add(((v.pos.x.to_bits() as u64) << 32) | v.pos.y.to_bits() as u64);
                    fx.add(((v.uv.x.to_bits() as u64) << 32) | v.uv.y.to_bits() as u64);
                    fx.add(u32::from_ne_bytes(v.color.to_array()) as u64);
                }
                fx.add(m.indices.len() as u64);
                for pair in m.indices.chunks(2) {
                    fx.add(((pair[0] as u64) << 32) | pair.get(1).copied().unwrap_or(u32::MAX) as u64);
                }
            }
            egui::epaint::Primitive::Callback(cb) => {
                fx.rect(cb.rect);
                if let Some(b) = cb.callback.downcast_ref::<crate::raster::BackdropBlur>() {
                    fx.add(((b.sigma.to_bits() as u64) << 32) | b.corner.to_bits() as u64);
                } else {
                    // Un callback desconocido: no se puede saber si cambió, se pinta siempre.
                    return rand_salt();
                }
            }
        }
    }
    fx.0
}

/// Frecuencia de refresco del monitor de la ventana, en Hz (0 si el sistema no la da).
fn refresh_hz(window: &Window) -> u32 {
    window
        .current_monitor()
        .and_then(|m| m.refresh_rate_millihertz())
        .map_or(0, |mhz| (mhz + 500) / 1000)
}

/// Espera al siguiente refresco del compositor (DWM). `false` si no se pudo (sin composición).
#[cfg(windows)]
fn wait_vblank() -> bool {
    // SAFETY: DwmFlush no recibe punteros; solo bloquea hasta la próxima composición.
    unsafe { windows::Win32::Graphics::Dwm::DwmFlush() }.is_ok()
}

/// Fuera de Windows no hay una espera equivalente sin GPU: el ritmo lo marca el temporizador.
#[cfg(not(windows))]
fn wait_vblank() -> bool {
    false
}

/// Un valor distinto en cada llamada (para firmas que nunca deben coincidir).
fn rand_salt() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static N: AtomicU64 = AtomicU64::new(1);
    N.fetch_add(0x9e37_79b9_7f4a_7c15, Ordering::Relaxed)
}

pub fn run<A: UiApp + 'static>(
    config: WindowConfig,
    make_app: impl FnOnce(&egui::Context, NativeHandles) -> A + 'static,
) -> Result<(), Box<dyn std::error::Error>> {
    let event_loop = EventLoop::<UserEvent>::with_user_event().build()?;
    crate::tmark("bucle de eventos");
    let proxy: EventLoopProxy<UserEvent> = event_loop.create_proxy();
    spawn_ui_watchdog(proxy.clone());
    let ctx = egui::Context::default();
    crate::tmark("contexto egui");
    {
        let proxy = Mutex::new(proxy);
        ctx.set_request_repaint_callback(move |info| {
            let when = Instant::now() + info.delay;
            let _ = proxy.lock().unwrap().send_event(UserEvent::Repaint { when });
        });
    }
    let mut shell = Shell {
        ctx,
        config,
        make_app: Some(Box::new(make_app)),
        app: None,
        window: None,
        egui_winit: None,
        sb_context: None,
        surface: None,
        surface_size: (0, 0),
        logged_scale: 0.0,
        logged_size: (0, 0),
        size_log_at: None,
        raster: Raster::default(),
        info: ViewportInfo::default(),
        start: Instant::now(),
        last_paint: Instant::now(),
        last_input: Instant::now(),
        next_repaint: None,
        exited: false,
        frames: 0,
        monitor_hz: 0,
        vsynced: false,
        last_sig: None,
        last_present: Instant::now(),
        burst: Burst::default(),
        self_requested: false,
    };
    event_loop.run_app(&mut shell)?;
    Ok(())
}

impl<A: UiApp> Shell<A> {
    fn create_window(&mut self, el: &ActiveEventLoop) {
        let mut attrs = WindowAttributes::default()
            .with_title(self.config.title.clone())
            .with_inner_size(LogicalSize::new(self.config.size.0, self.config.size.1))
            .with_min_inner_size(LogicalSize::new(
                self.config.min_size.0,
                self.config.min_size.1,
            ));
        if let Some(rgba) = self.config.icon_rgba.clone() {
            if let Ok(icon) = Icon::from_rgba(rgba, 32, 32) {
                attrs = attrs.with_window_icon(Some(icon));
            }
        }
        // La ventana se crea oculta: crearla visible cuesta ~18 ms más (DWM la presenta vacía).
        // Se pinta el primer fotograma y entonces se muestra ya con contenido.
        attrs = attrs.with_visible(false);
        let window = Arc::new(el.create_window(attrs).expect("no se pudo crear la ventana"));
        crate::tmark("ventana win32");
        self.monitor_hz = refresh_hz(&window);
        log::info!("[ventana] monitor a {} Hz", self.monitor_hz);

        let sb_context =
            softbuffer::Context::new(window.clone()).expect("no se pudo crear el contexto de dibujo");
        let surface = softbuffer::Surface::new(&sb_context, window.clone())
            .expect("no se pudo crear la superficie de dibujo");

        crate::tmark("softbuffer");
        let state = egui_winit::State::new(
            self.ctx.clone(),
            ViewportId::ROOT,
            &*window,
            Some(window.scale_factor() as f32),
            window.theme(),
            None,
        );
        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &window, true);

        let handles = NativeHandles {
            hwnd: match window.window_handle().map(|h| h.as_raw()) {
                Ok(RawWindowHandle::Win32(h)) => Some(h.hwnd.get() as *mut c_void),
                _ => None,
            },
        };
        if let Some(make) = self.make_app.take() {
            self.app = Some(make(&self.ctx, handles));
        }

        self.window = Some(window.clone());
        self.egui_winit = Some(state);
        self.sb_context = Some(sb_context);
        self.surface = Some(surface);
        self.paint(el);
        window.set_visible(true);
        let since = crate::ms_since_process_creation().unwrap_or(0.0);
        let _ = crate::VISIBLE_MS.set(since);
        crate::tmark(&format!("ventana visible ({since:.0} ms desde la creación del proceso)"));
        window.request_redraw();
    }

    fn exit(&mut self, el: &ActiveEventLoop) {
        if self.exited {
            return;
        }
        self.exited = true;
        // Seguro final: si algo bloquea la salida (visto de forma intermitente en las pruebas
        // desde el 13 sep 2026: el proceso seguía vivo tras pedir el cierre), se termina igual a
        // los 3 s. Lo persistente se escribe antes, y de forma atómica, así que no se pierde nada.
        let _ = std::thread::Builder::new().name("nanofy-salida".into()).stack_size(64 * 1024).spawn(|| {
            std::thread::sleep(Duration::from_secs(3));
            // Nada de registro aquí: si lo bloqueado fuese el propio registro, esto no llegaría.
            terminate_process();
        });
        let t = Instant::now();
        // La ventana desaparece al instante; la despedida a Spotify sigue en segundo plano.
        if let Some(w) = &self.window {
            w.set_visible(false);
        }
        if let Some(app) = self.app.as_mut() {
            app.on_exit();
        }
        log::info!("[t] on_exit tardó {} ms", t.elapsed().as_millis());
        el.exit();
        // Los destructores (runtime de tokio, hilos de audio, SMTC) pueden tardar segundos o
        // bloquearse; todo lo persistente ya está guardado, así que terminamos aquí.
        terminate_process();
    }

    /// Fotogramas por segundo a los que puede ir la ventana: los del monitor, o el límite
    /// configurado si es menor (no sirve de nada pintar más rápido de lo que el monitor enseña).
    fn full_fps(&self) -> u32 {
        let setting = self.ctx.data(|d| d.get_temp::<u32>(egui::Id::new(FPS_CAP_KEY))).unwrap_or(0);
        let monitor = if self.monitor_hz > 0 { self.monitor_hz } else { FALLBACK_HZ };
        match setting {
            0 => monitor,
            s => s.clamp(30, 480).min(monitor.max(30)),
        }
    }

    /// Límite de fps vigente: el completo si hay interacción reciente o una animación que debe
    /// verse fluida (la letra), si no `IDLE_FPS`.
    fn effective_fps(&self) -> u32 {
        let full = self.full_fps();
        let anim_until = self.ctx.data(|d| d.get_temp::<f64>(egui::Id::new(ANIM_UNTIL_KEY))).unwrap_or(0.0);
        if self.last_input.elapsed() < INTERACTIVE_WINDOW || anim_until > self.start.elapsed().as_secs_f64() {
            full
        } else {
            IDLE_FPS.min(full)
        }
    }

    /// Intervalo mínimo entre el comienzo de dos fotogramas. Si el último esperó al refresco
    /// del monitor, medio periodo basta: la espera ya marcó el ritmo y un temporizador encima
    /// solo haría que de vez en cuando se saltara un refresco (tirones).
    fn min_interval(&self) -> Duration {
        let period = Duration::from_secs_f64(1.0 / self.effective_fps() as f64);
        if self.vsynced {
            period / 2
        } else {
            period
        }
    }

    /// Repintado pedido por la entrada o por egui: enseguida si ya toca, si no a su hora.
    fn request_paced(&mut self, window: &Window, when: Instant) {
        let when = when.max(self.last_paint + self.min_interval());
        if when <= Instant::now() {
            window.request_redraw();
        } else {
            self.schedule(when);
        }
    }

    fn schedule(&mut self, when: Instant) {
        self.next_repaint = Some(self.next_repaint.map_or(when, |n| n.min(when)));
    }

    fn paint(&mut self, el: &ActiveEventLoop) {
        ui_phase("pintar", String::new);
        let (Some(window), Some(state), Some(app), Some(surface)) = (
            self.window.clone(),
            self.egui_winit.as_mut(),
            self.app.as_mut(),
            self.surface.as_mut(),
        ) else {
            return;
        };
        if window.is_minimized() == Some(true) {
            // Minimizada: no se rasteriza, pero SÍ se procesan los eventos del backend (cambios
            // de canción, posición, letra, controles de medios). Si no, al restaurar tras varias
            // canciones la posición quedaba desfasada.
            app.pump(&self.ctx);
            // Las órdenes de ventana de la app se aplican al final de una pasada de egui, y
            // minimizada no hay ninguna: cerrar se quedaba esperando a que alguien la restaurara
            // (y el seguro de 3 s de `exit` ni se armaba). Así que estas dos se cumplen aquí.
            match app.take_window_request() {
                Some(WindowRequest::Close) => {
                    self.exit(el);
                    return;
                }
                Some(WindowRequest::Minimized(on)) => window.set_minimized(on),
                None => {}
            }
            self.schedule(Instant::now() + Duration::from_millis(500));
            return;
        }
        let t0 = Instant::now();
        let self_requested = self.self_requested;
        let mut vsynced = false;

        egui_winit::update_viewport_info(&mut self.info, &self.ctx, &window, false);
        let mut raw_input = state.take_egui_input(&window);
        raw_input.time = Some(self.start.elapsed().as_secs_f64());
        raw_input.viewports = std::iter::once((ViewportId::ROOT, self.info.clone())).collect();
        let injected = take_injected();
        if let Some(ev) = injected.as_ref() {
            raw_input.events.extend(ev.iter().cloned());
            // Cuenta como entrada del usuario: el ritmo pasa al de la pantalla igual que con la
            // rueda de verdad.
            self.last_input = Instant::now();
        }

        let mut full = self.ctx.run_ui(raw_input, |ui| app.ui(ui));
        let t_ui = t0.elapsed().as_secs_f32() * 1000.0;
        // Con la ventana visible, egui aplica el cierre más abajo (la misma orden); minimizar o
        // restaurar solo llegan por aquí.
        if let Some(WindowRequest::Minimized(on)) = app.take_window_request() {
            window.set_minimized(on);
        }

        state.handle_platform_output(&window, full.platform_output);

        let mut actions = Vec::new();
        let mut repaint_delay = Duration::MAX;
        if let Some(vo) = full.viewport_output.get(&ViewportId::ROOT) {
            repaint_delay = vo.repaint_delay;
        }
        if injected.is_some() && INJECT.lock().map(|q| !q.is_empty()).unwrap_or(false) {
            repaint_delay = Duration::ZERO;
        }
        if let Some(vo) = full.viewport_output.get(&ViewportId::ROOT) {
            egui_winit::process_viewport_commands(
                &self.ctx,
                &mut self.info,
                vo.commands.clone(),
                &window,
                &mut actions,
            );
        }
        if self.info.close_requested() {
            full.textures_delta.clear();
            self.exit(el);
            return;
        }
        self.info.events.clear();

        // Rasterizado
        self.raster.update_textures(&full.textures_delta);
        let ppp = full.pixels_per_point;
        let primitives = self.ctx.tessellate(full.shapes, ppp);
        let t_tess = t0.elapsed().as_secs_f32() * 1000.0;
        let mut t_raster = t_tess;
        let mut present_ms = 0.0f32;

        let size = window.inner_size();
        let now = std::time::Instant::now();
        if (size.width, size.height) != self.logged_size && self.size_log_at.is_none() {
            self.size_log_at = Some(now + std::time::Duration::from_secs(2));
        }
        let settled = self.size_log_at.is_some_and(|at| now >= at);
        if size.width > 0 && size.height > 0 && (ppp != self.logged_scale || settled) {
            self.logged_scale = ppp;
            self.logged_size = (size.width, size.height);
            self.size_log_at = None;
            log::info!(
                "[ventana] {}×{} px con escala {:.0} % = {:.0}×{:.0} de diseño",
                size.width,
                size.height,
                ppp * 100.0,
                size.width as f32 / ppp,
                size.height as f32 / ppp
            );
        }
        if size.width > 0 && size.height > 0 {
            if self.surface_size != (size.width, size.height) {
                if let (Some(w), Some(h)) = (NonZeroU32::new(size.width), NonZeroU32::new(size.height))
                {
                    if surface.resize(w, h).is_ok() {
                        self.surface_size = (size.width, size.height);
                    }
                }
            }
            let clear = self.ctx.global_style().visuals.panel_fill;
            // Fotograma igual al que ya está en pantalla (el ratón se movió sin tocar nada, un
            // sondeo sin cambios...): no se rasteriza ni se presenta. Solo si el repintado lo pidió
            // la app, no hay texturas nuevas y no ha pasado demasiado desde el último.
            let sig = frame_signature(&primitives, size.width, size.height, ppp, clear);
            let unchanged = self_requested
                && !screenshot_pending()
                && full.textures_delta.set.is_empty()
                && self.last_sig == Some(sig)
                && self.last_present.elapsed() < MAX_SKIP;
            if unchanged {
                t_raster = t0.elapsed().as_secs_f32() * 1000.0;
            } else if self.surface_size == (size.width, size.height) {
                if let Ok(mut buffer) = surface.buffer_mut() {
                    self.raster.paint(
                        &mut buffer,
                        size.width as usize,
                        size.height as usize,
                        ppp,
                        &primitives,
                        clear,
                    );
                    t_raster = t0.elapsed().as_secs_f32() * 1000.0;
                    if let Some(path) = SCREENSHOT.lock().ok().and_then(|mut s| s.take()) {
                        save_screenshot(path, &buffer, size.width, size.height);
                    }
                    let tp = Instant::now();
                    self.last_sig = buffer.present().is_ok().then_some(sig);
                    present_ms = tp.elapsed().as_secs_f32() * 1000.0;
                    self.last_present = Instant::now();
                    // Mientras se anima a la frecuencia del monitor, se espera a su refresco
                    // tras presentar: cada fotograma cae en un refresco distinto y a intervalos
                    // iguales, sin repetidos ni saltados (lo que se nota como tirones aunque la
                    // media de fps sea alta). Si presentar ya se bloqueó (Windows no había
                    // recogido el fotograma anterior y esperó a su refresco), ya estamos en el
                    // refresco: esperar otro con DwmFlush perdía uno entero (14 ms en vez de 7).
                    let at_rate = self.monitor_hz > 0 && self.effective_fps() + 2 >= self.monitor_hz;
                    vsynced = at_rate && (present_ms >= PRESENT_BLOCKED_MS || wait_vblank());
                    let end = t0.elapsed().as_secs_f32() * 1000.0;
                    let (hz, fps) = (self.monitor_hz, self.effective_fps());
                    self.burst.push(t0, t_raster, present_ms, end - t_raster - present_ms, vsynced, hz, fps);
                }
            }
        }
        self.raster.free_textures(&full.textures_delta);
        full.textures_delta.clear();

        let frame_ms = t0.elapsed().as_secs_f32() * 1000.0;
        let repaint_delay_dbg = repaint_delay;
        if self.frames == 0 {
            let since = crate::ms_since_process_creation().unwrap_or(0.0);
            let _ = crate::FIRST_FRAME_MS.set(since);
            log::info!("[t] primer fotograma pintado ({frame_ms:.1} ms de trabajo; {since:.0} ms desde la creación del proceso)");
        }
        self.frames += 1;
        if self.frames % 25 == 0 {
            let causes: Vec<String> = self
                .ctx
                .repaint_causes()
                .iter()
                .map(|c| format!("{}:{}", c.file, c.line))
                .collect();
            log::debug!("[t] fotograma {} ({frame_ms:.1} ms, repaint_delay siguiente {:?}, causas {:?})", self.frames, repaint_delay_dbg, causes);
        }
        self.ctx.data_mut(|d| {
            d.insert_temp(egui::Id::new(FRAME_MS_KEY), frame_ms);
            d.insert_temp(egui::Id::new(FRAME_PHASES_KEY), [t_ui, t_tess - t_ui, t_raster - t_tess, frame_ms - t_raster]);
            let gap = LAST_FRAME_START.lock().ok().and_then(|mut l| l.replace(t0)).map(|p| (t0 - p).as_secs_f32() * 1000.0);
            d.insert_temp(egui::Id::new(FRAME_GAP_KEY), [gap.unwrap_or(0.0), present_ms]);
        });
        // El ritmo se cuenta desde el comienzo del fotograma: contado desde el final, con 144
        // fps (6,9 ms) y 5 ms de trabajo salían ~84 fps de verdad. Tras esperar al refresco del
        // monitor, desde ahí (la espera es parte del periodo).
        self.vsynced = vsynced;
        self.last_paint = if vsynced { Instant::now() - Duration::from_secs_f64(0.5 / self.effective_fps() as f64) } else { t0 };

        // Siguiente repintado, respetando el límite de FPS durante animaciones.
        if repaint_delay < Duration::from_secs(3600) {
            let when = (Instant::now() + repaint_delay).max(self.last_paint + self.min_interval());
            self.schedule(when);
        }
    }
}

impl<A: UiApp> ApplicationHandler<UserEvent> for Shell<A> {
    fn resumed(&mut self, el: &ActiveEventLoop) {
        if self.window.is_none() {
            self.create_window(el);
        }
    }

    fn new_events(&mut self, _el: &ActiveEventLoop, cause: StartCause) {
        UI_BEAT.store(crate::since_start_ms().max(1), Ordering::Relaxed);
        if let StartCause::ResumeTimeReached { .. } = cause {
            self.next_repaint = None;
            if let Some(w) = &self.window {
                w.request_redraw();
            }
        }
    }

    fn user_event(&mut self, _el: &ActiveEventLoop, event: UserEvent) {
        match event {
            UserEvent::Repaint { when } => {
                if let Some(w) = self.window.clone() {
                    self.self_requested = true;
                    self.request_paced(&w, when);
                }
            }
            UserEvent::Ping => {}
        }
    }

    fn window_event(&mut self, el: &ActiveEventLoop, _id: WindowId, event: WindowEvent) {
        let Some(window) = self.window.clone() else {
            return;
        };
        if matches!(
            event,
            WindowEvent::CursorMoved { .. }
                | WindowEvent::MouseInput { .. }
                | WindowEvent::MouseWheel { .. }
                | WindowEvent::KeyboardInput { .. }
                | WindowEvent::Touch(_)
                | WindowEvent::Resized(_)
        ) {
            self.last_input = Instant::now();
        }
        match &event {
            WindowEvent::CloseRequested => {
                self.exit(el);
                return;
            }
            WindowEvent::RedrawRequested => {
                self.paint(el);
                self.self_requested = false;
                return;
            }
            WindowEvent::Resized(_) => {
                self.last_sig = None;
                window.request_redraw();
            }
            WindowEvent::ScaleFactorChanged { .. } | WindowEvent::Occluded(_) | WindowEvent::ThemeChanged(_) => {
                self.last_sig = None;
                self.monitor_hz = refresh_hz(&window);
            }
            WindowEvent::Moved(_) => {
                // Puede haber pasado a otro monitor, con otra frecuencia.
                let hz = refresh_hz(&window);
                if hz != self.monitor_hz {
                    log::info!("[ventana] monitor a {hz} Hz");
                    self.monitor_hz = hz;
                }
            }
            _ => {}
        }
        if let Some(state) = self.egui_winit.as_mut() {
            let resp = state.on_window_event(&window, &event);
            if resp.repaint {
                // Con el mismo ritmo que el resto: un ratón de 1000 Hz no fuerza 1000 fotogramas
                // por segundo a destiempo del monitor.
                self.self_requested = true;
                self.request_paced(&window, Instant::now());
            }
        }
    }

    fn about_to_wait(&mut self, el: &ActiveEventLoop) {
        ui_phase("en espera", String::new);
        match self.next_repaint {
            Some(when) if when <= Instant::now() => {
                self.next_repaint = None;
                if let Some(w) = &self.window {
                    self.self_requested = true;
                    w.request_redraw();
                }
                el.set_control_flow(ControlFlow::Wait);
            }
            Some(when) => el.set_control_flow(ControlFlow::WaitUntil(when)),
            None => el.set_control_flow(ControlFlow::Wait),
        }
    }

    fn exiting(&mut self, el: &ActiveEventLoop) {
        // El bucle termina sin haber pasado por `exit` (p. ej. al apagar Windows): el mismo
        // camino, con su seguro de 3 s. Antes se volvía de aquí y `main` soltaba la app con su
        // runtime de tokio, que espera a sus hilos sin límite (uno podía estar soltando un
        // reproductor con cargas atascadas).
        self.exit(el);
    }
}
