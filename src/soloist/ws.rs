//! Cliente del WebSocket local de Soloist (`127.0.0.1`, sin autenticación): órdenes de
//! reproducción y los avisos de su estado.

use std::net::TcpStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{mpsc, Arc};
use std::time::Duration;

use serde_json::{json, Value};

/// Para mandar órdenes; el hilo lector vive mientras haya conexión.
#[derive(Clone)]
pub struct Ws {
    tx: mpsc::Sender<String>,
    alive: Arc<AtomicBool>,
}

impl Ws {
    /// Conecta y lanza el hilo que lee los avisos. `on_msg` recibe cada aviso (JSON) y `on_close`,
    /// el cierre (Soloist se paró o cortó la conexión).
    pub fn connect(
        port: u16,
        on_msg: impl Fn(Value) + Send + 'static,
        on_close: impl FnOnce() + Send + 'static,
    ) -> Result<Self, String> {
        let stream = TcpStream::connect_timeout(&([127, 0, 0, 1], port).into(), Duration::from_secs(3)).map_err(|e| e.to_string())?;
        let _ = stream.set_nodelay(true);
        let (mut ws, _) = tungstenite::client::client(format!("ws://127.0.0.1:{port}/"), stream).map_err(|e| e.to_string())?;
        // Con un plazo corto de lectura, el mismo hilo lee y escribe por turnos.
        let _ = ws.get_ref().set_read_timeout(Some(Duration::from_millis(40)));
        let (tx, rx) = mpsc::channel::<String>();
        let alive = Arc::new(AtomicBool::new(true));
        let flag = alive.clone();
        std::thread::Builder::new()
            .name("soloist-ws".into())
            .spawn(move || {
                'run: loop {
                    loop {
                        match rx.try_recv() {
                            Ok(text) => {
                                if ws.send(tungstenite::Message::text(text)).is_err() {
                                    break 'run;
                                }
                            }
                            Err(mpsc::TryRecvError::Empty) => break,
                            // Nadie puede mandar más órdenes: se cierra.
                            Err(mpsc::TryRecvError::Disconnected) => {
                                let _ = ws.close(None);
                                break 'run;
                            }
                        }
                    }
                    match ws.read() {
                        Ok(tungstenite::Message::Text(t)) => {
                            if let Ok(v) = serde_json::from_str::<Value>(t.as_str()) {
                                on_msg(v);
                            }
                        }
                        Ok(tungstenite::Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(tungstenite::Error::Io(e))
                            if matches!(e.kind(), std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut) => {}
                        Err(_) => break,
                    }
                }
                flag.store(false, Ordering::Relaxed);
                on_close();
            })
            .map_err(|e| e.to_string())?;
        Ok(Self { tx, alive })
    }

    pub fn alive(&self) -> bool {
        self.alive.load(Ordering::Relaxed)
    }

    /// Manda una orden (`{"type":"command","command":…}` más sus campos).
    pub fn cmd(&self, name: &str, fields: Value) -> bool {
        let mut v = json!({"type": "command", "command": name});
        if let (Some(m), Value::Object(extra)) = (v.as_object_mut(), fields) {
            m.extend(extra);
        }
        self.tx.send(v.to_string()).is_ok()
    }
}
