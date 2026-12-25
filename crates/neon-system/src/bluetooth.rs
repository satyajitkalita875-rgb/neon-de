//! BlueZ Bluetooth D-Bus integration (`org.bluez`) with native Linux `/dev/rfkill`
//! unblocking and scoped `org.bluez.Agent1` pairing support.

use std::{
    collections::HashMap,
    fs::{self, OpenOptions},
    io::Write,
    path::Path,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};
use zbus::{
    blocking::{Connection, Proxy},
    interface,
    zvariant::{ObjectPath, OwnedObjectPath, OwnedValue, Value},
};

const BLUEZ_DEST: &str = "org.bluez";
const OBJ_MANAGER_IFACE: &str = "org.freedesktop.DBus.ObjectManager";
const ADAPTER_IFACE: &str = "org.bluez.Adapter1";
const DEVICE_IFACE: &str = "org.bluez.Device1";
const BATTERY_IFACE: &str = "org.bluez.Battery1";
const AGENT_MGR_IFACE: &str = "org.bluez.AgentManager1";

/// Linux `<linux/rfkill.h>` constants for native `/dev/rfkill` radio control.
const RFKILL_TYPE_BLUETOOTH: u8 = 2;
const RFKILL_OP_CHANGE_ALL: u8 = 3;

type ManagedObjects = HashMap<OwnedObjectPath, HashMap<String, HashMap<String, OwnedValue>>>;

/// Encodes an 8-byte Linux kernel `struct rfkill_event` (`idx`, `type`, `op`, `soft`, `hard`).
pub(crate) fn rfkill_event_bytes(rfkill_type: u8, op: u8, soft: bool) -> [u8; 8] {
    [0, 0, 0, 0, rfkill_type, op, u8::from(soft), 0]
}

/// Inspects sysfs (`sysfs_dir`, normally `/sys/class/rfkill`) for Bluetooth kill-switch state.
/// Returns `(any_soft_blocked, any_hard_blocked)`.
pub(crate) fn query_bluetooth_rfkill_state(sysfs_dir: &Path) -> (bool, bool) {
    let Ok(entries) = fs::read_dir(sysfs_dir) else {
        return (false, false);
    };
    let mut soft_blocked = false;
    let mut hard_blocked = false;
    for entry in entries.flatten() {
        let dir = entry.path();
        let Ok(kind) = fs::read_to_string(dir.join("type")) else {
            continue;
        };
        if !kind.trim().eq_ignore_ascii_case("bluetooth") {
            continue;
        }
        if fs::read_to_string(dir.join("soft"))
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
        {
            soft_blocked = true;
        }
        if fs::read_to_string(dir.join("hard"))
            .map(|s| s.trim() == "1")
            .unwrap_or(false)
        {
            hard_blocked = true;
        }
    }
    (soft_blocked, hard_blocked)
}

/// Unblocks any soft-blocked Bluetooth rfkill switches natively via `/dev/rfkill` (using the
/// logged-in session's `uaccess` ACL — zero `sudo` or external `rfkill` binary required).
pub fn unblock_bluetooth_rfkill() -> Result<(), String> {
    let sysfs = Path::new("/sys/class/rfkill");
    let (soft, hard) = query_bluetooth_rfkill_state(sysfs);
    if hard {
        return Err(
            "Bluetooth is disabled by a hardware kill switch or Airplane Mode key".to_string(),
        );
    }
    if !soft {
        return Ok(());
    }

    let event = rfkill_event_bytes(RFKILL_TYPE_BLUETOOTH, RFKILL_OP_CHANGE_ALL, false);
    let mut dev = OpenOptions::new()
        .write(true)
        .open("/dev/rfkill")
        .map_err(|e| format!("failed to open /dev/rfkill to unblock Bluetooth: {e}"))?;
    dev.write_all(&event)
        .map_err(|e| format!("failed to write Bluetooth unblock event to /dev/rfkill: {e}"))?;
    drop(dev);
    info!("Unblocked soft-blocked Bluetooth rfkill switch(es) via /dev/rfkill");

    let deadline = Instant::now() + Duration::from_millis(800);
    while Instant::now() < deadline {
        let (still_soft, now_hard) = query_bluetooth_rfkill_state(sysfs);
        if now_hard {
            return Err("Bluetooth is blocked by a hardware switch".to_string());
        }
        if !still_soft {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(35));
    }
    Ok(())
}

/// Lightweight BlueZ `org.bluez.Agent1` implementation auto-accepting Just Works / SSP pairing
/// requests for headphones, speakers, mice, and keyboards when invoked by `pair_device`.
struct NeonBluetoothAgent;

#[interface(name = "org.bluez.Agent1")]
impl NeonBluetoothAgent {
    fn release(&self) {}

    fn request_pin_code(&self, _device: OwnedObjectPath) -> zbus::fdo::Result<String> {
        Ok("0000".to_string())
    }

    fn display_pin_code(&self, _device: OwnedObjectPath, _pincode: String) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn request_passkey(&self, _device: OwnedObjectPath) -> zbus::fdo::Result<u32> {
        Ok(0)
    }

    fn display_passkey(
        &self,
        _device: OwnedObjectPath,
        _passkey: u32,
        _entered: u16,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn request_confirmation(
        &self,
        _device: OwnedObjectPath,
        _passkey: u32,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn request_authorization(&self, _device: OwnedObjectPath) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn authorize_service(
        &self,
        _device: OwnedObjectPath,
        _uuid: String,
    ) -> zbus::fdo::Result<()> {
        Ok(())
    }

    fn cancel(&self) {}
}

/// A paired or connected Bluetooth device discovered from BlueZ.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BluetoothDevice {
    pub object_path: String,
    pub name: String,
    pub address: String,
    pub paired: bool,
    pub connected: bool,
    pub icon: Option<String>,
    #[serde(default)]
    pub battery_percent: Option<u8>,
    #[serde(default)]
    pub trusted: bool,
}

/// Snapshot of system Bluetooth adapter & device status.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct BluetoothStatus {
    pub available: bool,
    pub powered: bool,
    pub discovering: bool,
    #[serde(default)]
    pub discoverable: bool,
    pub adapter_path: Option<String>,
    pub adapter_alias: Option<String>,
    pub devices: Vec<BluetoothDevice>,
}

impl BluetoothStatus {
    pub fn connected_count(&self) -> usize {
        self.devices.iter().filter(|d| d.connected).count()
    }
}

/// Queries BlueZ adapters and paired/connected devices over the system D-Bus.
pub fn query_bluetooth_status() -> BluetoothStatus {
    let Ok(conn) = Connection::system() else {
        return BluetoothStatus::default();
    };
    query_bluetooth_with_connection(&conn)
}

pub(crate) fn query_bluetooth_with_connection(conn: &Connection) -> BluetoothStatus {
    let Ok(mgr) = Proxy::new(conn, BLUEZ_DEST, "/", OBJ_MANAGER_IFACE) else {
        return BluetoothStatus::default();
    };
    let Ok(objects) = mgr.call::<_, _, ManagedObjects>("GetManagedObjects", &()) else {
        return BluetoothStatus::default();
    };

    let mut status = BluetoothStatus::default();

    for (path, ifaces) in &objects {
        if let Some(adapter) = ifaces.get(ADAPTER_IFACE)
            && status.adapter_path.is_none()
        {
            status.available = true;
            status.adapter_path = Some(path.as_str().to_string());
            status.powered = adapter
                .get("Powered")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            status.discovering = adapter
                .get("Discovering")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            status.discoverable = adapter
                .get("Discoverable")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            status.adapter_alias = adapter
                .get("Alias")
                .and_then(|v| String::try_from(v.clone()).ok());
        }

        if let Some(dev) = ifaces.get(DEVICE_IFACE) {
            let paired = dev
                .get("Paired")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            let connected = dev
                .get("Connected")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            if !paired && !connected {
                continue;
            }
            let address = dev
                .get("Address")
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_default();
            let name = dev
                .get("Alias")
                .or_else(|| dev.get("Name"))
                .and_then(|v| String::try_from(v.clone()).ok())
                .unwrap_or_else(|| address.clone());
            let icon = dev
                .get("Icon")
                .and_then(|v| String::try_from(v.clone()).ok());
            let trusted = dev
                .get("Trusted")
                .and_then(|v| bool::try_from(v).ok())
                .unwrap_or(false);
            let battery_percent = ifaces
                .get(BATTERY_IFACE)
                .and_then(|b| b.get("Percentage"))
                .and_then(|v| u8::try_from(v).ok())
                .map(|p| p.min(100));

            status.devices.push(BluetoothDevice {
                object_path: path.as_str().to_string(),
                name,
                address,
                paired,
                connected,
                icon,
                battery_percent,
                trusted,
            });
        }
    }

    status.devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    status
}

/// Powers the primary BlueZ Bluetooth adapter on or off, automatically unblocking soft-blocked
/// Bluetooth rfkill switches before powering on.
pub fn set_bluetooth_powered(powered: bool) -> Result<(), String> {
    if powered {
        unblock_bluetooth_rfkill()?;
    }

    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let current = query_bluetooth_with_connection(&conn);
    let adapter_path = current
        .adapter_path
        .ok_or_else(|| "no Bluetooth adapter detected".to_string())?;
    let adapter = Proxy::new(&conn, BLUEZ_DEST, adapter_path.as_str(), ADAPTER_IFACE)
        .map_err(|e| format!("BlueZ adapter proxy failed: {e}"))?;

    if powered {
        // Wait briefly if BlueZ hasn't yet finished leaving `off-blocked` after rfkill unblock.
        let wait_deadline = Instant::now() + Duration::from_millis(750);
        while Instant::now() < wait_deadline {
            let pstate = adapter
                .get_property::<String>("PowerState")
                .unwrap_or_default();
            if pstate != "off-blocked" {
                break;
            }
            thread::sleep(Duration::from_millis(40));
        }

        let mut last_err = None;
        for attempt in 0..4 {
            match adapter.set_property("Powered", Value::Bool(true)) {
                Ok(()) => {
                    last_err = None;
                    break;
                }
                Err(e) => {
                    warn!(attempt, %e, "Retrying BlueZ Powered=true after rfkill unblock");
                    last_err = Some(e);
                    thread::sleep(Duration::from_millis(140));
                }
            }
        }
        if let Some(e) = last_err {
            return Err(format!("failed to set Bluetooth Powered=true: {e}"));
        }
    } else {
        adapter
            .set_property("Powered", Value::Bool(false))
            .map_err(|e| format!("failed to set Bluetooth Powered=false: {e}"))?;
    }

    debug!(adapter_path, powered, "Updated BlueZ adapter power state");
    Ok(())
}

/// Connects or disconnects a paired Bluetooth device by D-Bus object path.
/// Automatically unblocks & powers on the Bluetooth adapter when connecting.
pub fn set_device_connected(object_path: &str, connect: bool) -> Result<(), String> {
    if connect {
        let status = query_bluetooth_status();
        if status.available && !status.powered {
            set_bluetooth_powered(true)?;
        }
    }
    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let device = Proxy::new(&conn, BLUEZ_DEST, object_path, DEVICE_IFACE)
        .map_err(|e| format!("BlueZ device proxy failed: {e}"))?;
    let method = if connect { "Connect" } else { "Disconnect" };
    device
        .call::<_, _, ()>(method, &())
        .map_err(|e| format!("BlueZ {method} failed for {object_path}: {e}"))?;
    debug!(object_path, connect, "Updated BlueZ device connection");
    Ok(())
}

/// Lists ALL BlueZ devices (paired, connected, and newly discovered nearby devices).
pub fn list_all_bluetooth_devices() -> Vec<BluetoothDevice> {
    let Ok(conn) = Connection::system() else {
        return Vec::new();
    };
    let Ok(mgr) = Proxy::new(&conn, BLUEZ_DEST, "/", OBJ_MANAGER_IFACE) else {
        return Vec::new();
    };
    let Ok(objects) = mgr.call::<_, _, ManagedObjects>("GetManagedObjects", &()) else {
        return Vec::new();
    };
    let mut devices = Vec::new();
    for (path, ifaces) in &objects {
        let Some(dev) = ifaces.get(DEVICE_IFACE) else {
            continue;
        };
        let paired = dev
            .get("Paired")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let connected = dev
            .get("Connected")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let address = dev
            .get("Address")
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_default();
        let name = dev
            .get("Alias")
            .or_else(|| dev.get("Name"))
            .and_then(|v| String::try_from(v.clone()).ok())
            .unwrap_or_else(|| address.clone());
        let icon = dev
            .get("Icon")
            .and_then(|v| String::try_from(v.clone()).ok());
        let trusted = dev
            .get("Trusted")
            .and_then(|v| bool::try_from(v).ok())
            .unwrap_or(false);
        let battery_percent = ifaces
            .get(BATTERY_IFACE)
            .and_then(|b| b.get("Percentage"))
            .and_then(|v| u8::try_from(v).ok())
            .map(|p| p.min(100));
        devices.push(BluetoothDevice {
            object_path: path.as_str().to_string(),
            name,
            address,
            paired,
            connected,
            icon,
            battery_percent,
            trusted,
        });
    }
    devices.sort_by(|a, b| {
        b.connected
            .cmp(&a.connected)
            .then_with(|| b.paired.cmp(&a.paired))
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
    devices
}

/// Starts or stops BlueZ nearby device discovery on the primary adapter.
pub fn set_bluetooth_discovery(enable: bool) -> Result<(), String> {
    if enable {
        let status = query_bluetooth_status();
        if status.available && !status.powered {
            set_bluetooth_powered(true)?;
        }
    }
    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let current = query_bluetooth_with_connection(&conn);
    let adapter_path = current
        .adapter_path
        .ok_or_else(|| "no Bluetooth adapter detected".to_string())?;
    let adapter = Proxy::new(&conn, BLUEZ_DEST, adapter_path.as_str(), ADAPTER_IFACE)
        .map_err(|e| format!("BlueZ adapter proxy failed: {e}"))?;
    let method = if enable {
        "StartDiscovery"
    } else {
        "StopDiscovery"
    };
    if let Err(e) = adapter.call::<_, _, ()>(method, &()) {
        let msg = e.to_string();
        if (enable && msg.contains("InProgress"))
            || (!enable && (msg.contains("No discovery started") || msg.contains("Failed")))
        {
            return Ok(());
        }
        return Err(format!("BlueZ {method} failed: {e}"));
    }
    Ok(())
}

/// Pairs a discovered Bluetooth device via BlueZ D-Bus using a temporary `NoInputNoOutput`
/// `org.bluez.Agent1` and marks the device `Trusted = true` for automatic reconnection.
pub fn pair_device(object_path: &str) -> Result<(), String> {
    let status = query_bluetooth_status();
    if status.available && !status.powered {
        set_bluetooth_powered(true)?;
    }

    let agent_path_str = format!("/org/neonde/BluetoothAgent_{}", std::process::id());
    let conn = zbus::blocking::connection::Builder::system()
        .map_err(|e| format!("system D-Bus builder failed: {e}"))?
        .serve_at(agent_path_str.as_str(), NeonBluetoothAgent)
        .map_err(|e| format!("failed to export BlueZ Agent1: {e}"))?
        .build()
        .map_err(|e| format!("system D-Bus unavailable: {e}"))?;

    let agent_mgr = Proxy::new(&conn, BLUEZ_DEST, "/org/bluez", AGENT_MGR_IFACE).ok();
    let registered_agent = if let Some(ref mgr) = agent_mgr
        && let Ok(op) = ObjectPath::try_from(agent_path_str.as_str())
    {
        if mgr
            .call::<_, _, ()>("RegisterAgent", &(op.clone(), "NoInputNoOutput"))
            .is_ok()
        {
            let _ = mgr.call::<_, _, ()>("RequestDefaultAgent", &(op,));
            true
        } else {
            false
        }
    } else {
        false
    };

    let device = Proxy::new(&conn, BLUEZ_DEST, object_path, DEVICE_IFACE)
        .map_err(|e| format!("BlueZ device proxy failed: {e}"))?;
    let pair_res = match device.call::<_, _, ()>("Pair", &()) {
        Ok(()) => Ok(()),
        Err(e) if e.to_string().contains("AlreadyExists") => Ok(()),
        Err(e) => Err(format!("BlueZ Pair failed: {e}")),
    };

    if pair_res.is_ok() {
        let _ = device.set_property("Trusted", Value::Bool(true));
    }

    if registered_agent
        && let Some(ref mgr) = agent_mgr
        && let Ok(op) = ObjectPath::try_from(agent_path_str.as_str())
    {
        let _ = mgr.call::<_, _, ()>("UnregisterAgent", &(op,));
    }

    pair_res
}

/// Enables or disables BlueZ adapter discoverability (`Adapter1.Discoverable`).
pub fn set_bluetooth_discoverable(discoverable: bool) -> Result<(), String> {
    if discoverable {
        let status = query_bluetooth_status();
        if status.available && !status.powered {
            set_bluetooth_powered(true)?;
        }
    }
    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let current = query_bluetooth_with_connection(&conn);
    let adapter_path = current
        .adapter_path
        .ok_or_else(|| "no Bluetooth adapter detected".to_string())?;
    let adapter = Proxy::new(&conn, BLUEZ_DEST, adapter_path.as_str(), ADAPTER_IFACE)
        .map_err(|e| format!("BlueZ adapter proxy failed: {e}"))?;
    adapter
        .set_property("Discoverable", Value::Bool(discoverable))
        .map_err(|e| format!("failed to set Bluetooth Discoverable={discoverable}: {e}"))?;
    debug!(adapter_path, discoverable, "Updated BlueZ discoverability");
    Ok(())
}

/// Updates BlueZ `Device1.Trusted` so a paired device can auto-connect cleanly.
pub fn set_device_trusted(object_path: &str, trusted: bool) -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let device = Proxy::new(&conn, BLUEZ_DEST, object_path, DEVICE_IFACE)
        .map_err(|e| format!("BlueZ device proxy failed: {e}"))?;
    device
        .set_property("Trusted", Value::Bool(trusted))
        .map_err(|e| format!("failed to set Trusted={trusted}: {e}"))?;
    debug!(object_path, trusted, "Updated BlueZ device trust");
    Ok(())
}

/// Removes a paired Bluetooth device from the primary BlueZ adapter.
pub fn remove_device(object_path: &str) -> Result<(), String> {
    let conn = Connection::system().map_err(|e| format!("system D-Bus unavailable: {e}"))?;
    let current = query_bluetooth_with_connection(&conn);
    let adapter_path = current
        .adapter_path
        .ok_or_else(|| "no Bluetooth adapter detected".to_string())?;
    let adapter = Proxy::new(&conn, BLUEZ_DEST, adapter_path.as_str(), ADAPTER_IFACE)
        .map_err(|e| format!("BlueZ adapter proxy failed: {e}"))?;
    let dev_path = OwnedObjectPath::try_from(object_path.to_string())
        .map_err(|e| format!("invalid device path: {e}"))?;
    adapter
        .call::<_, _, ()>("RemoveDevice", &(dev_path,))
        .map_err(|e| format!("BlueZ RemoveDevice failed: {e}"))?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rfkill_event_encodes_linux_bluetooth_unblock_abi() {
        assert_eq!(
            rfkill_event_bytes(RFKILL_TYPE_BLUETOOTH, RFKILL_OP_CHANGE_ALL, false),
            [0, 0, 0, 0, 2, 3, 0, 0]
        );
        assert_eq!(
            rfkill_event_bytes(RFKILL_TYPE_BLUETOOTH, RFKILL_OP_CHANGE_ALL, true),
            [0, 0, 0, 0, 2, 3, 1, 0]
        );
    }

    #[test]
    fn sysfs_rfkill_parser_detects_soft_and_hard_bluetooth_blocks_only() {
        let dir = tempfile::tempdir().unwrap();

        // Wi-Fi blocked must be ignored when checking Bluetooth.
        let wlan = dir.path().join("rfkill0");
        fs::create_dir_all(&wlan).unwrap();
        fs::write(wlan.join("type"), "wlan\n").unwrap();
        fs::write(wlan.join("soft"), "1\n").unwrap();
        fs::write(wlan.join("hard"), "1\n").unwrap();
        assert_eq!(query_bluetooth_rfkill_state(dir.path()), (false, false));

        // Soft-blocked Bluetooth switch detected.
        let bt0 = dir.path().join("rfkill1");
        fs::create_dir_all(&bt0).unwrap();
        fs::write(bt0.join("type"), "bluetooth\n").unwrap();
        fs::write(bt0.join("soft"), "1\n").unwrap();
        fs::write(bt0.join("hard"), "0\n").unwrap();
        assert_eq!(query_bluetooth_rfkill_state(dir.path()), (true, false));

        // Hard-blocked secondary Bluetooth switch detected.
        let bt1 = dir.path().join("rfkill2");
        fs::create_dir_all(&bt1).unwrap();
        fs::write(bt1.join("type"), "bluetooth\n").unwrap();
        fs::write(bt1.join("soft"), "0\n").unwrap();
        fs::write(bt1.join("hard"), "1\n").unwrap();
        assert_eq!(query_bluetooth_rfkill_state(dir.path()), (true, true));
    }
}
