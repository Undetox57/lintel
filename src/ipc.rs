use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::model::{ActiveSummary, HistoryEntry, StatusSnapshot};

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DndMode {
    Get,
    On,
    Off,
    Toggle,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "cmd", rename_all = "kebab-case")]
pub enum IpcRequest {
    Dismiss {
        id: Option<u32>,
    },
    DismissAll,
    Restore {
        #[serde(default)]
        id: Option<u32>,
    },
    Invoke {
        id: Option<u32>,
        action: Option<String>,
    },
    List,
    Dnd {
        mode: DndMode,
    },
    Status,
    Subscribe,
    History {
        limit: Option<usize>,
    },
    ClearHistory,
    RemoveHistory {
        id: u32,
    },
    Reload,
    Quit,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "lowercase")]
pub enum IpcResponse {
    Ok {
        #[serde(skip_serializing_if = "Option::is_none")]
        message: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        snapshot: Option<StatusSnapshot>,
        #[serde(skip_serializing_if = "Option::is_none")]
        history: Option<Vec<HistoryEntry>>,
        #[serde(skip_serializing_if = "Option::is_none")]
        active_list: Option<Vec<ActiveSummary>>,
    },
    Err {
        error: String,
    },
}

pub fn socket_path() -> PathBuf {
    if let Ok(dir) = env::var("XDG_RUNTIME_DIR")
        && !dir.is_empty()
    {
        PathBuf::from(dir).join("lintel.sock")
    } else {
        PathBuf::from("/tmp/lintel.sock")
    }
}

pub fn bind_listener() -> Result<UnixListener, String> {
    let path = socket_path();
    if path.exists() {
        if UnixStream::connect(&path).is_ok() {
            return Err(format!(
                "lintel zaten çalışıyor (soket aktif: {})",
                path.display()
            ));
        }
        let _ = fs::remove_file(&path);
    }

    let listener = UnixListener::bind(&path)
        .map_err(|e| format!("IPC soketi oluşturulamadı ({}): {e}", path.display()))?;
    listener
        .set_nonblocking(true)
        .map_err(|e| format!("IPC soketi non-blocking yapılamadı: {e}"))?;
    Ok(listener)
}

pub fn cleanup_socket() {
    let path = socket_path();
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

pub fn send_request(req: &IpcRequest) -> Result<IpcResponse, String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| format!("lintel servisine bağlanılamadı ({}): {e}", path.display()))?;
    let timeout = Some(Duration::from_secs(2));
    let _ = stream.set_read_timeout(timeout);
    let _ = stream.set_write_timeout(timeout);

    let mut payload =
        serde_json::to_string(req).map_err(|e| format!("JSON oluşturulamadı: {e}"))?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .map_err(|e| format!("IPC isteği gönderilemedi: {e}"))?;

    let mut reader = BufReader::new(stream);
    let mut line = String::new();
    reader
        .read_line(&mut line)
        .map_err(|e| format!("IPC yanıtı okunamadı: {e}"))?;

    serde_json::from_str(&line).map_err(|e| format!("Geçersiz IPC yanıtı: {e}"))
}

pub fn subscribe_stream() -> Result<(), String> {
    let path = socket_path();
    let mut stream = UnixStream::connect(&path)
        .map_err(|e| format!("lintel servisine bağlanılamadı ({}): {e}", path.display()))?;

    let mut payload = serde_json::to_string(&IpcRequest::Subscribe)
        .map_err(|e| format!("JSON oluşturulamadı: {e}"))?;
    payload.push('\n');
    stream
        .write_all(payload.as_bytes())
        .map_err(|e| format!("Abonelik isteği gönderilemedi: {e}"))?;

    let reader = BufReader::new(stream);
    let stdout = io::stdout();
    let mut out = stdout.lock();

    for line_res in reader.lines() {
        let line = line_res.map_err(|e| format!("Akış okuma hatası: {e}"))?;
        if line.is_empty() {
            continue;
        }
        if writeln!(out, "{line}").is_err() || out.flush().is_err() {
            break;
        }
    }
    Ok(())
}
