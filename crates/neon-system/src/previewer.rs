//! Native GNOME/NEON Files Quick Look previewer D-Bus daemon (`org.gnome.NautilusPreviewer`).
//!
//! Exposes the `org.gnome.NautilusPreviewer2` object at `/org/gnome/NautilusPreviewer` so
//! NEON Files (`Ctrl+Space` / `Space` / context menu) opens NEON DE's frosted Quick Look viewer,
//! tracks multi-file selections (`ShowFiles`), mirrors selection changes live (`Visible` property),
//! and receives arrow-key stepping (`SelectionEvent` signal).

use std::{
    path::PathBuf,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    thread,
};

use tracing::{debug, info};
use zbus::{
    blocking::{Connection, connection::Builder},
    interface,
    names::WellKnownName,
    object_server::SignalEmitter,
};

use crate::notifications::bus_name_has_owner;

pub const STANDARD_BUS_NAME: &str = "org.gnome.NautilusPreviewer";
pub const NESTED_BUS_NAME: &str = "org.neonde.Previewer";
pub const PREVIEWER_PATH: &str = "/org/gnome/NautilusPreviewer";
pub const PREVIEWER2_IFACE: &str = "org.gnome.NautilusPreviewer2";

/// Incoming Quick Look commands dispatched from `org.gnome.NautilusPreviewer2` to `neon-shell`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PreviewerCommand {
    ShowFiles {
        paths: Vec<PathBuf>,
        parent_handle: String,
        close_if_already_visible: bool,
    },
    Close,
}

enum DbusSignalCmd {
    VisibleChanged,
    SelectionEvent(u32),
}

struct NeonPreviewer2Iface {
    cmd_tx: mpsc::Sender<PreviewerCommand>,
    visible: Arc<AtomicBool>,
}

#[interface(name = "org.gnome.NautilusPreviewer2")]
impl NeonPreviewer2Iface {
    fn show_file(
        &self,
        uri: &str,
        parent_handle: &str,
        close_if_already_visible: bool,
        _activation_token: &str,
    ) {
        let path = file_uri_to_path(uri);
        if path.as_os_str().is_empty() {
            return;
        }
        let _ = self.cmd_tx.send(PreviewerCommand::ShowFiles {
            paths: vec![path],
            parent_handle: parent_handle.to_string(),
            close_if_already_visible,
        });
    }

    fn show_files(
        &self,
        uris: Vec<String>,
        parent_handle: &str,
        close_if_already_visible: bool,
        _activation_token: &str,
    ) {
        let paths: Vec<PathBuf> = uris
            .into_iter()
            .map(|u| file_uri_to_path(&u))
            .filter(|p| !p.as_os_str().is_empty())
            .collect();
        if paths.is_empty() {
            return;
        }
        let _ = self.cmd_tx.send(PreviewerCommand::ShowFiles {
            paths,
            parent_handle: parent_handle.to_string(),
            close_if_already_visible,
        });
    }

    fn close(&self) {
        let _ = self.cmd_tx.send(PreviewerCommand::Close);
    }

    #[zbus(property)]
    fn visible(&self) -> bool {
        self.visible.load(Ordering::Acquire)
    }

    #[zbus(signal)]
    async fn selection_event(emitter: &SignalEmitter<'_>, direction: u32) -> zbus::Result<()>;
}

/// Live handle keeping the Quick Look D-Bus service active and emitting state updates.
#[derive(Clone)]
pub struct PreviewerDaemonHandle {
    _connection: Arc<Connection>,
    pub bus_name: String,
    visible: Arc<AtomicBool>,
    sig_tx: mpsc::Sender<DbusSignalCmd>,
}

impl PreviewerDaemonHandle {
    /// Updates the D-Bus `Visible` property and broadcasts `PropertiesChanged` if it changed.
    pub fn set_visible(&self, visible: bool) {
        let prev = self.visible.swap(visible, Ordering::AcqRel);
        if prev != visible {
            let _ = self.sig_tx.send(DbusSignalCmd::VisibleChanged);
        }
    }

    /// Emits `SelectionEvent(direction)` so NEON Files advances selection with arrow keys.
    pub fn emit_selection_event(&self, gtk_direction: u32) {
        let _ = self.sig_tx.send(DbusSignalCmd::SelectionEvent(gtk_direction));
    }
}

/// Starts NEON DE's `org.gnome.NautilusPreviewer2` session D-Bus server.
pub fn start_previewer_daemon(
    explicit_name: Option<&str>,
) -> Result<(PreviewerDaemonHandle, mpsc::Receiver<PreviewerCommand>), String> {
    let probe_conn =
        Connection::session().map_err(|e| format!("session D-Bus unavailable: {e}"))?;
    let target_name = if let Some(name) = explicit_name {
        name.to_string()
    } else if !bus_name_has_owner(&probe_conn, STANDARD_BUS_NAME) {
        STANDARD_BUS_NAME.to_string()
    } else {
        NESTED_BUS_NAME.to_string()
    };

    let well_known: WellKnownName<'_> = target_name
        .as_str()
        .try_into()
        .map_err(|e| format!("invalid D-Bus name '{target_name}': {e}"))?;

    let (cmd_tx, cmd_rx) = mpsc::channel::<PreviewerCommand>();
    let visible = Arc::new(AtomicBool::new(false));
    let iface = NeonPreviewer2Iface {
        cmd_tx,
        visible: Arc::clone(&visible),
    };

    let connection = Builder::session()
        .map_err(|e| format!("failed to build session D-Bus connection: {e}"))?
        .name(well_known)
        .map_err(|e| format!("failed to request D-Bus name '{target_name}': {e}"))?
        .serve_at(PREVIEWER_PATH, iface)
        .map_err(|e| format!("failed to serve {PREVIEWER_PATH}: {e}"))?
        .build()
        .map_err(|e| format!("failed to start previewer D-Bus daemon: {e}"))?;

    let (sig_tx, sig_rx) = mpsc::channel::<DbusSignalCmd>();
    let sig_conn = connection.clone();
    let _ = thread::Builder::new()
        .name("neon-previewer-signals".into())
        .spawn(move || {
            let Ok(iface_ref) = sig_conn
                .object_server()
                .interface::<_, NeonPreviewer2Iface>(PREVIEWER_PATH)
            else {
                return;
            };
            while let Ok(cmd) = sig_rx.recv() {
                let emitter = iface_ref.signal_emitter();
                let res = match cmd {
                    DbusSignalCmd::VisibleChanged => {
                        let guard = iface_ref.get();
                        zbus::block_on(guard.visible_changed(emitter))
                    }
                    DbusSignalCmd::SelectionEvent(direction) => {
                        zbus::block_on(NeonPreviewer2Iface::selection_event(emitter, direction))
                    }
                };
                if let Err(err) = res {
                    debug!(%err, "Failed emitting NautilusPreviewer2 D-Bus signal");
                }
            }
        });

    info!(
        bus_name = %target_name,
        path = PREVIEWER_PATH,
        "Started NEON DE NautilusPreviewer2 Quick Look D-Bus service"
    );

    Ok((
        PreviewerDaemonHandle {
            _connection: Arc::new(connection),
            bus_name: target_name,
            visible,
            sig_tx,
        },
        cmd_rx,
    ))
}

/// Decodes a `file://` URI (with percent-encoded UTF-8 sequences) or raw path string into a [`PathBuf`].
pub fn file_uri_to_path(uri: &str) -> PathBuf {
    let trimmed = uri.trim();
    let raw = if let Some(rest) = trimmed.strip_prefix("file://localhost/") {
        format!("/{rest}")
    } else if let Some(rest) = trimmed.strip_prefix("file://") {
        rest.to_string()
    } else {
        trimmed.to_string()
    };

    let bytes = raw.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_nibble(bytes[i + 1]), hex_nibble(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    PathBuf::from(String::from_utf8_lossy(&out).into_owned())
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decodes_file_uris_with_spaces_utf8_and_localhost() {
        assert_eq!(
            file_uri_to_path("file:///home/satyajit/Music/Track%2001%20%231.mp3"),
            PathBuf::from("/home/satyajit/Music/Track 01 #1.mp3")
        );
        assert_eq!(
            file_uri_to_path("file://localhost/home/satyajit/Caf%C3%A9.pdf"),
            PathBuf::from("/home/satyajit/Café.pdf")
        );
        assert_eq!(
            file_uri_to_path("/home/satyajit/Desktop/notes.txt"),
            PathBuf::from("/home/satyajit/Desktop/notes.txt")
        );
    }
}
