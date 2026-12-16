use std::io::{BufRead, BufReader, Write};
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant, SystemTime};

use resvg::tiny_skia::Pixmap;
use smithay_client_toolkit::compositor::{CompositorHandler, CompositorState};
use smithay_client_toolkit::output::{OutputHandler, OutputState};
use smithay_client_toolkit::reexports::calloop::channel::{self, Event as ChannelEvent};
use smithay_client_toolkit::reexports::calloop::generic::Generic;
use smithay_client_toolkit::reexports::calloop::timer::{TimeoutAction, Timer};
use smithay_client_toolkit::reexports::calloop::{
    EventLoop, Interest, LoopHandle, LoopSignal, Mode, PostAction, RegistrationToken,
};
use smithay_client_toolkit::reexports::calloop_wayland_source::WaylandSource;
use smithay_client_toolkit::reexports::client::globals::registry_queue_init;
use smithay_client_toolkit::reexports::client::protocol::{
    wl_output, wl_pointer, wl_seat, wl_shm, wl_surface,
};
use smithay_client_toolkit::reexports::client::{Connection, QueueHandle};
use smithay_client_toolkit::registry::{ProvidesRegistryState, RegistryState};
use smithay_client_toolkit::seat::pointer::{
    BTN_LEFT, BTN_MIDDLE, BTN_RIGHT, PointerEvent, PointerEventKind, PointerHandler,
};
use smithay_client_toolkit::seat::{Capability, SeatHandler, SeatState};
use smithay_client_toolkit::shell::WaylandSurface;
use smithay_client_toolkit::shell::wlr_layer::{
    Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface,
    LayerSurfaceConfigure,
};
use smithay_client_toolkit::shm::slot::SlotPool;
use smithay_client_toolkit::shm::{Shm, ShmHandler};
use smithay_client_toolkit::{
    delegate_compositor, delegate_layer, delegate_output, delegate_pointer, delegate_registry,
    delegate_seat, delegate_shm, registry_handlers,
};

use crate::config::{AnchorPos, Config};
use crate::dbus::{AppEvent, DbusSignal, spawn_dbus_thread};
use crate::ipc::{DndMode, IpcRequest, IpcResponse, bind_listener, cleanup_socket};
use crate::model::{NotificationStore, StatusSnapshot};
use crate::render::{CardRect, Renderer};

struct SurfaceState {
    layer: LayerSurface,
    pool: SlotPool,
    logical_width: u32,
    logical_height: u32,
    scale: i32,
    configured: bool,
    card_rects: Vec<CardRect>,
}

struct AppState {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    compositor_state: CompositorState,
    shm: Shm,
    layer_shell: LayerShell,
    qh: QueueHandle<Self>,
    conn: Connection,
    loop_handle: LoopHandle<'static, Self>,
    loop_signal: LoopSignal,
    pointer: Option<wl_pointer::WlPointer>,
    surface: Option<SurfaceState>,
    store: NotificationStore,
    renderer: Renderer,
    config: Config,
    config_mtime: Option<SystemTime>,
    dbus_sig_tx: async_channel::Sender<DbusSignal>,
    timer_token: Option<RegistrationToken>,
    hovered: bool,
    hovered_action: Option<(u32, String)>,
    pointer_pos: (f64, f64),
    subscribers: Vec<UnixStream>,
    last_broadcast: Option<StatusSnapshot>,
}

fn apply_anchor(layer: &LayerSurface, anchor: AnchorPos, margin: i32) {
    match anchor {
        AnchorPos::TopRight => {
            layer.set_anchor(Anchor::TOP | Anchor::RIGHT);
            layer.set_margin(margin, margin, 0, 0);
        }
        AnchorPos::TopLeft => {
            layer.set_anchor(Anchor::TOP | Anchor::LEFT);
            layer.set_margin(margin, 0, 0, margin);
        }
        AnchorPos::TopCenter => {
            layer.set_anchor(Anchor::TOP);
            layer.set_margin(margin, 0, 0, 0);
        }
        AnchorPos::BottomRight => {
            layer.set_anchor(Anchor::BOTTOM | Anchor::RIGHT);
            layer.set_margin(0, margin, margin, 0);
        }
        AnchorPos::BottomLeft => {
            layer.set_anchor(Anchor::BOTTOM | Anchor::LEFT);
            layer.set_margin(0, 0, margin, margin);
        }
        AnchorPos::BottomCenter => {
            layer.set_anchor(Anchor::BOTTOM);
            layer.set_margin(0, 0, margin, 0);
        }
    }
}

impl AppState {
    fn emit_closed(&self, id: u32, reason: u32) {
        let _ = self.dbus_sig_tx.try_send(DbusSignal::Closed { id, reason });
    }

    fn emit_action(&self, id: u32, action_key: &str) {
        let _ = self.dbus_sig_tx.try_send(DbusSignal::ActionInvoked {
            id,
            action_key: action_key.to_string(),
        });
    }

    fn broadcast_status(&mut self) {
        let snapshot = self.store.status();
        if self.last_broadcast.as_ref() == Some(&snapshot) {
            return;
        }
        self.last_broadcast = Some(snapshot.clone());

        if self.subscribers.is_empty() {
            return;
        }
        let Ok(mut payload) = serde_json::to_string(&snapshot) else {
            return;
        };
        payload.push('\n');
        let bytes = payload.as_bytes();
        self.subscribers
            .retain_mut(|stream| stream.write_all(bytes).is_ok());
    }

    fn add_subscriber(&mut self, mut stream: UnixStream) {
        let snapshot = self.store.status();
        if let Ok(mut payload) = serde_json::to_string(&snapshot) {
            payload.push('\n');
            if stream.write_all(payload.as_bytes()).is_ok() {
                let _ = stream.set_nonblocking(true);
                self.subscribers.push(stream);
            }
        }
    }

    fn reload_config(&mut self, force: bool) -> Result<bool, String> {
        let current_mtime = Config::current_mtime();
        if !force && current_mtime == self.config_mtime {
            return Ok(false);
        }

        let (new_cfg, mtime) = Config::try_reload()?;
        let theme_changed = new_cfg.icon_theme != self.config.icon_theme;
        let layout_changed =
            new_cfg.margin != self.config.margin || new_cfg.anchor != self.config.anchor;

        self.config = new_cfg;
        self.config_mtime = mtime;
        self.store.set_history_limit(self.config.history_limit);
        let persist = self
            .config
            .persist_history
            .then(Config::history_path)
            .flatten();
        self.store.set_persist_path(persist);
        if theme_changed {
            self.renderer.clear_icon_cache();
        }
        if layout_changed && let Some(s) = &self.surface {
            apply_anchor(&s.layer, self.config.anchor, self.config.margin);
        }
        Ok(true)
    }

    fn destroy_surface(&mut self) {
        if self.surface.take().is_some() {
            self.hovered = false;
            self.hovered_action = None;
            let _ = self.conn.flush();
        }
    }

    fn cancel_timer(&mut self) {
        if let Some(token) = self.timer_token.take() {
            self.loop_handle.remove(token);
        }
    }

    fn reschedule_timer(&mut self) {
        self.cancel_timer();
        if self.hovered {
            return;
        }
        let now = Instant::now();
        if let Some(wait) = self.store.next_deadline(now) {
            let timer = Timer::from_duration(wait);
            if let Ok(token) = self
                .loop_handle
                .insert_source(timer, |_, _, state: &mut Self| {
                    state.timer_token = None;
                    state.on_timer_fired();
                    TimeoutAction::Drop
                })
            {
                self.timer_token = Some(token);
            }
        }
    }

    fn on_timer_fired(&mut self) {
        let expired = self.store.expire_due(Instant::now());
        for id in expired {
            self.emit_closed(id, 1);
        }
        self.sync_ui();
        self.reschedule_timer();
        self.broadcast_status();
    }

    fn hit_test_action(&self, x: f32, y: f32) -> Option<(u32, String)> {
        let surface = self.surface.as_ref()?;
        for card in &surface.card_rects {
            if y >= card.y_start && y <= card.y_end {
                for act in &card.actions {
                    if x >= act.x_start && x <= act.x_end && y >= act.y_start && y <= act.y_end {
                        return Some((card.id, act.key.clone()));
                    }
                }
            }
        }
        None
    }

    fn hit_test_card(&self, y: f32) -> Option<u32> {
        self.surface.as_ref().and_then(|s| {
            s.card_rects
                .iter()
                .find(|r| y >= r.y_start && y <= r.y_end)
                .map(|r| r.id)
        })
    }

    fn sync_ui(&mut self) {
        if self.store.active().is_empty() {
            self.destroy_surface();
            return;
        }

        let scale = self.surface.as_ref().map_or(1, |s| s.scale);
        let hovered_ref = self
            .hovered_action
            .as_ref()
            .map(|(id, key)| (*id, key.as_str()));

        let Some(rendered) =
            self.renderer
                .render_stack(self.store.active(), &self.config, scale, hovered_ref)
        else {
            self.destroy_surface();
            return;
        };

        if self.surface.is_none() {
            let wl_surface = self.compositor_state.create_surface(&self.qh);
            let layer = self.layer_shell.create_layer_surface(
                &self.qh,
                wl_surface,
                Layer::Top,
                Some("lintel"),
                None,
            );
            layer.set_keyboard_interactivity(KeyboardInteractivity::None);
            layer.set_exclusive_zone(0);
            apply_anchor(&layer, self.config.anchor, self.config.margin);
            layer.set_size(rendered.logical_width, rendered.logical_height);
            layer.commit();

            let initial_bytes =
                (rendered.logical_width as usize) * (rendered.logical_height as usize) * 4;
            let Ok(pool) = SlotPool::new(initial_bytes.max(320 * 128 * 4), &self.shm) else {
                return;
            };

            self.surface = Some(SurfaceState {
                layer,
                pool,
                logical_width: rendered.logical_width,
                logical_height: rendered.logical_height,
                scale: 1,
                configured: false,
                card_rects: rendered.cards,
            });
            let _ = self.conn.flush();
            return;
        }

        let Some(surface_state) = self.surface.as_mut() else {
            return;
        };

        let size_changed = surface_state.logical_width != rendered.logical_width
            || surface_state.logical_height != rendered.logical_height;
        surface_state.logical_width = rendered.logical_width;
        surface_state.logical_height = rendered.logical_height;
        surface_state.card_rects = rendered.cards;

        if size_changed {
            surface_state
                .layer
                .set_size(rendered.logical_width, rendered.logical_height);
        }

        if !surface_state.configured {
            surface_state.layer.commit();
            let _ = self.conn.flush();
            return;
        }

        Self::commit_pixmap(surface_state, &rendered.pixmap);
        let _ = self.conn.flush();
    }

    fn commit_pixmap(surface_state: &mut SurfaceState, pixmap: &Pixmap) {
        let phys_w = pixmap.width() as i32;
        let phys_h = pixmap.height() as i32;
        let stride = phys_w * 4;

        let Ok((buffer, canvas)) =
            surface_state
                .pool
                .create_buffer(phys_w, phys_h, stride, wl_shm::Format::Argb8888)
        else {
            return;
        };

        // tiny-skia (premultiplied RGBA) -> Wayland ARGB8888 (little-endian BGRA)
        let (src_px, _) = pixmap.data().as_chunks::<4>();
        let (dst_px, _) = canvas.as_chunks_mut::<4>();
        for (s, d) in src_px.iter().zip(dst_px.iter_mut()) {
            d[0] = s[2];
            d[1] = s[1];
            d[2] = s[0];
            d[3] = s[3];
        }

        let wl_surface = surface_state.layer.wl_surface();
        wl_surface.set_buffer_scale(surface_state.scale);
        if buffer.attach_to(wl_surface).is_ok() {
            wl_surface.damage_buffer(0, 0, phys_w, phys_h);
            wl_surface.commit();
        }
    }

    fn handle_app_event(&mut self, event: AppEvent) {
        match event {
            AppEvent::Notify { req, reply } => {
                let _ = self.reload_config(false);

                let (id, changed) =
                    self.store
                        .push(*req, &self.config, Instant::now(), self.hovered);
                let _ = reply.try_send(id);
                if changed {
                    self.sync_ui();
                    self.reschedule_timer();
                }
                self.broadcast_status();
            }
            AppEvent::CloseByDbus(id) => {
                if self.store.close_by_id(id) {
                    self.emit_closed(id, 3);
                    self.sync_ui();
                    self.reschedule_timer();
                    self.broadcast_status();
                }
            }
        }
    }

    fn ok_response(
        &self,
        message: Option<String>,
        history: Option<Vec<crate::model::HistoryEntry>>,
        active_list: Option<Vec<crate::model::ActiveSummary>>,
    ) -> IpcResponse {
        IpcResponse::Ok {
            message,
            snapshot: Some(self.store.status()),
            history,
            active_list,
        }
    }

    fn handle_ipc_request(&mut self, req: IpcRequest) -> IpcResponse {
        match req {
            IpcRequest::Dismiss { id } => {
                if let Some(closed_id) = self.store.dismiss(id) {
                    self.emit_closed(closed_id, 2);
                    self.sync_ui();
                    self.reschedule_timer();
                    self.broadcast_status();
                    self.ok_response(
                        Some(format!("Bildirim kapatıldı (id: {closed_id})")),
                        None,
                        None,
                    )
                } else {
                    self.ok_response(
                        Some("Kapatılacak aktif bildirim yok".to_string()),
                        None,
                        None,
                    )
                }
            }
            IpcRequest::DismissAll => {
                let ids = self.store.dismiss_all();
                let count = ids.len();
                for id in ids {
                    self.emit_closed(id, 2);
                }
                self.sync_ui();
                self.reschedule_timer();
                self.broadcast_status();
                self.ok_response(Some(format!("{count} bildirim kapatıldı")), None, None)
            }
            IpcRequest::Restore { id } => {
                if let Some(restored_id) =
                    self.store
                        .restore(id, &self.config, Instant::now(), self.hovered)
                {
                    self.sync_ui();
                    self.reschedule_timer();
                    self.broadcast_status();
                    self.ok_response(
                        Some(format!("Bildirim geri çağrıldı (id: {restored_id})")),
                        None,
                        None,
                    )
                } else {
                    self.ok_response(
                        Some("Geri çağrılacak geçmiş bildirimi yok".to_string()),
                        None,
                        None,
                    )
                }
            }
            IpcRequest::Invoke { id, action } => {
                if let Some((closed_id, key)) = self.store.invoke_action(id, action.as_deref()) {
                    self.emit_action(closed_id, &key);
                    self.emit_closed(closed_id, 2);
                    self.sync_ui();
                    self.reschedule_timer();
                    self.broadcast_status();
                    self.ok_response(
                        Some(format!("Aksiyon tetiklendi (id: {closed_id}, key: {key})")),
                        None,
                        None,
                    )
                } else {
                    IpcResponse::Err {
                        error: "Eşleşen aktif bildirim veya aksiyon bulunamadı".to_string(),
                    }
                }
            }
            IpcRequest::List => self.ok_response(None, None, Some(self.store.active_summaries())),
            IpcRequest::Dnd { mode } => {
                let state = match mode {
                    DndMode::Get => self.store.dnd(),
                    DndMode::On => {
                        self.store.set_dnd(true);
                        true
                    }
                    DndMode::Off => {
                        self.store.set_dnd(false);
                        false
                    }
                    DndMode::Toggle => self.store.toggle_dnd(),
                };
                self.broadcast_status();
                self.ok_response(
                    Some(if state { "on" } else { "off" }.to_string()),
                    None,
                    None,
                )
            }
            IpcRequest::Status | IpcRequest::Subscribe => self.ok_response(None, None, None),
            IpcRequest::History { limit } => {
                self.ok_response(None, Some(self.store.history(limit)), None)
            }
            IpcRequest::ClearHistory => {
                let cleared = self.store.clear_history();
                self.broadcast_status();
                self.ok_response(
                    Some(format!("{cleared} geçmiş kaydı temizlendi")),
                    None,
                    None,
                )
            }
            IpcRequest::RemoveHistory { id } => {
                if self.store.remove_history(id) {
                    self.broadcast_status();
                    self.ok_response(Some(format!("Geçmiş kaydı silindi (id: {id})")), None, None)
                } else {
                    IpcResponse::Err {
                        error: format!("Geçmişte id={id} bulunamadı"),
                    }
                }
            }
            IpcRequest::Reload => match self.reload_config(true) {
                Ok(_) => {
                    self.sync_ui();
                    self.ok_response(
                        Some("Yapılandırma yeniden yüklendi".to_string()),
                        None,
                        None,
                    )
                }
                Err(error) => IpcResponse::Err { error },
            },
            IpcRequest::Quit => {
                self.destroy_surface();
                self.loop_signal.stop();
                IpcResponse::Ok {
                    message: Some("lintel kapatılıyor".to_string()),
                    snapshot: None,
                    history: None,
                    active_list: None,
                }
            }
        }
    }
}

impl CompositorHandler for AppState {
    fn scale_factor_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        surface: &wl_surface::WlSurface,
        new_factor: i32,
    ) {
        let clamped = new_factor.max(1);
        let should_redraw = if let Some(s) = &mut self.surface
            && s.layer.wl_surface() == surface
            && s.scale != clamped
        {
            s.scale = clamped;
            true
        } else {
            false
        };
        if should_redraw {
            self.sync_ui();
        }
    }

    fn transform_changed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _new_transform: wl_output::Transform,
    ) {
    }

    fn frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _time: u32,
    ) {
    }

    fn surface_enter(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }

    fn surface_leave(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _surface: &wl_surface::WlSurface,
        _output: &wl_output::WlOutput,
    ) {
    }
}

impl OutputHandler for AppState {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }

    fn new_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn update_output(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }

    fn output_destroyed(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _output: wl_output::WlOutput,
    ) {
    }
}

impl LayerShellHandler for AppState {
    fn closed(&mut self, _conn: &Connection, _qh: &QueueHandle<Self>, _layer: &LayerSurface) {
        self.surface = None;
        self.hovered = false;
        self.hovered_action = None;
    }

    fn configure(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _layer: &LayerSurface,
        _configure: LayerSurfaceConfigure,
        _serial: u32,
    ) {
        if let Some(surface_state) = &mut self.surface {
            surface_state.configured = true;
        }
        self.sync_ui();
    }
}

impl SeatHandler for AppState {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }

    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}

    fn new_capability(
        &mut self,
        _conn: &Connection,
        qh: &QueueHandle<Self>,
        seat: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && self.pointer.is_none()
            && let Ok(pointer) = self.seat_state.get_pointer(qh, &seat)
        {
            self.pointer = Some(pointer);
        }
    }

    fn remove_capability(
        &mut self,
        _conn: &Connection,
        _: &QueueHandle<Self>,
        _: wl_seat::WlSeat,
        capability: Capability,
    ) {
        if capability == Capability::Pointer
            && let Some(pointer) = self.pointer.take()
        {
            pointer.release();
        }
    }

    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for AppState {
    fn pointer_frame(
        &mut self,
        _conn: &Connection,
        _qh: &QueueHandle<Self>,
        _pointer: &wl_pointer::WlPointer,
        events: &[PointerEvent],
    ) {
        for event in events {
            let is_our_surface = self
                .surface
                .as_ref()
                .is_some_and(|s| s.layer.wl_surface() == &event.surface);
            if !is_our_surface {
                continue;
            }

            match event.kind {
                PointerEventKind::Enter { .. } => {
                    self.pointer_pos = event.position;
                    if !self.hovered {
                        self.hovered = true;
                        self.store.pause_timers(Instant::now());
                        self.cancel_timer();
                    }
                    let next_act =
                        self.hit_test_action(self.pointer_pos.0 as f32, self.pointer_pos.1 as f32);
                    if next_act != self.hovered_action {
                        self.hovered_action = next_act;
                        self.sync_ui();
                    }
                }
                PointerEventKind::Motion { .. } => {
                    self.pointer_pos = event.position;
                    let next_act =
                        self.hit_test_action(self.pointer_pos.0 as f32, self.pointer_pos.1 as f32);
                    if next_act != self.hovered_action {
                        self.hovered_action = next_act;
                        self.sync_ui();
                    }
                }
                PointerEventKind::Leave { .. } => {
                    if self.hovered {
                        self.hovered = false;
                        self.store.resume_timers(Instant::now());
                        self.reschedule_timer();
                    }
                    if self.hovered_action.take().is_some() {
                        self.sync_ui();
                    }
                }
                PointerEventKind::Press { button, .. } => {
                    self.pointer_pos = event.position;
                    let x = self.pointer_pos.0 as f32;
                    let y = self.pointer_pos.1 as f32;

                    match button {
                        BTN_LEFT => {
                            if let Some((card_id, action_key)) = self.hit_test_action(x, y) {
                                if self.store.close_by_id(card_id) {
                                    self.hovered_action = None;
                                    self.emit_action(card_id, &action_key);
                                    self.emit_closed(card_id, 2);
                                    self.sync_ui();
                                    self.reschedule_timer();
                                    self.broadcast_status();
                                }
                            } else if let Some(card_id) = self.hit_test_card(y)
                                && let Some((closed_id, has_default)) =
                                    self.store.click_dismiss(card_id)
                            {
                                self.hovered_action = None;
                                if has_default {
                                    self.emit_action(closed_id, "default");
                                }
                                self.emit_closed(closed_id, 2);
                                self.sync_ui();
                                self.reschedule_timer();
                                self.broadcast_status();
                            }
                        }
                        BTN_MIDDLE => {
                            if let Some(card_id) = self.hit_test_card(y) {
                                if let Some((closed_id, key)) =
                                    self.store.invoke_action(Some(card_id), None)
                                {
                                    self.hovered_action = None;
                                    self.emit_action(closed_id, &key);
                                    self.emit_closed(closed_id, 2);
                                    self.sync_ui();
                                    self.reschedule_timer();
                                    self.broadcast_status();
                                } else if let Some((closed_id, _)) =
                                    self.store.click_dismiss(card_id)
                                {
                                    self.hovered_action = None;
                                    self.emit_closed(closed_id, 2);
                                    self.sync_ui();
                                    self.reschedule_timer();
                                    self.broadcast_status();
                                }
                            }
                        }
                        BTN_RIGHT => {
                            let ids = self.store.dismiss_all();
                            for id in ids {
                                self.emit_closed(id, 2);
                            }
                            self.hovered_action = None;
                            self.sync_ui();
                            self.reschedule_timer();
                            self.broadcast_status();
                        }
                        _ => {}
                    }
                }
                _ => {}
            }
        }
    }
}

impl ShmHandler for AppState {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

impl ProvidesRegistryState for AppState {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}

delegate_compositor!(AppState);
delegate_output!(AppState);
delegate_shm!(AppState);
delegate_seat!(AppState);
delegate_pointer!(AppState);
delegate_layer!(AppState);
delegate_registry!(AppState);

pub fn run_daemon(config: Config, config_mtime: Option<SystemTime>) -> Result<(), String> {
    let renderer = Renderer::new(&config.icon_theme)?;
    let listener = bind_listener()?;

    let conn = Connection::connect_to_env()
        .map_err(|e| format!("Wayland oturumuna bağlanılamadı: {e}"))?;
    let (globals, event_queue) = registry_queue_init::<AppState>(&conn)
        .map_err(|e| format!("Wayland registry başlatılamadı: {e}"))?;
    let qh = event_queue.handle();

    let compositor_state = CompositorState::bind(&globals, &qh)
        .map_err(|e| format!("wl_compositor bağlanamadı: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh)
        .map_err(|e| format!("wlr-layer-shell-v1 desteklenmiyor veya bağlanamadı: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm bağlanamadı: {e}"))?;

    let mut event_loop: EventLoop<AppState> =
        EventLoop::try_new().map_err(|e| format!("Olay döngüsü oluşturulamadı: {e}"))?;
    let loop_handle = event_loop.handle();
    let loop_signal = event_loop.get_signal();

    let (dbus_event_tx, dbus_event_rx) = channel::channel::<AppEvent>();
    let (dbus_sig_tx, dbus_sig_rx) = async_channel::unbounded::<DbusSignal>();

    if let Err(err) = spawn_dbus_thread(dbus_event_tx, dbus_sig_rx) {
        cleanup_socket();
        return Err(err);
    }

    WaylandSource::new(conn.clone(), event_queue)
        .insert(loop_handle.clone())
        .map_err(|e| format!("Wayland kaynağı eklenemedi: {e}"))?;

    loop_handle
        .insert_source(dbus_event_rx, |event, _, state: &mut AppState| {
            if let ChannelEvent::Msg(app_event) = event {
                state.handle_app_event(app_event);
            }
        })
        .map_err(|e| format!("D-Bus kanalı eklenemedi: {e}"))?;

    loop_handle
        .insert_source(
            Generic::new(listener, Interest::READ, Mode::Level),
            |_, listener, state: &mut AppState| {
                loop {
                    match listener.accept() {
                        Ok((mut stream, _)) => {
                            let _ = stream.set_nonblocking(false);
                            let io_timeout = Some(Duration::from_millis(200));
                            let _ = stream.set_read_timeout(io_timeout);
                            let _ = stream.set_write_timeout(io_timeout);

                            let mut line = String::new();
                            let parsed = {
                                let mut reader = BufReader::new(&stream);
                                match reader.read_line(&mut line) {
                                    Ok(0) => Err("Boş istek".to_string()),
                                    Ok(_) => serde_json::from_str::<IpcRequest>(&line)
                                        .map_err(|e| format!("Geçersiz istek: {e}")),
                                    Err(e) => Err(format!("Okuma hatası: {e}")),
                                }
                            };

                            match parsed {
                                Ok(IpcRequest::Subscribe) => {
                                    state.add_subscriber(stream);
                                }
                                Ok(req) => {
                                    let response = state.handle_ipc_request(req);
                                    if let Ok(mut raw) = serde_json::to_string(&response) {
                                        raw.push('\n');
                                        let _ = stream.write_all(raw.as_bytes());
                                    }
                                }
                                Err(error) => {
                                    let response = IpcResponse::Err { error };
                                    if let Ok(mut raw) = serde_json::to_string(&response) {
                                        raw.push('\n');
                                        let _ = stream.write_all(raw.as_bytes());
                                    }
                                }
                            }
                        }
                        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => break,
                        Err(_) => break,
                    }
                }
                Ok(PostAction::Continue)
            },
        )
        .map_err(|e| format!("IPC kaynağı eklenemedi: {e}"))?;

    let history_limit = config.history_limit;
    let persist_path = config.persist_history.then(Config::history_path).flatten();
    let mut state = AppState {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        compositor_state,
        shm,
        layer_shell,
        qh,
        conn,
        loop_handle,
        loop_signal,
        pointer: None,
        surface: None,
        store: NotificationStore::with_persistence(history_limit, persist_path),
        renderer,
        config,
        config_mtime,
        dbus_sig_tx,
        timer_token: None,
        hovered: false,
        hovered_action: None,
        pointer_pos: (0.0, 0.0),
        subscribers: Vec::new(),
        last_broadcast: None,
    };

    let run_result = event_loop
        .run(None, &mut state, |_| {})
        .map_err(|e| format!("Olay döngüsü hatası: {e}"));

    cleanup_socket();
    run_result
}
