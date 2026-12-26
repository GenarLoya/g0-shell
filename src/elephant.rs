//! Cliente de Elephant (el motor del launcher: apps, clipboard, calculadora, menús…).
//!
//! Habla con su socket ($XDG_RUNTIME_DIR/elephant/elephant.sock) en JSON, con el mismo
//! marco que usa Walker: [tipo: u8][formato: u8 = 1 JSON][longitud: u32 BE][carga].
//! Respuestas: [tipo: u8][longitud: u32 BE][carga]; tipo 0/1 = resultado, 254 = sin
//! resultados, 255 = fin de la consulta, 2 = activación terminada.
//!
//! Cada consulta va por su propia conexión: así el "fin" no se confunde con el de una
//! consulta anterior, y una consulta vieja se abandona cerrando su conexión.

use serde::{Deserialize, Serialize};
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
};

const QUERY: u8 = 0;
const ACTIVATE: u8 = 1;
const JSON: u8 = 1;

const ITEM: u8 = 0;
const ASYNC_ITEM: u8 = 1;
const ACTIVATION_DONE: u8 = 2;
const NO_RESULTS: u8 = 254;
const DONE: u8 = 255;

#[derive(Deserialize, Clone, Debug, Default)]
pub struct Fuzzy {
    #[serde(default)]
    pub field: String,
    #[serde(default)]
    pub positions: Vec<i32>,
}

/// Un resultado (QueryResponse.Item de elephant).
#[derive(Deserialize, Clone, Debug, Default)]
pub struct Item {
    #[serde(default)]
    pub identifier: String,
    #[serde(default)]
    pub text: String,
    #[serde(default)]
    pub subtext: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub provider: String,
    #[serde(default)]
    pub fuzzyinfo: Option<Fuzzy>,
    #[serde(default)]
    pub preview: String,
    #[serde(default)]
    pub preview_type: String,
    #[serde(default)]
    pub state: Vec<String>,
    #[serde(default)]
    pub actions: Vec<String>,
    /// Ruta del icono ya resuelta (en el hilo de la consulta: busca en disco). None si el
    /// icono es un glifo (los menús usan Nerd Font) o no se encuentra.
    #[serde(skip)]
    pub icon_path: Option<PathBuf>,
}

impl Item {
    /// Icono de texto (un glifo de Nerd Font, como en los menús TOML).
    pub fn glyph(&self) -> Option<&str> {
        let mut chars = self.icon.chars();
        match (chars.next(), chars.next()) {
            (Some(c), None) if !c.is_ascii() => Some(&self.icon),
            _ => None,
        }
    }
}

#[derive(Deserialize)]
struct Response {
    #[serde(default)]
    item: Option<Item>,
}

#[derive(Serialize)]
struct QueryRequest<'a> {
    providers: &'a [String],
    query: &'a str,
    maxresults: i32,
    exactsearch: bool,
}

#[derive(Serialize)]
struct ActivateRequest<'a> {
    provider: &'a str,
    identifier: &'a str,
    action: &'a str,
    query: &'a str,
    arguments: &'a str,
    single: bool,
}

pub enum Event {
    Item(Item),
    Done,
}

fn socket() -> PathBuf {
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(PathBuf::from).unwrap_or_else(|| "/tmp".into());
    dir.join("elephant/elephant.sock")
}

fn send(conn: &mut UnixStream, kind: u8, body: &impl Serialize) -> std::io::Result<()> {
    let payload = serde_json::to_vec(body)?;
    let mut frame = Vec::with_capacity(payload.len() + 6);
    frame.extend([kind, JSON]);
    frame.extend((payload.len() as u32).to_be_bytes());
    frame.extend(payload);
    conn.write_all(&frame)
}

fn recv(conn: &mut UnixStream) -> std::io::Result<(u8, Vec<u8>)> {
    let mut head = [0u8; 5];
    conn.read_exact(&mut head)?;
    let len = u32::from_be_bytes([head[1], head[2], head[3], head[4]]) as usize;
    let mut payload = vec![0u8; len];
    conn.read_exact(&mut payload)?;
    Ok((head[0], payload))
}

/// Consulta en un hilo aparte; los resultados llegan por `tx` según elephant los manda,
/// y al final un `Done` (también si falla la conexión: la interfaz no se queda esperando).
pub fn query(providers: Vec<String>, text: String, max: i32, tx: futures::channel::mpsc::UnboundedSender<Event>) {
    std::thread::spawn(move || {
        let run = || -> std::io::Result<()> {
            let mut conn = UnixStream::connect(socket())?;
            let req = QueryRequest { providers: &providers, query: &text, maxresults: max, exactsearch: false };
            send(&mut conn, QUERY, &req)?;
            loop {
                let (kind, payload) = recv(&mut conn)?;
                match kind {
                    ITEM | ASYNC_ITEM => {
                        if let Ok(Response { item: Some(mut item) }) = serde_json::from_slice::<Response>(&payload) {
                            if item.glyph().is_none() {
                                item.icon_path = crate::icons::lookup(&item.icon);
                            }
                            // La interfaz cerró el canal: consulta abandonada.
                            if tx.unbounded_send(Event::Item(item)).is_err() {
                                return Ok(());
                            }
                        }
                    }
                    NO_RESULTS => {}
                    DONE => return Ok(()),
                    _ => {}
                }
            }
        };
        if let Err(e) = run() {
            log::warn!("elephant: {e}");
        }
        let _ = tx.unbounded_send(Event::Done);
    });
}

/// Ejecuta una acción sobre un resultado y espera a que elephant termine (bloquea:
/// llamar desde un hilo).
pub fn activate(item: &Item, action: &str, query: &str) -> std::io::Result<()> {
    let mut conn = UnixStream::connect(socket())?;
    let req = ActivateRequest {
        provider: &item.provider,
        identifier: &item.identifier,
        action,
        query,
        arguments: "",
        single: false,
    };
    send(&mut conn, ACTIVATE, &req)?;
    // Algunos proveedores no responden nada si la acción no aplica: no esperar siempre.
    conn.set_read_timeout(Some(std::time::Duration::from_secs(10)))?;
    loop {
        let (kind, _) = recv(&mut conn)?;
        if kind == ACTIVATION_DONE {
            return Ok(());
        }
    }
}
