use crate::config::AudioFormat;
use crate::convert::Converter;
use crate::decoder::AudioPacket;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum SinkError {
    #[error("Audio Sink Error Not Connected: {0}")]
    NotConnected(String),
    #[error("Audio Sink Error Connection Refused: {0}")]
    ConnectionRefused(String),
    #[error("Audio Sink Error On Write: {0}")]
    OnWrite(String),
    #[error("Audio Sink Error Invalid Parameters: {0}")]
    InvalidParams(String),
    #[error("Audio Sink Error Changing State: {0}")]
    StateChange(String),
}

pub type SinkResult<T> = Result<T, SinkError>;

pub trait Sink {
    fn start(&mut self) -> SinkResult<()> {
        Ok(())
    }
    fn stop(&mut self) -> SinkResult<()> {
        Ok(())
    }
    /// Pausa ya: calla la salida sin esperar a que suene lo que tiene en cola, que se queda ahí
    /// para reanudar justo donde se paró (`start`). `stop`, en cambio, deja que termine de sonar.
    /// Por defecto, `stop`.
    fn pause_now(&mut self) -> SinkResult<()> {
        self.stop()
    }
    /// Tira lo que haya en cola sin que suene (buscar, otra canción, parar) y deja la salida como
    /// estaba, sonando o en pausa. Lo siguiente que se escriba entra con una rampa corta.
    fn clear(&mut self) {}
    /// Deja abierta la salida, en pausa y sin sonar, para que el próximo `start` no tenga que
    /// abrirla: el reproductor lo pide al empezar a cargar una canción, mientras va la red.
    fn prepare(&mut self) -> SinkResult<()> {
        Ok(())
    }
    /// Audio escrito que aún no ha sonado (lo que hay en cola), en ms; 0 si no se sabe.
    fn queued_ms(&self) -> u32 {
        0
    }
    /// Suelta el dispositivo de salida tras un rato en pausa (lo pide el reproductor); el
    /// siguiente `start` lo vuelve a abrir.
    fn release(&mut self) {}
    fn write(&mut self, packet: AudioPacket, converter: &mut Converter) -> SinkResult<()>;
}

pub type SinkBuilder = fn(Option<String>, AudioFormat) -> Box<dyn Sink>;

/// Cola de la salida sin sonar y entrada suave tras vaciarla; el reproductor usa `resume_from`.
pub mod out_queue;
#[cfg(any(feature = "rodio-backend", feature = "rodiojack-backend"))]
mod resample;
#[cfg(any(feature = "rodio-backend", feature = "rodiojack-backend"))]
mod rodio;
#[cfg(feature = "rodio-backend")]
use self::rodio::RodioSink;
#[cfg(feature = "rodio-backend")]
pub use self::rodio::{default_output, default_output_name, output_device_name, output_device_present, output_info, output_ok, probe_output, set_output_volume};

pub const BACKENDS: &[(&str, SinkBuilder)] = &[
    #[cfg(feature = "rodio-backend")]
    (RodioSink::NAME, rodio::mk_rodio), // default goes first
    #[cfg(feature = "rodiojack-backend")]
    ("rodiojack", rodio::mk_rodiojack),
];

pub fn find(name: Option<String>) -> Option<SinkBuilder> {
    if let Some(name) = name {
        BACKENDS
            .iter()
            .find(|backend| name == backend.0)
            .map(|backend| backend.1)
    } else {
        BACKENDS.first().map(|backend| backend.1)
    }
}
