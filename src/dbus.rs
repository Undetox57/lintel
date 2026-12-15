use std::collections::HashMap;
use std::sync::mpsc;
use std::thread;

use smithay_client_toolkit::reexports::calloop::channel::Sender as CalloopSender;
use zbus::interface;
use zbus::object_server::SignalEmitter;
use zbus::zvariant::{OwnedValue, Value};

use crate::model::{ImageData, IncomingNotification, Urgency};

pub enum AppEvent {
    Notify {
        req: Box<IncomingNotification>,
        reply: async_channel::Sender<u32>,
    },
    CloseByDbus(u32),
}

#[derive(Debug, Clone)]
pub enum DbusSignal {
    Closed { id: u32, reason: u32 },
    ActionInvoked { id: u32, action_key: String },
}

struct NotificationsServer {
    event_tx: CalloopSender<AppEvent>,
}

fn parse_urgency(hints: &HashMap<String, OwnedValue>) -> Urgency {
    let Some(val) = hints.get("urgency") else {
        return Urgency::Normal;
    };
    let byte = match &**val {
        Value::U8(v) => *v,
        Value::U32(v) => (*v).min(2) as u8,
        Value::I32(v) => (*v).clamp(0, 2) as u8,
        _ => 1,
    };
    Urgency::from_byte(byte)
}

fn parse_progress(hints: &HashMap<String, OwnedValue>) -> Option<u8> {
    let val = hints.get("value")?;
    let num = match &**val {
        Value::I32(v) => *v,
        Value::U32(v) => *v as i32,
        Value::I64(v) => *v as i32,
        Value::U64(v) => *v as i32,
        Value::U8(v) => i32::from(*v),
        Value::F64(v) => v.round() as i32,
        _ => return None,
    };
    Some(num.clamp(0, 100) as u8)
}

fn parse_sync_tag(hints: &HashMap<String, OwnedValue>) -> Option<String> {
    let val = hints
        .get("x-canonical-private-synchronous")
        .or_else(|| hints.get("synchronous"))?;
    match &**val {
        Value::Str(s) if !s.is_empty() => Some(s.as_str().to_string()),
        _ => None,
    }
}

fn parse_image_path(hints: &HashMap<String, OwnedValue>) -> Option<String> {
    let val = hints
        .get("image-path")
        .or_else(|| hints.get("image_path"))?;
    match &**val {
        Value::Str(s) if !s.is_empty() => Some(s.as_str().to_string()),
        _ => None,
    }
}

fn extract_i32(val: &Value<'_>) -> Option<i32> {
    match val {
        Value::I32(v) => Some(*v),
        Value::U32(v) => i32::try_from(*v).ok(),
        _ => None,
    }
}

fn parse_image_data_value(val: &OwnedValue) -> Option<ImageData> {
    let Value::Structure(s) = &**val else {
        return None;
    };
    let fields = s.fields();
    if fields.len() != 7 {
        return None;
    }
    let width = extract_i32(&fields[0])?;
    let height = extract_i32(&fields[1])?;
    let rowstride = extract_i32(&fields[2])?;
    let Value::Bool(has_alpha) = &fields[3] else {
        return None;
    };
    let bits_per_sample = extract_i32(&fields[4])?;
    let channels = extract_i32(&fields[5])?;
    let Value::Array(arr) = &fields[6] else {
        return None;
    };

    let mut data = Vec::with_capacity(arr.len());
    for item in arr.iter() {
        if let Value::U8(b) = item {
            data.push(*b);
        } else {
            return None;
        }
    }

    Some(ImageData {
        width,
        height,
        rowstride,
        has_alpha: *has_alpha,
        bits_per_sample,
        channels,
        data,
    })
}

fn parse_image_data(hints: &HashMap<String, OwnedValue>) -> Option<ImageData> {
    let val = hints
        .get("image-data")
        .or_else(|| hints.get("image_data"))
        .or_else(|| hints.get("icon_data"))?;
    parse_image_data_value(val)
}

fn parse_transient(hints: &HashMap<String, OwnedValue>) -> bool {
    hints
        .get("transient")
        .is_some_and(|v| matches!(&**v, Value::Bool(true)))
}

fn parse_actions(raw: Vec<String>) -> Vec<(String, String)> {
    let mut pairs = Vec::with_capacity(raw.len() / 2);
    let mut iter = raw.into_iter();
    while let (Some(key), Some(label)) = (iter.next(), iter.next()) {
        pairs.push((key, label));
    }
    pairs
}

#[interface(name = "org.freedesktop.Notifications")]
impl NotificationsServer {
    fn get_capabilities(&self) -> Vec<String> {
        vec![
            "body".to_string(),
            "body-markup".to_string(),
            "actions".to_string(),
            "persistence".to_string(),
            "icon-static".to_string(),
        ]
    }

    fn get_server_information(&self) -> (String, String, String, String) {
        (
            "lintel".to_string(),
            "Undetox57".to_string(),
            env!("CARGO_PKG_VERSION").to_string(),
            "1.2".to_string(),
        )
    }

    #[allow(clippy::too_many_arguments)]
    async fn notify(
        &self,
        app_name: String,
        replaces_id: u32,
        app_icon: String,
        summary: String,
        body: String,
        actions: Vec<String>,
        hints: HashMap<String, OwnedValue>,
        expire_timeout: i32,
    ) -> zbus::fdo::Result<u32> {
        let req = IncomingNotification {
            app_name,
            replaces_id,
            app_icon,
            image_path: parse_image_path(&hints),
            summary,
            body,
            actions: parse_actions(actions),
            urgency: parse_urgency(&hints),
            progress: parse_progress(&hints),
            sync_tag: parse_sync_tag(&hints),
            transient: parse_transient(&hints),
            expire_timeout,
            image_data: parse_image_data(&hints),
        };

        let (reply_tx, reply_rx) = async_channel::bounded(1);
        self.event_tx
            .send(AppEvent::Notify {
                req: Box::new(req),
                reply: reply_tx,
            })
            .map_err(|_| zbus::fdo::Error::Failed("Ana döngü kanalı kapandı".to_string()))?;

        reply_rx
            .recv()
            .await
            .map_err(|_| zbus::fdo::Error::Failed("Bildirim yanıtı alınamadı".to_string()))
    }

    fn close_notification(&self, id: u32) -> zbus::fdo::Result<()> {
        let _ = self.event_tx.send(AppEvent::CloseByDbus(id));
        Ok(())
    }

    #[zbus(signal)]
    async fn notification_closed(
        emitter: &SignalEmitter<'_>,
        id: u32,
        reason: u32,
    ) -> zbus::Result<()>;

    #[zbus(signal)]
    async fn action_invoked(
        emitter: &SignalEmitter<'_>,
        id: u32,
        action_key: &str,
    ) -> zbus::Result<()>;
}

pub fn spawn_dbus_thread(
    event_tx: CalloopSender<AppEvent>,
    sig_rx: async_channel::Receiver<DbusSignal>,
) -> Result<(), String> {
    let (ready_tx, ready_rx) = mpsc::sync_channel::<Result<(), String>>(1);

    thread::Builder::new()
        .name("lintel-dbus".to_string())
        .spawn(move || {
            futures_lite::future::block_on(async move {
                let server = NotificationsServer { event_tx };
                let conn = match zbus::connection::Builder::session() {
                    Ok(builder) => match builder.name("org.freedesktop.Notifications") {
                        Ok(named) => match named.serve_at("/org/freedesktop/Notifications", server)
                        {
                            Ok(served) => served.build().await,
                            Err(e) => Err(e),
                        },
                        Err(e) => Err(e),
                    },
                    Err(e) => Err(e),
                };

                let conn = match conn {
                    Ok(c) => {
                        let _ = ready_tx.send(Ok(()));
                        c
                    }
                    Err(e) => {
                        let _ = ready_tx.send(Err(format!(
                            "org.freedesktop.Notifications D-Bus adı alınamadı (mako veya başka bir servis çalışıyor olabilir): {e}"
                        )));
                        return;
                    }
                };

                while let Ok(signal) = sig_rx.recv().await {
                    if let Ok(iface_ref) = conn
                        .object_server()
                        .interface::<_, NotificationsServer>("/org/freedesktop/Notifications")
                        .await
                    {
                        let emitter = iface_ref.signal_emitter();
                        match signal {
                            DbusSignal::Closed { id, reason } => {
                                let _ = NotificationsServer::notification_closed(
                                    emitter, id, reason,
                                )
                                .await;
                            }
                            DbusSignal::ActionInvoked { id, action_key } => {
                                let _ = NotificationsServer::action_invoked(
                                    emitter,
                                    id,
                                    &action_key,
                                )
                                .await;
                            }
                        }
                    }
                }
            });
        })
        .map_err(|e| format!("D-Bus iş parçacığı başlatılamadı: {e}"))?;

    ready_rx
        .recv()
        .map_err(|_| "D-Bus başlatma durumu alınamadı".to_string())?
}
