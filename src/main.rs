mod config;
mod dbus;
mod icons;
mod ipc;
mod model;
mod render;
mod wayland;

use std::env;
use std::process::ExitCode;

use crate::config::Config;
use crate::ipc::{DndMode, IpcRequest, IpcResponse, send_request, subscribe_stream};

fn print_help() {
    println!(
        "lintel {} - Hafif Wayland bildirim yöneticisi

KULLANIM:
    lintel [KOMUT]

KOMUTLAR:
    daemon                        Bildirim servisini başlatır (varsayılan)
    dismiss [ID]                  En üstteki veya belirtilen ID'li bildirimi kapatır
    dismiss-all                   Ekrandaki tüm bildirimleri kapatır
    restore [ID]                  Son veya belirtilen ID'li bildirimi geçmişten geri çağırır
    invoke [ID] [AKSIYON]         Aktif bildirimin aksiyonunu tetikler
    list [--json]                 Ekrandaki aktif bildirimleri listeler
    dnd [on|off|toggle]           Rahatsız Etme modunu sorgular veya değiştirir
    status [--json]               Aktif bildirim, geçmiş ve DND durumunu gösterir
    subscribe                     Durum değişimlerini canlı JSON satırları olarak akıtır
    history [--json] [--limit N] [--clear] [--remove ID]
                                  Son bildirim geçmişini listeler veya temizler
    reload                        ~/.config/lintel/config.toml dosyasını yeniden yükler
    init-config [--force]         Varsayılan soft-edge config.toml dosyasını oluşturur
    quit                          Çalışan lintel servisini temiz biçimde durdurur
    -h, --help                    Bu yardımı gösterir
    -V, --version                 Sürüm bilgisini gösterir",
        env!("CARGO_PKG_VERSION")
    );
}

fn run_ctl(req: IpcRequest, json_mode: bool) -> ExitCode {
    match send_request(&req) {
        Ok(IpcResponse::Ok {
            message,
            snapshot,
            history,
            active_list,
        }) => {
            if json_mode {
                if let Some(items) = active_list {
                    if let Ok(text) = serde_json::to_string(&items) {
                        println!("{text}");
                    }
                } else if let Some(entries) = history {
                    if let Ok(text) = serde_json::to_string(&entries) {
                        println!("{text}");
                    }
                } else if let Some(snap) = snapshot
                    && let Ok(text) = serde_json::to_string(&snap)
                {
                    println!("{text}");
                }
                return ExitCode::SUCCESS;
            }

            if let Some(items) = active_list {
                if items.is_empty() {
                    println!("Ekranda aktif bildirim yok.");
                } else {
                    for item in items {
                        let app = if item.app_name.is_empty() {
                            "-"
                        } else {
                            &item.app_name
                        };
                        let badge = if item.count > 1 {
                            format!(" [×{}]", item.count)
                        } else {
                            String::new()
                        };
                        if item.body.is_empty() {
                            println!(
                                "[#{:<3}] ({:?}) {}: {}{}",
                                item.id, item.urgency, app, item.summary, badge
                            );
                        } else {
                            println!(
                                "[#{:<3}] ({:?}) {}: {} — {}{}",
                                item.id, item.urgency, app, item.summary, item.body, badge
                            );
                        }
                    }
                }
            } else if let Some(entries) = history {
                if entries.is_empty() {
                    println!("Bildirim geçmişi boş.");
                } else {
                    for entry in entries {
                        let app = if entry.app_name.is_empty() {
                            "-"
                        } else {
                            &entry.app_name
                        };
                        if entry.body.is_empty() {
                            println!(
                                "[#{:<3}] ({:?}) {}: {}",
                                entry.id, entry.urgency, app, entry.summary
                            );
                        } else {
                            println!(
                                "[#{:<3}] ({:?}) {}: {} — {}",
                                entry.id, entry.urgency, app, entry.summary, entry.body
                            );
                        }
                    }
                }
            } else if let Some(msg) = message {
                println!("{msg}");
            } else if let Some(snap) = snapshot {
                println!(
                    "aktif: {} | geçmiş: {} | dnd: {}",
                    snap.active,
                    snap.history,
                    if snap.dnd { "açık" } else { "kapalı" }
                );
            }
            ExitCode::SUCCESS
        }
        Ok(IpcResponse::Err { error }) => {
            eprintln!("Hata: {error}");
            ExitCode::FAILURE
        }
        Err(err) => {
            eprintln!("Hata: {err}");
            ExitCode::FAILURE
        }
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    if args.is_empty() || args[0] == "daemon" {
        let (cfg, mtime) = Config::load_or_default();
        return match wayland::run_daemon(cfg, mtime) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Hata: {err}");
                ExitCode::FAILURE
            }
        };
    }

    match args[0].as_str() {
        "-h" | "--help" => {
            print_help();
            ExitCode::SUCCESS
        }
        "-V" | "--version" => {
            println!("lintel {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "dismiss" => {
            let id = match args.get(1) {
                Some(raw) => match raw.parse::<u32>() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        eprintln!("Hata: Geçersiz bildirim ID'si: {raw}");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            run_ctl(IpcRequest::Dismiss { id }, false)
        }
        "dismiss-all" => run_ctl(IpcRequest::DismissAll, false),
        "restore" => {
            let id = match args.get(1) {
                Some(raw) => match raw.parse::<u32>() {
                    Ok(v) => Some(v),
                    Err(_) => {
                        eprintln!("Hata: Geçersiz bildirim ID'si: {raw}");
                        return ExitCode::FAILURE;
                    }
                },
                None => None,
            };
            run_ctl(IpcRequest::Restore { id }, false)
        }
        "invoke" => {
            let (id, action) = match (args.get(1), args.get(2)) {
                (None, _) => (None, None),
                (Some(first), None) => match first.parse::<u32>() {
                    Ok(parsed_id) => (Some(parsed_id), None),
                    Err(_) => (None, Some(first.clone())),
                },
                (Some(first), Some(second)) => match first.parse::<u32>() {
                    Ok(parsed_id) => (Some(parsed_id), Some(second.clone())),
                    Err(_) => {
                        eprintln!("Hata: İlk parametre geçerli bir ID olmalı: {first}");
                        return ExitCode::FAILURE;
                    }
                },
            };
            run_ctl(IpcRequest::Invoke { id, action }, false)
        }
        "list" => {
            let json_mode = args.iter().skip(1).any(|a| a == "--json");
            run_ctl(IpcRequest::List, json_mode)
        }
        "dnd" => {
            let mode = match args.get(1).map(String::as_str) {
                None => DndMode::Get,
                Some("on") => DndMode::On,
                Some("off") => DndMode::Off,
                Some("toggle") => DndMode::Toggle,
                Some(other) => {
                    eprintln!("Hata: Geçersiz dnd parametresi: {other} (on|off|toggle kullanın)");
                    return ExitCode::FAILURE;
                }
            };
            run_ctl(IpcRequest::Dnd { mode }, false)
        }
        "status" => {
            let json_mode = args.iter().skip(1).any(|a| a == "--json");
            run_ctl(IpcRequest::Status, json_mode)
        }
        "subscribe" => match subscribe_stream() {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("Hata: {err}");
                ExitCode::FAILURE
            }
        },
        "history" => {
            let mut json_mode = false;
            let mut clear_mode = false;
            let mut remove_id = None;
            let mut limit = None;
            let mut i = 1;
            while i < args.len() {
                match args[i].as_str() {
                    "--json" => json_mode = true,
                    "--clear" => clear_mode = true,
                    "--remove" => {
                        if let Some(val) = args.get(i + 1) {
                            match val.parse::<u32>() {
                                Ok(id) => remove_id = Some(id),
                                Err(_) => {
                                    eprintln!("Hata: Geçersiz --remove ID'si: {val}");
                                    return ExitCode::FAILURE;
                                }
                            }
                            i += 1;
                        } else {
                            eprintln!("Hata: --remove bir ID bekliyor");
                            return ExitCode::FAILURE;
                        }
                    }
                    "--limit" => {
                        if let Some(val) = args.get(i + 1) {
                            match val.parse::<usize>() {
                                Ok(n) => limit = Some(n),
                                Err(_) => {
                                    eprintln!("Hata: Geçersiz --limit değeri: {val}");
                                    return ExitCode::FAILURE;
                                }
                            }
                            i += 1;
                        } else {
                            eprintln!("Hata: --limit bir sayı bekliyor");
                            return ExitCode::FAILURE;
                        }
                    }
                    other => {
                        eprintln!("Hata: Bilinmeyen parametre: {other}");
                        return ExitCode::FAILURE;
                    }
                }
                i += 1;
            }
            if let Some(id) = remove_id {
                run_ctl(IpcRequest::RemoveHistory { id }, json_mode)
            } else if clear_mode {
                run_ctl(IpcRequest::ClearHistory, json_mode)
            } else {
                run_ctl(IpcRequest::History { limit }, json_mode)
            }
        }
        "reload" => run_ctl(IpcRequest::Reload, false),
        "init-config" => {
            let force = args.iter().skip(1).any(|a| a == "--force");
            match Config::write_default_file(force) {
                Ok(path) => {
                    println!("Yapılandırma oluşturuldu: {}", path.display());
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("Hata: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        "quit" => run_ctl(IpcRequest::Quit, false),
        other => {
            eprintln!("Hata: Bilinmeyen komut: {other}\nYardım için: lintel --help");
            ExitCode::FAILURE
        }
    }
}
