//! Wayland <-> X11 XDND drag-and-drop bridge for XWayland windows (such as LocalSend).
//!
//! Smithay 0.7's `X11Wm` bridges `CLIPBOARD`/`PRIMARY` selections, but has no XDND client/server
//! forwarding (`XdndEnter`/`XdndPosition`/`XdndStatus`/`XdndDrop`/`XdndSelection`/`XdndFinished`).
//! This module pairs:
//! - A dedicated non-blocking `x11rb` X11 connection owning an unmapped XDND proxy window
//! - An internal non-blocking `wayland-client` connection holding a proxy `WlSurface` +
//!   `WlDataDevice` registered with the compositor
//!
//! During any active Wayland client drag (`wl_data_device.start_drag`), moving the pointer over
//! an `XdndAware` XWayland window negotiates XDND v5 over X11 while routing Smithay's `DnDGrab`
//! onto the internal proxy `WlSurface`, preserving full `wl_data_offer.receive` + `dnd_finished`
//! streaming directly from Chrome, NEON Files, Desktop icons, or Dynamic Island File Dock into
//! XWayland windows.

use std::{
    cell::RefCell,
    collections::HashMap,
    io::ErrorKind,
    os::unix::{
        io::{AsFd, BorrowedFd, FromRawFd, OwnedFd},
        net::UnixStream,
    },
    rc::Rc,
    sync::Arc,
};

use smithay::{
    reexports::calloop::{Interest, LoopHandle, Mode, PostAction, RegistrationToken, generic::Generic},
    utils::{Logical, Point},
};
use tracing::{debug, trace, warn};
use wayland_client::{
    Connection as WlConnection, Dispatch, EventQueue, QueueHandle,
    backend::ObjectId as WlObjectId,
    event_created_child,
    protocol::{
        wl_compositor::WlCompositor,
        wl_data_device::WlDataDevice,
        wl_data_device_manager::{DndAction, WlDataDeviceManager},
        wl_data_offer::WlDataOffer,
        wl_registry::WlRegistry,
        wl_seat::WlSeat,
        wl_surface::WlSurface,
    },
};
use x11rb::{
    connection::Connection as X11Connection,
    protocol::{
        Event as X11Event,
        xproto::{
            AtomEnum, CLIENT_MESSAGE_EVENT, ClientMessageData, ClientMessageEvent, ConnectionExt as _,
            CreateWindowAux, EventMask, MapState, PropMode, Property, SELECTION_NOTIFY_EVENT,
            SelectionNotifyEvent, SelectionRequestEvent, Window as X11Window, WindowClass,
        },
    },
    rust_connection::RustConnection,
    wrapper::ConnectionExt as _,
};

use crate::state::{NeonClientData, NeonState};

const XDND_VERSION: u32 = 5;
const INCR_CHUNK_SIZE: usize = 64 * 1024;

x11rb::atom_manager! {
    pub XdndAtoms: XdndAtomsCookie {
        XdndAware,
        XdndProxy,
        XdndEnter,
        XdndPosition,
        XdndStatus,
        XdndLeave,
        XdndDrop,
        XdndFinished,
        XdndSelection,
        XdndTypeList,
        XdndActionCopy,
        XdndActionMove,
        XdndActionLink,
        XdndActionAsk,
        TARGETS,
        TIMESTAMP,
        INCR,
        UTF8_STRING,
        TEXT,
        STRING,
    }
}

#[derive(Default)]
struct BridgeWaylandState {
    compositor: Option<WlCompositor>,
    seat: Option<WlSeat>,
    data_device_manager: Option<WlDataDeviceManager>,
    surface: Option<WlSurface>,
    data_device: Option<WlDataDevice>,
    current_offer: Option<WlDataOffer>,
    dropped_offer: Option<WlDataOffer>,
    offer_mimes: HashMap<WlObjectId, Vec<String>>,
    enter_serial: u32,
    pending_x11_accepted: Option<bool>,
    accepted_sent: bool,
}

impl BridgeWaylandState {
    fn ensure_objects(&mut self, qh: &QueueHandle<Self>) {
        if self.surface.is_none()
            && let Some(comp) = &self.compositor
        {
            self.surface = Some(comp.create_surface(qh, ()));
        }
        if self.data_device.is_none()
            && let (Some(ddm), Some(seat)) = (&self.data_device_manager, &self.seat)
        {
            self.data_device = Some(ddm.get_data_device(seat, qh, ()));
        }
    }

    fn apply_offer_accept(&mut self, accepted: bool) {
        let Some(offer) = self.current_offer.as_ref() else {
            return;
        };
        let mime = if accepted {
            let mimes = self
                .offer_mimes
                .get(&wayland_client::Proxy::id(offer))
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            select_best_mime(mimes)
        } else {
            None
        };
        if accepted {
            offer.set_actions(DndAction::Copy | DndAction::Move, DndAction::Copy);
        } else {
            offer.set_actions(DndAction::None, DndAction::None);
        }
        self.accepted_sent = accepted && mime.is_some();
        offer.accept(self.enter_serial, mime);
    }
}

impl Dispatch<WlRegistry, ()> for BridgeWaylandState {
    fn event(
        state: &mut Self,
        registry: &WlRegistry,
        event: wayland_client::protocol::wl_registry::Event,
        _: &(),
        _: &WlConnection,
        qh: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_registry::Event;
        if let Event::Global {
            name,
            interface,
            version,
        } = event
        {
            match interface.as_str() {
                "wl_compositor" => {
                    state.compositor = Some(registry.bind(name, version.min(5), qh, ()));
                }
                "wl_seat" => {
                    state.seat = Some(registry.bind(name, version.min(7), qh, ()));
                }
                "wl_data_device_manager" => {
                    state.data_device_manager =
                        Some(registry.bind(name, version.min(3), qh, ()));
                }
                _ => {}
            }
            state.ensure_objects(qh);
        }
    }
}

impl Dispatch<WlCompositor, ()> for BridgeWaylandState {
    fn event(
        _: &mut Self,
        _: &WlCompositor,
        _: wayland_client::protocol::wl_compositor::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSurface, ()> for BridgeWaylandState {
    fn event(
        _: &mut Self,
        _: &WlSurface,
        _: wayland_client::protocol::wl_surface::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlSeat, ()> for BridgeWaylandState {
    fn event(
        _: &mut Self,
        _: &WlSeat,
        _: wayland_client::protocol::wl_seat::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataDeviceManager, ()> for BridgeWaylandState {
    fn event(
        _: &mut Self,
        _: &WlDataDeviceManager,
        _: wayland_client::protocol::wl_data_device_manager::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
    }
}

impl Dispatch<WlDataOffer, ()> for BridgeWaylandState {
    fn event(
        state: &mut Self,
        offer: &WlDataOffer,
        event: wayland_client::protocol::wl_data_offer::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_data_offer::Event;
        if let Event::Offer { mime_type } = event {
            state
                .offer_mimes
                .entry(wayland_client::Proxy::id(offer))
                .or_default()
                .push(mime_type);
        }
    }
}

impl Dispatch<WlDataDevice, ()> for BridgeWaylandState {
    fn event(
        state: &mut Self,
        _: &WlDataDevice,
        event: wayland_client::protocol::wl_data_device::Event,
        _: &(),
        _: &WlConnection,
        _: &QueueHandle<Self>,
    ) {
        use wayland_client::protocol::wl_data_device::Event;
        match event {
            Event::DataOffer { id } => {
                state.offer_mimes.insert(wayland_client::Proxy::id(&id), Vec::new());
            }
            Event::Enter { serial, id, .. } => {
                state.enter_serial = serial;
                if let Some(prev) = state.current_offer.take()
                    && state.dropped_offer.as_ref() != Some(&prev)
                {
                    state.offer_mimes.remove(&wayland_client::Proxy::id(&prev));
                    prev.destroy();
                }
                state.current_offer = id;
                state.accepted_sent = false;
                if state.current_offer.is_some() {
                    let should_accept = state.pending_x11_accepted.unwrap_or(true);
                    state.apply_offer_accept(should_accept);
                }
            }
            Event::Motion { .. } => {}
            Event::Drop => {
                if let Some(offer) = state.current_offer.take() {
                    if let Some(prev_dropped) = state.dropped_offer.replace(offer) {
                        state
                            .offer_mimes
                            .remove(&wayland_client::Proxy::id(&prev_dropped));
                        prev_dropped.destroy();
                    }
                }
            }
            Event::Leave => {
                if let Some(offer) = state.current_offer.take() {
                    if state.dropped_offer.as_ref() != Some(&offer) {
                        state.offer_mimes.remove(&wayland_client::Proxy::id(&offer));
                        offer.destroy();
                    }
                }
                state.accepted_sent = false;
            }
            Event::Selection { id } => {
                // This proxy client never holds clipboard offers.
                if let Some(offer) = id {
                    state.offer_mimes.remove(&wayland_client::Proxy::id(&offer));
                    offer.destroy();
                }
            }
            _ => {}
        }
    }

    event_created_child!(BridgeWaylandState, WlDataDevice, [
        wayland_client::protocol::wl_data_device::EVT_DATA_OFFER_OPCODE => (WlDataOffer, ()),
    ]);
}

struct XdndOutgoingTransfer {
    request: SelectionRequestEvent,
    source_data: Vec<u8>,
    reading_eof: bool,
    incr: bool,
    property_set: bool,
    flush_on_delete: bool,
    sent_finished: bool,
    read_token: Option<RegistrationToken>,
}

/// Manages Wayland-to-X11 XDND negotiation and payload transfer.
pub struct XdndBridge {
    x11_conn: Arc<RustConnection>,
    proxy_win: X11Window,
    atoms: XdndAtoms,
    loop_handle: LoopHandle<'static, NeonState>,
    wl_conn: WlConnection,
    wl_queue: EventQueue<BridgeWaylandState>,
    wl_state: BridgeWaylandState,
    drag_mimes: Vec<String>,
    hover_cache: HashMap<u32, Option<(X11Window, u32)>>,
    current_target: Option<(X11Window, u32)>,
    last_status_accepted: bool,
    active_x11_mimes: Vec<(u32, String)>,
    pending_drop: bool,
    outgoing: Vec<XdndOutgoingTransfer>,
}

impl std::fmt::Debug for XdndBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("XdndBridge")
            .field("proxy_win", &self.proxy_win)
            .field("current_target", &self.current_target)
            .field("last_status_accepted", &self.last_status_accepted)
            .finish()
    }
}

/// Shared inner bridge handle attached to [`NeonState`].
pub type SharedXdndBridge = Rc<RefCell<XdndBridge>>;

/// Initializes the X11 XDND proxy + internal Wayland bridge client when XWayland becomes ready.
pub fn init_xdnd_bridge(state: &mut NeonState, display_number: u32) {
    let disp = format!(":{display_number}");
    let (x11_conn, screen_idx) = match RustConnection::connect(Some(&disp)) {
        Ok(res) => res,
        Err(err) => {
            warn!(?err, display = %disp, "Failed to connect XDND bridge to XWayland");
            return;
        }
    };
    let x11_conn = Arc::new(x11_conn);
    let atoms_cookie = match XdndAtoms::new(&*x11_conn) {
        Ok(c) => c,
        Err(err) => {
            warn!(?err, "Failed to send XDND atom intern requests");
            return;
        }
    };
    let atoms = match atoms_cookie.reply() {
        Ok(atoms) => atoms,
        Err(err) => {
            warn!(?err, "Failed to intern XDND atoms");
            return;
        }
    };
    let screen = x11_conn.setup().roots[screen_idx].clone();
    let proxy_win = match x11_conn.generate_id() {
        Ok(id) => id,
        Err(err) => {
            warn!(?err, "Failed to generate XDND proxy XID");
            return;
        }
    };
    if let Err(err) = x11_conn.create_window(
        screen.root_depth,
        proxy_win,
        screen.root,
        -100,
        -100,
        1,
        1,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    ) {
        warn!(?err, "Failed to create XDND proxy window");
        return;
    }
    let _ = x11_conn.flush();

    let (server_sock, client_sock) = match UnixStream::pair() {
        Ok(pair) => pair,
        Err(err) => {
            warn!(?err, "Failed to create socket pair for internal XDND Wayland client");
            return;
        }
    };
    if let Err(err) = client_sock.set_nonblocking(true) {
        warn!(?err, "Failed to set internal XDND socket nonblocking");
        return;
    }

    let mut client_data = NeonClientData::default();
    client_data.is_internal_dnd_bridge = true;
    if let Err(err) = state
        .display_handle
        .insert_client(server_sock, Arc::new(client_data))
    {
        warn!(?err, "Failed to register internal XDND Wayland client");
        return;
    }

    let wl_conn = match WlConnection::from_socket(client_sock) {
        Ok(conn) => conn,
        Err(err) => {
            warn!(?err, "Failed to wrap internal XDND Wayland client socket");
            return;
        }
    };
    let wl_queue: EventQueue<BridgeWaylandState> = wl_conn.new_event_queue();
    let qh = wl_queue.handle();
    let _registry = wl_conn.display().get_registry(&qh, ());
    let _ = wl_conn.flush();

    let x11_fd = match x11_conn.stream().as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(err) => {
            warn!(?err, "Failed to dup X11 stream fd for XDND bridge");
            return;
        }
    };
    let wl_fd = match wl_conn.as_fd().try_clone_to_owned() {
        Ok(fd) => fd,
        Err(err) => {
            warn!(?err, "Failed to dup Wayland fd for XDND bridge");
            return;
        }
    };

    let bridge = Rc::new(RefCell::new(XdndBridge {
        x11_conn,
        proxy_win,
        atoms,
        loop_handle: state.loop_handle.clone(),
        wl_conn,
        wl_queue,
        wl_state: BridgeWaylandState::default(),
        drag_mimes: Vec::new(),
        hover_cache: HashMap::new(),
        current_target: None,
        last_status_accepted: false,
        active_x11_mimes: Vec::new(),
        pending_drop: false,
        outgoing: Vec::new(),
    }));
    state.xdnd_bridge = Some(Rc::clone(&bridge));

    if let Err(err) = state.loop_handle.insert_source(
        Generic::new(x11_fd, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(bridge) = state.xdnd_bridge.clone() {
                bridge.borrow_mut().poll_x11_events();
            }
            Ok(PostAction::Continue)
        },
    ) {
        warn!(?err, "Failed to insert XDND X11 event source");
    }

    if let Err(err) = state.loop_handle.insert_source(
        Generic::new(wl_fd, Interest::READ, Mode::Level),
        |_, _, state| {
            if let Some(bridge) = state.xdnd_bridge.clone() {
                bridge.borrow_mut().pump_wayland();
            }
            Ok(PostAction::Continue)
        },
    ) {
        warn!(?err, "Failed to insert XDND Wayland event source");
    }

    // Flush the server side and pump initial registry globals asynchronously once idle.
    let _ = state.display_handle.flush_clients();
    debug!(proxy_win, "Initialized XWayland XDND drag-and-drop bridge");
}

impl XdndBridge {
    /// Pumps non-blocking Wayland events for the internal DnD proxy client.
    pub fn pump_wayland(&mut self) {
        let _ = self.wl_queue.dispatch_pending(&mut self.wl_state);
        if let Some(guard) = self.wl_conn.prepare_read() {
            match guard.read() {
                Ok(_) => {}
                Err(wayland_client::backend::WaylandError::Io(e))
                    if e.kind() == ErrorKind::WouldBlock => {}
                Err(err) => trace!(?err, "XDND bridge Wayland read error"),
            }
        }
        let _ = self.wl_queue.dispatch_pending(&mut self.wl_state);
        let _ = self.wl_conn.flush();
    }

    /// Resets per-drag state when a new Wayland client drag begins.
    pub fn start_wayland_drag(&mut self, mimes: Vec<String>) {
        self.drag_mimes = mimes;
        self.hover_cache.clear();
        self.current_target = None;
        self.last_status_accepted = false;
        self.active_x11_mimes.clear();
        self.pending_drop = false;
        self.wl_state.pending_x11_accepted = None;
        self.pump_wayland();
    }

    /// Updates XDND state as a Wayland drag hovers `top_xid` at logical compositor `(pos.x, pos.y)`.
    ///
    /// Returns `true` when `top_xid` (or a child subwindow) advertises `XdndAware`, meaning pointer
    /// motion should route to `state.xdnd_bridge_surface`.
    pub fn on_drag_motion(&mut self, top_xid: X11Window, pos: Point<f64, Logical>, time: u32) -> bool {
        let target = self.resolve_xdnd_target(top_xid, pos);
        let Some((target_win, version)) = target else {
            self.on_drag_leave();
            return false;
        };

        if self.current_target != Some((target_win, version)) {
            if let Some((old_win, _)) = self.current_target.take() {
                self.send_xdnd_leave(old_win);
            }
            self.send_xdnd_enter(target_win, version);
            self.current_target = Some((target_win, version));
            self.last_status_accepted = true;
            self.wl_state.pending_x11_accepted = Some(true);
        }

        let action = self.atoms.XdndActionCopy;
        self.send_xdnd_position(target_win, pos.x.round() as i32, pos.y.round() as i32, time, action);
        self.poll_x11_events();
        true
    }

    /// Sends `XdndLeave` if the Wayland drag left the hovered X11 target window.
    pub fn on_drag_leave(&mut self) {
        if let Some((old_win, _)) = self.current_target.take() {
            self.send_xdnd_leave(old_win);
        }
        self.last_status_accepted = false;
        self.wl_state.pending_x11_accepted = None;
    }

    /// Sends `XdndDrop` to the currently hovered `XdndAware` X11 window.
    pub fn on_drop(&mut self, time: u32) {
        self.pump_wayland();
        let Some((target_win, _)) = self.current_target else {
            self.finish_cleanup();
            return;
        };
        self.pending_drop = true;
        let msg = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target_win,
            type_: self.atoms.XdndDrop,
            data: ClientMessageData::from([self.proxy_win, 0, time, 0, 0]),
        };
        let _ = self
            .x11_conn
            .send_event(false, target_win, EventMask::NO_EVENT, msg);
        let _ = self.x11_conn.flush();
    }

    /// Cleans up XDND state when a drag cancels or finishes outside X11.
    pub fn cancel_or_finish(&mut self) {
        self.on_drag_leave();
        if !self.pending_drop {
            self.finish_cleanup();
        }
    }

    fn finish_cleanup(&mut self) {
        self.pending_drop = false;
        self.current_target = None;
        self.last_status_accepted = false;
        self.hover_cache.clear();
        self.wl_state.pending_x11_accepted = None;
        if let Some(offer) = self.wl_state.dropped_offer.take() {
            self.wl_state
                .offer_mimes
                .remove(&wayland_client::Proxy::id(&offer));
            offer.destroy();
        }
        let _ = self.wl_conn.flush();
    }

    fn resolve_xdnd_target(&mut self, top_xid: X11Window, pos: Point<f64, Logical>) -> Option<(X11Window, u32)> {
        if let Some(cached) = self.hover_cache.get(&top_xid) {
            return *cached;
        }
        let found = self.query_xdnd_aware(top_xid).or_else(|| {
            // Walk child windows in case XdndAware sits on an inner widget window.
            self.find_aware_child(top_xid, pos)
        });
        self.hover_cache.insert(top_xid, found);
        found
    }

    fn query_xdnd_aware(&self, win: X11Window) -> Option<(X11Window, u32)> {
        let prop = self
            .x11_conn
            .get_property(false, win, self.atoms.XdndAware, AtomEnum::ANY, 0, 1)
            .ok()?
            .reply_unchecked()
            .ok()??;
        let version = prop.value32()?.next()?;
        if version == 0 {
            return None;
        }
        let capped = version.min(XDND_VERSION);
        // Check XdndProxy if the client delegates XDND messages to a proxy window.
        if let Ok(cookie) =
            self.x11_conn
                .get_property(false, win, self.atoms.XdndProxy, AtomEnum::WINDOW, 0, 1)
            && let Ok(Some(proxy_prop)) = cookie.reply_unchecked()
            && let Some(proxy_win) = proxy_prop.value32().and_then(|mut it| it.next())
            && proxy_win != 0
        {
            return Some((proxy_win, capped));
        }
        Some((win, capped))
    }

    fn find_aware_child(&self, parent: X11Window, _pos: Point<f64, Logical>) -> Option<(X11Window, u32)> {
        let tree = self.x11_conn.query_tree(parent).ok()?.reply_unchecked().ok()??;
        for &child in tree.children.iter().rev() {
            if let Ok(attr_cookie) = self.x11_conn.get_window_attributes(child)
                && let Ok(Some(attr)) = attr_cookie.reply_unchecked()
                && attr.map_state == MapState::VIEWABLE
            {
                if let Some(found) = self.query_xdnd_aware(child) {
                    return Some(found);
                }
            }
        }
        None
    }

    fn send_xdnd_enter(&mut self, target_win: X11Window, version: u32) {
        let _ = self
            .x11_conn
            .set_selection_owner(self.proxy_win, self.atoms.XdndSelection, x11rb::CURRENT_TIME);

        self.active_x11_mimes.clear();
        for mime in &self.drag_mimes {
            if let Ok(cookie) = self.x11_conn.intern_atom(false, mime.as_bytes())
                && let Ok(Some(reply)) = cookie.reply_unchecked()
            {
                self.active_x11_mimes.push((reply.atom, mime.clone()));
            }
            // Add X11 string aliases so GTK3 / legacy X11 targets match UTF-8 text seamlessly.
            if mime == "text/plain;charset=utf-8" {
                self.active_x11_mimes
                    .push((self.atoms.UTF8_STRING, mime.clone()));
                self.active_x11_mimes.push((self.atoms.TEXT, mime.clone()));
                self.active_x11_mimes.push((self.atoms.STRING, mime.clone()));
            }
        }

        let mut atoms: Vec<u32> = self.active_x11_mimes.iter().map(|(a, _)| *a).collect();
        atoms.dedup();
        let more_than_three = atoms.len() > 3;
        if more_than_three {
            let _ = self.x11_conn.change_property32(
                PropMode::REPLACE,
                self.proxy_win,
                self.atoms.XdndTypeList,
                AtomEnum::ATOM,
                &atoms,
            );
        }
        let flags = pack_xdnd_enter_flags(version, more_than_three);
        let a0 = atoms.first().copied().unwrap_or(0);
        let a1 = atoms.get(1).copied().unwrap_or(0);
        let a2 = atoms.get(2).copied().unwrap_or(0);
        let msg = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target_win,
            type_: self.atoms.XdndEnter,
            data: ClientMessageData::from([self.proxy_win, flags, a0, a1, a2]),
        };
        let _ = self
            .x11_conn
            .send_event(false, target_win, EventMask::NO_EVENT, msg);
        let _ = self.x11_conn.flush();
    }

    fn send_xdnd_position(
        &self,
        target_win: X11Window,
        root_x: i32,
        root_y: i32,
        time: u32,
        action: u32,
    ) {
        let coords = pack_xdnd_position(root_x, root_y);
        let msg = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target_win,
            type_: self.atoms.XdndPosition,
            data: ClientMessageData::from([self.proxy_win, 0, coords, time, action]),
        };
        let _ = self
            .x11_conn
            .send_event(false, target_win, EventMask::NO_EVENT, msg);
        let _ = self.x11_conn.flush();
    }

    fn send_xdnd_leave(&self, target_win: X11Window) {
        let msg = ClientMessageEvent {
            response_type: CLIENT_MESSAGE_EVENT,
            format: 32,
            sequence: 0,
            window: target_win,
            type_: self.atoms.XdndLeave,
            data: ClientMessageData::from([self.proxy_win, 0, 0, 0, 0]),
        };
        let _ = self
            .x11_conn
            .send_event(false, target_win, EventMask::NO_EVENT, msg);
        let _ = self.x11_conn.flush();
    }

    fn poll_x11_events(&mut self) {
        while let Ok(Some(ev)) = self.x11_conn.poll_for_event() {
            match ev {
                X11Event::ClientMessage(msg) => self.handle_client_message(msg),
                X11Event::SelectionRequest(req) => self.handle_selection_request(req),
                X11Event::PropertyNotify(prop) if prop.state == Property::DELETE => {
                    self.handle_property_delete(prop.window, prop.atom);
                }
                X11Event::DestroyNotify(dn) => {
                    self.purge_transfers_for_window(dn.window);
                }
                _ => {}
            }
        }
    }

    fn handle_client_message(&mut self, msg: ClientMessageEvent) {
        let data = msg.data.as_data32();
        if msg.type_ == self.atoms.XdndStatus {
            let accepted = (data[1] & 1) != 0;
            self.last_status_accepted = accepted;
            self.wl_state.pending_x11_accepted = Some(accepted);
            if self.wl_state.current_offer.is_some() && self.wl_state.accepted_sent != accepted {
                self.wl_state.apply_offer_accept(accepted);
                let _ = self.wl_conn.flush();
            }
        } else if msg.type_ == self.atoms.XdndFinished {
            if let Some(offer) = self.wl_state.dropped_offer.take() {
                if (data[1] & 1) != 0 {
                    offer.finish();
                }
                self.wl_state
                    .offer_mimes
                    .remove(&wayland_client::Proxy::id(&offer));
                offer.destroy();
                let _ = self.wl_conn.flush();
            }
            self.pending_drop = false;
        }
    }

    fn handle_selection_request(&mut self, req: SelectionRequestEvent) {
        if req.selection != self.atoms.XdndSelection {
            self.send_selection_notify(&req, false);
            return;
        }
        if req.target == self.atoms.TARGETS {
            let mut targets = vec![self.atoms.TARGETS, self.atoms.TIMESTAMP];
            for &(atom, _) in &self.active_x11_mimes {
                if !targets.contains(&atom) {
                    targets.push(atom);
                }
            }
            let _ = self.x11_conn.change_property32(
                PropMode::REPLACE,
                req.requestor,
                req.property,
                AtomEnum::ATOM,
                &targets,
            );
            self.send_selection_notify(&req, true);
            return;
        }
        if req.target == self.atoms.TIMESTAMP {
            let _ = self.x11_conn.change_property32(
                PropMode::REPLACE,
                req.requestor,
                req.property,
                AtomEnum::INTEGER,
                &[0],
            );
            self.send_selection_notify(&req, true);
            return;
        }

        let Some(wayland_mime) = self.resolve_request_mime(req.target) else {
            self.send_selection_notify(&req, false);
            return;
        };
        let Some(offer) = self
            .wl_state
            .dropped_offer
            .as_ref()
            .or(self.wl_state.current_offer.as_ref())
        else {
            self.send_selection_notify(&req, false);
            return;
        };

        let Ok((read_fd, write_fd)) = make_nonblocking_read_pipe() else {
            self.send_selection_notify(&req, false);
            return;
        };
        offer.receive(wayland_mime, write_fd.as_fd());
        let _ = self.wl_conn.flush();
        drop(write_fd);

        let _ = self
            .x11_conn
            .change_window_attributes(req.requestor, &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE));
        let _ = self.x11_conn.flush();

        self.purge_transfers_for_window(req.requestor);
        let requestor = req.requestor;
        let token = match self.loop_handle.insert_source(
            Generic::new(read_fd, Interest::READ, Mode::Level),
            move |_, fd, state| {
                let Some(bridge) = state.xdnd_bridge.clone() else {
                    return Ok(PostAction::Remove);
                };
                let keep = bridge.borrow_mut().on_pipe_readable(requestor, fd.as_fd());
                if keep {
                    Ok(PostAction::Continue)
                } else {
                    Ok(PostAction::Remove)
                }
            },
        ) {
            Ok(t) => Some(t),
            Err(err) => {
                warn!(?err, "Failed to insert XDND pipe read source");
                self.send_selection_notify(&req, false);
                return;
            }
        };

        self.outgoing.push(XdndOutgoingTransfer {
            request: req,
            source_data: Vec::new(),
            reading_eof: false,
            incr: false,
            property_set: false,
            flush_on_delete: false,
            sent_finished: false,
            read_token: token,
        });
    }

    fn resolve_request_mime(&self, atom: u32) -> Option<String> {
        if let Some((_, mime)) = self.active_x11_mimes.iter().find(|(a, _)| *a == atom) {
            return Some(mime.clone());
        }
        let reply = self
            .x11_conn
            .get_atom_name(atom)
            .ok()?
            .reply_unchecked()
            .ok()??;
        let name = std::str::from_utf8(&reply.name).ok()?.to_string();
        if self.drag_mimes.contains(&name) {
            Some(name)
        } else {
            None
        }
    }

    fn on_pipe_readable(&mut self, requestor: X11Window, fd: BorrowedFd<'_>) -> bool {
        let Some(pos) = self
            .outgoing
            .iter()
            .position(|t| t.request.requestor == requestor)
        else {
            return false;
        };

        let mut buf = [0u8; INCR_CHUNK_SIZE];
        let mut eof = false;
        loop {
            let n = unsafe {
                libc::read(
                    std::os::unix::io::AsRawFd::as_raw_fd(&fd),
                    buf.as_mut_ptr().cast(),
                    buf.len(),
                )
            };
            if n > 0 {
                self.outgoing[pos]
                    .source_data
                    .extend_from_slice(&buf[..n as usize]);
            } else if n == 0 {
                eof = true;
                break;
            } else {
                let err = std::io::Error::last_os_error();
                if err.kind() == ErrorKind::WouldBlock {
                    break;
                }
                if err.kind() == ErrorKind::Interrupted {
                    continue;
                }
                let req = self.outgoing.remove(pos).request;
                self.send_selection_notify(&req, false);
                return false;
            }
        }

        self.outgoing[pos].reading_eof = eof;
        if self.outgoing[pos].source_data.len() >= INCR_CHUNK_SIZE {
            if !self.outgoing[pos].incr {
                let req = self.outgoing[pos].request;
                let _ = self.x11_conn.change_property32(
                    PropMode::REPLACE,
                    req.requestor,
                    req.property,
                    self.atoms.INCR,
                    &[INCR_CHUNK_SIZE as u32],
                );
                let _ = self.x11_conn.flush();
                self.outgoing[pos].incr = true;
                self.outgoing[pos].property_set = true;
                self.outgoing[pos].flush_on_delete = true;
                self.send_selection_notify(&req, true);
            } else if self.outgoing[pos].property_set {
                self.outgoing[pos].flush_on_delete = true;
            } else {
                self.flush_transfer_chunk(pos);
            }
        }

        if eof {
            if self.outgoing[pos].incr {
                if !self.outgoing[pos].property_set {
                    self.flush_transfer_chunk(pos);
                }
                self.outgoing[pos].flush_on_delete = true;
            } else {
                self.flush_transfer_chunk(pos);
                let req = self.outgoing.remove(pos).request;
                self.send_selection_notify(&req, true);
            }
            return false;
        }
        true
    }

    fn flush_transfer_chunk(&mut self, pos: usize) -> usize {
        let len = self.outgoing[pos].source_data.len().min(INCR_CHUNK_SIZE);
        if len == 0 {
            self.outgoing[pos].sent_finished = true;
        }
        let mut chunk = self.outgoing[pos].source_data.split_off(len);
        std::mem::swap(&mut chunk, &mut self.outgoing[pos].source_data);
        let req = self.outgoing[pos].request;
        let _ = self.x11_conn.change_property8(
            PropMode::REPLACE,
            req.requestor,
            req.property,
            req.target,
            &chunk,
        );
        let _ = self.x11_conn.flush();
        self.outgoing[pos].property_set = true;
        self.outgoing[pos].source_data.len()
    }

    fn handle_property_delete(&mut self, window: X11Window, atom: u32) {
        let Some(pos) = self.outgoing.iter().position(|t| {
            t.incr && t.request.requestor == window && t.request.property == atom
        }) else {
            return;
        };
        self.outgoing[pos].property_set = false;
        if self.outgoing[pos].flush_on_delete {
            self.outgoing[pos].flush_on_delete = false;
            let remaining = self.flush_transfer_chunk(pos);
            if self.outgoing[pos].reading_eof {
                if remaining > 0 || !self.outgoing[pos].sent_finished {
                    self.outgoing[pos].flush_on_delete = true;
                } else {
                    if let Some(tok) = self.outgoing[pos].read_token.take() {
                        self.loop_handle.remove(tok);
                    }
                    self.outgoing.remove(pos);
                }
            }
        }
    }

    fn purge_transfers_for_window(&mut self, requestor: X11Window) {
        let mut i = 0;
        while i < self.outgoing.len() {
            if self.outgoing[i].request.requestor == requestor {
                if let Some(tok) = self.outgoing[i].read_token.take() {
                    self.loop_handle.remove(tok);
                }
                self.outgoing.remove(i);
            } else {
                i += 1;
            }
        }
    }

    fn send_selection_notify(&self, req: &SelectionRequestEvent, success: bool) {
        let ev = SelectionNotifyEvent {
            response_type: SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: req.time,
            requestor: req.requestor,
            selection: req.selection,
            target: req.target,
            property: if success {
                req.property
            } else {
                AtomEnum::NONE.into()
            },
        };
        let _ = self
            .x11_conn
            .send_event(false, req.requestor, EventMask::NO_EVENT, ev);
        let _ = self.x11_conn.flush();
    }
}

use x11rb::protocol::xproto::ChangeWindowAttributesAux;

fn make_nonblocking_read_pipe() -> std::io::Result<(OwnedFd, OwnedFd)> {
    let mut fds = [-1i32; 2];
    if unsafe { libc::pipe2(fds.as_mut_ptr(), libc::O_CLOEXEC) } != 0 {
        return Err(std::io::Error::last_os_error());
    }
    let flags = unsafe { libc::fcntl(fds[0], libc::F_GETFL) };
    if flags < 0 || unsafe { libc::fcntl(fds[0], libc::F_SETFL, flags | libc::O_NONBLOCK) } != 0 {
        let err = std::io::Error::last_os_error();
        unsafe {
            libc::close(fds[0]);
            libc::close(fds[1]);
        }
        return Err(err);
    }
    Ok(unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) })
}

/// Selects the highest-priority MIME type from a Wayland drag offer (`text/uri-list` first).
pub fn select_best_mime(mimes: &[String]) -> Option<String> {
    if mimes.iter().any(|m| m == "text/uri-list") {
        Some("text/uri-list".to_string())
    } else if mimes.iter().any(|m| m == "text/plain;charset=utf-8") {
        Some("text/plain;charset=utf-8".to_string())
    } else if mimes.iter().any(|m| m == "text/plain") {
        Some("text/plain".to_string())
    } else {
        mimes.first().cloned()
    }
}

/// Packs root `(x, y)` coordinates into `XdndPosition.data[2]` (`(x << 16) | (y & 0xFFFF)`).
pub fn pack_xdnd_position(x: i32, y: i32) -> u32 {
    (((x.max(0) as u32) & 0xFFFF) << 16) | ((y.max(0) as u32) & 0xFFFF)
}

/// Packs version & >3-MIME bit into `XdndEnter.data[1]`.
pub fn pack_xdnd_enter_flags(version: u32, more_than_three: bool) -> u32 {
    (version.min(XDND_VERSION) << 24) | u32::from(more_than_three)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xdnd_packing_and_mime_selection_match_protocol() {
        assert_eq!(pack_xdnd_position(663, 389), (663 << 16) | 389);
        assert_eq!(pack_xdnd_enter_flags(5, false), 5 << 24);
        assert_eq!(pack_xdnd_enter_flags(5, true), (5 << 24) | 1);
        assert_eq!(
            select_best_mime(&[
                "text/plain".into(),
                "text/uri-list".into(),
                "image/png".into()
            ])
            .as_deref(),
            Some("text/uri-list")
        );
    }
}
