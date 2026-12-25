//! Storage (UDisks2 / lsblk / df), CUPS printers & Printing Preferences (`lpstat`, `lpoptions`,
//! `lpadmin`, `lp`, `cancel`, and local CUPS PPD metadata), and scanner metadata.

use std::{
    collections::HashMap,
    io::{Read, Write},
    net::{SocketAddr, TcpStream},
    path::Path,
    process::Command,
    time::Duration,
};

use serde::{Deserialize, Serialize};

/// A mounted or block storage device discovered on the system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageDevice {
    pub device: String,
    pub model: String,
    pub fstype: String,
    pub mountpoint: Option<String>,
    pub size_human: String,
    pub used_human: String,
    pub avail_human: String,
    pub used_percent: u8,
    pub removable: bool,
}

/// A CUPS printer discovered via `lpstat` and enriched via `lpoptions`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterInfo {
    pub name: String,
    pub status: String,
    pub is_default: bool,
    pub uri: Option<String>,
    #[serde(default)]
    pub display_name: String,
    #[serde(default)]
    pub make_model: Option<String>,
    #[serde(default)]
    pub accepting: bool,
    #[serde(default)]
    pub active_jobs: usize,
}

/// One selectable value for a CUPS printer option (e.g. `Com.canonMtglossy` -> `Photo Paper Plus Glossy II`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterOptionChoice {
    pub value: String,
    pub label: String,
}

/// A single multi-choice CUPS PPD/IPP option with its active default value.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterOption {
    pub key: String,
    pub label: String,
    pub choices: Vec<PrinterOptionChoice>,
    pub current: String,
}

/// A logical paper size merged from `<size>` and `<size>.Borderless` PPD entries.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PaperSizeOption {
    pub base_value: String,
    pub label: String,
    pub supports_borderless: bool,
}

/// An active or pending print job for a printer queue.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrintJob {
    pub id: String,
    pub title: String,
    pub size_bytes: Option<u64>,
    pub state: String,
}

/// Full Windows-style Printing Preferences snapshot for one CUPS printer.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PrinterPreferences {
    pub printer_name: String,
    pub display_name: String,
    pub make_model: Option<String>,
    pub status: String,
    pub is_default: bool,
    pub paper_sizes: Vec<PaperSizeOption>,
    pub current_paper_size: Option<String>,
    pub borderless: bool,
    pub media_type: Option<PrinterOption>,
    pub print_quality: Option<PrinterOption>,
    pub color_model: Option<PrinterOption>,
    pub duplex: Option<PrinterOption>,
    pub input_slot: Option<PrinterOption>,
    pub print_scaling: Option<PrinterOption>,
    pub rendering_intent: Option<PrinterOption>,
    /// IPP `orientation-requested`: `"3"` = Portrait, `"4"` = Landscape.
    pub orientation: String,
    /// IPP `number-up`: `1`, `2`, `4`, `6`, `9`.
    pub number_up: u32,
    pub extra_options: Vec<PrinterOption>,
    pub jobs: Vec<PrintJob>,
}

/// Combined snapshot of storage, printers, and scanner capability.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StorageAndDevicesSnapshot {
    pub udisks_available: bool,
    pub devices: Vec<StorageDevice>,
    pub cups_available: bool,
    pub printers: Vec<PrinterInfo>,
    pub sane_available: bool,
    pub scanners: Vec<String>,
}

/// Queries live mounted storage devices, removable media, and CUPS printers without blocking
/// on slow USB/mDNS SANE scanner probing (`scanimage -L`).
pub fn query_storage_and_devices() -> StorageAndDevicesSnapshot {
    let udisks_available = which_exists("udisksctl");
    let devices = query_block_devices();
    let (cups_available, printers) = query_printers();

    StorageAndDevicesSnapshot {
        udisks_available,
        devices,
        cups_available,
        printers,
        sane_available: false,
        scanners: Vec::new(),
    }
}

/// Safely unmounts and powers off (ejects) a removable block device via `udisksctl`.
pub fn eject_removable_device(device_path: &str) -> Result<(), String> {
    if !device_path.starts_with("/dev/")
        || device_path.contains("..")
        || !device_path
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '/' | '-' | '_'))
    {
        return Err("invalid block device path".into());
    }
    let umount = Command::new("udisksctl")
        .args(["unmount", "-b", device_path])
        .output()
        .map_err(|e| format!("failed to run udisksctl: {e}"))?;
    if !umount.status.success() {
        let stderr = String::from_utf8_lossy(&umount.stderr);
        if !stderr.contains("not mounted") {
            return Err(format!("unmount failed: {}", stderr.trim()));
        }
    }
    let _ = Command::new("udisksctl")
        .args(["power-off", "-b", device_path])
        .output();
    Ok(())
}

// ============================================================================
// Storage Discovery
// ============================================================================

fn query_block_devices() -> Vec<StorageDevice> {
    let df_map = query_df_usage();
    let Ok(out) = Command::new("lsblk")
        .args(["-P", "-b", "-o", "PATH,MODEL,FSTYPE,MOUNTPOINT,SIZE,RM,TYPE"])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&out.stdout);
    parse_lsblk_pairs(&text, &df_map)
}

#[derive(Debug, Clone)]
struct DfEntry {
    used: String,
    avail: String,
    pct: u8,
}

fn query_df_usage() -> HashMap<String, DfEntry> {
    let mut map = HashMap::new();
    let Ok(out) = Command::new("df")
        .args(["-h", "--output=source,used,avail,pcent"])
        .output()
    else {
        return map;
    };
    if !out.status.success() {
        return map;
    }
    for line in String::from_utf8_lossy(&out.stdout).lines().skip(1) {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() >= 4 {
            let pct = parts[3]
                .trim_end_matches('%')
                .parse::<u8>()
                .unwrap_or(0)
                .min(100);
            map.insert(
                parts[0].to_string(),
                DfEntry {
                    used: parts[1].to_string(),
                    avail: parts[2].to_string(),
                    pct,
                },
            );
        }
    }
    map
}

fn parse_lsblk_pairs(text: &str, df_map: &HashMap<String, DfEntry>) -> Vec<StorageDevice> {
    let mut devices = Vec::new();
    for line in text.lines() {
        let mut path = String::new();
        let mut model = String::new();
        let mut fstype = String::new();
        let mut mountpoint = String::new();
        let mut size_bytes: u64 = 0;
        let mut rm = false;
        let mut kind = String::new();

        for (k, v) in parse_key_value_pairs(line) {
            match k.as_str() {
                "PATH" => path = v,
                "MODEL" => model = v,
                "FSTYPE" => fstype = v,
                "MOUNTPOINT" => mountpoint = v,
                "SIZE" => size_bytes = v.parse().unwrap_or(0),
                "RM" => rm = v == "1",
                "TYPE" => kind = v,
                _ => {}
            }
        }
        if path.is_empty() || kind == "loop" || fstype == "swap" {
            continue;
        }
        if mountpoint.is_empty() && !rm && kind != "disk" {
            continue;
        }
        if mountpoint.starts_with("/snap/") || mountpoint.starts_with("/boot/efi") {
            continue;
        }
        let usage = df_map.get(&path);
        devices.push(StorageDevice {
            device: path,
            model: if model.is_empty() {
                kind.clone()
            } else {
                model
            },
            fstype: if fstype.is_empty() {
                "—".into()
            } else {
                fstype
            },
            mountpoint: if mountpoint.is_empty() {
                None
            } else {
                Some(mountpoint)
            },
            size_human: format_bytes_human(size_bytes),
            used_human: usage.map(|u| u.used.clone()).unwrap_or_else(|| "—".into()),
            avail_human: usage.map(|u| u.avail.clone()).unwrap_or_else(|| "—".into()),
            used_percent: usage.map(|u| u.pct).unwrap_or(0),
            removable: rm,
        });
    }
    devices
}

fn parse_key_value_pairs(line: &str) -> Vec<(String, String)> {
    let mut pairs = Vec::new();
    let mut rest = line.trim();
    while !rest.is_empty() {
        let Some(eq) = rest.find('=') else {
            break;
        };
        let key = rest[..eq].trim().to_string();
        let after = &rest[eq + 1..];
        if let Some(stripped) = after.strip_prefix('"') {
            if let Some(end_q) = stripped.find('"') {
                let val = stripped[..end_q].trim().to_string();
                pairs.push((key, val));
                rest = stripped[end_q + 1..].trim_start();
            } else {
                break;
            }
        } else {
            let end = after.find(' ').unwrap_or(after.len());
            pairs.push((key, after[..end].to_string()));
            rest = after[end..].trim_start();
        }
    }
    pairs
}

pub fn format_bytes_human(bytes: u64) -> String {
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    const TIB: f64 = GIB * 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= TIB {
        format!("{:.2} TiB", b / TIB)
    } else if b >= GIB {
        format!("{:.1} GiB", b / GIB)
    } else if b >= MIB {
        format!("{:.0} MiB", b / MIB)
    } else {
        format!("{bytes} B")
    }
}

// ============================================================================
// CUPS Printers & Windows-Style Printing Preferences
// ============================================================================

/// Validates a CUPS queue name so arguments passed to `lp*` tools stay safe.
pub fn validate_printer_name(name: &str) -> Result<(), String> {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.starts_with('-') || trimmed.len() > 128 {
        return Err("invalid printer name".into());
    }
    if !trimmed
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | '@'))
    {
        return Err("printer name contains unsupported characters".into());
    }
    Ok(())
}

fn validate_option_token(s: &str) -> Result<(), String> {
    if s.is_empty() || s.len() > 128 || s.contains('\0') || s.contains('\n') || s.contains('\r') {
        return Err("invalid printer option".into());
    }
    if !s
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.' | ':' | '/'))
    {
        return Err(format!("unsupported option token: {s}"));
    }
    Ok(())
}

fn query_printers() -> (bool, Vec<PrinterInfo>) {
    if !which_exists("lpstat") {
        return (false, Vec::new());
    }
    let default_name = query_default_printer_name();
    let mut uris = HashMap::new();
    if let Ok(out) = Command::new("lpstat").arg("-v").output() {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(rest) = line.strip_prefix("device for ")
                && let Some((name, uri)) = rest.split_once(':')
            {
                uris.insert(name.trim().to_string(), uri.trim().to_string());
            }
        }
    }

    let mut accepting_map = HashMap::new();
    if let Ok(out) = Command::new("lpstat").arg("-a").output() {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            let mut parts = line.splitn(2, ' ');
            let name = parts.next().unwrap_or("").trim();
            let rest = parts.next().unwrap_or("");
            if !name.is_empty() {
                accepting_map.insert(name.to_string(), rest.contains("accepting requests"));
            }
        }
    }

    let mut job_counts: HashMap<String, usize> = HashMap::new();
    if let Ok(out) = Command::new("lpstat")
        .args(["-W", "not-completed", "-o"])
        .output()
    {
        for line in String::from_utf8_lossy(&out.stdout).lines() {
            if let Some(job_id) = line.split_whitespace().next()
                && let Some((queue, _)) = job_id.rsplit_once('-')
            {
                *job_counts.entry(queue.to_string()).or_insert(0) += 1;
            }
        }
    }

    let mut printers = Vec::new();
    let Ok(out) = Command::new("lpstat").arg("-p").output() else {
        return (true, printers);
    };
    for line in String::from_utf8_lossy(&out.stdout).lines() {
        if let Some(rest) = line.strip_prefix("printer ") {
            let mut parts = rest.splitn(2, ' ');
            let name = parts.next().unwrap_or("").trim().to_string();
            let raw_status = parts.next().unwrap_or("Ready").trim();
            if name.is_empty() {
                continue;
            }
            let opts = query_lpoptions_map(&name);
            let display_name = opts
                .get("printer-info")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| name.replace('_', " "));
            let make_model = opts
                .get("printer-make-and-model")
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty());
            let is_default = default_name.as_deref() == Some(name.as_str());
            let uri = uris.get(&name).cloned();
            let accepting = accepting_map.get(&name).copied().unwrap_or(true);
            let active_jobs = job_counts.get(&name).copied().unwrap_or(0);
            printers.push(PrinterInfo {
                status: short_printer_status(raw_status),
                name,
                is_default,
                uri,
                display_name,
                make_model,
                accepting,
                active_jobs,
            });
        }
    }
    (true, printers)
}

fn query_default_printer_name() -> Option<String> {
    Command::new("lpstat")
        .arg("-d")
        .output()
        .ok()
        .and_then(|o| {
            let s = String::from_utf8_lossy(&o.stdout);
            let lower = s.to_ascii_lowercase();
            if lower.contains("no system default") {
                return None;
            }
            s.split(':')
                .nth(1)
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        })
}

fn short_printer_status(raw: &str) -> String {
    let low = raw.to_ascii_lowercase();
    if low.contains("is idle") {
        "Idle".into()
    } else if low.contains("now printing") || low.contains("printing") {
        "Printing".into()
    } else if low.contains("disabled") || low.contains("paused") {
        "Paused".into()
    } else if low.contains("offline") || low.contains("unreachable") {
        "Offline".into()
    } else {
        "Ready".into()
    }
}

/// Queries full Printing Preferences (PPD/IPP options, translations, orientation, n-up, and jobs).
pub fn query_printer_preferences(printer: &str) -> Result<PrinterPreferences, String> {
    validate_printer_name(printer)?;

    let lp_map = query_lpoptions_map(printer);
    let display_name = lp_map
        .get("printer-info")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| printer.replace('_', " "));
    let make_model = lp_map
        .get("printer-make-and-model")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty());

    let status = Command::new("lpstat")
        .args(["-p", printer])
        .output()
        .ok()
        .and_then(|o| {
            let text = String::from_utf8_lossy(&o.stdout);
            text.lines().next().map(short_printer_status)
        })
        .unwrap_or_else(|| "Ready".into());

    let is_default = query_default_printer_name().as_deref() == Some(printer);
    let translations = fetch_ppd_translations(printer);

    let list_out = Command::new("lpoptions")
        .args(["-p", printer, "-l"])
        .output()
        .map_err(|e| format!("failed to run lpoptions: {e}"))?;
    if !list_out.status.success() {
        let stderr = String::from_utf8_lossy(&list_out.stderr);
        return Err(format!(
            "Could not read printer options: {}",
            stderr.trim()
        ));
    }
    let list_text = String::from_utf8_lossy(&list_out.stdout);
    let raw_options = parse_lpoptions_list(&list_text, &translations);

    let mut paper_sizes = Vec::new();
    let mut current_paper_size = None;
    let mut borderless = false;
    let mut media_type = None;
    let mut print_quality = None;
    let mut color_model = None;
    let mut duplex = None;
    let mut input_slot = None;
    let mut print_scaling = None;
    let mut rendering_intent = None;
    let mut extra_options = Vec::new();

    for mut opt in raw_options {
        match opt.key.as_str() {
            "PageSize" | "PageRegion" => {
                if paper_sizes.is_empty() {
                    let (sizes, cur_base, is_bl) =
                        split_borderless_page_sizes(&opt, &translations);
                    paper_sizes = sizes;
                    current_paper_size = cur_base;
                    borderless = is_bl;
                }
            }
            "MediaType" => {
                // Honor explicit user override from `lpoptions -p <name>` if present.
                if let Some(ov) = lp_map.get("MediaType")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Paper Type".into();
                for c in &mut opt.choices {
                    c.label = humanize_media_type(&c.value, Some(&c.label));
                }
                sort_media_types(&mut opt.choices);
                media_type = Some(opt);
            }
            "cupsPrintQuality" | "Quality" => {
                if let Some(ov) = lp_map.get(&opt.key)
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Print Quality".into();
                for c in &mut opt.choices {
                    c.label = humanize_quality(&c.value, &c.label);
                }
                print_quality = Some(opt);
            }
            "ColorModel" => {
                if let Some(ov) = lp_map.get("ColorModel")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Color Mode".into();
                for c in &mut opt.choices {
                    c.label = humanize_color_model(&c.value, &c.label);
                }
                color_model = Some(opt);
            }
            "Duplex" => {
                if let Some(ov) = lp_map.get("Duplex")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Two-Sided".into();
                for c in &mut opt.choices {
                    c.label = humanize_duplex(&c.value, &c.label);
                }
                duplex = Some(opt);
            }
            "InputSlot" => {
                if let Some(ov) = lp_map.get("InputSlot")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Paper Source".into();
                for c in &mut opt.choices {
                    c.label = humanize_input_slot(&c.value, &c.label);
                }
                input_slot = Some(opt);
            }
            "print-scaling" => {
                if let Some(ov) = lp_map.get("print-scaling")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Scaling".into();
                for c in &mut opt.choices {
                    c.label = humanize_scaling(&c.value, &c.label);
                }
                print_scaling = Some(opt);
            }
            "cupsRenderingIntent" => {
                if let Some(ov) = lp_map.get("cupsRenderingIntent")
                    && opt.choices.iter().any(|c| c.value == *ov)
                {
                    opt.current = ov.clone();
                }
                opt.label = "Color Rendering".into();
                for c in &mut opt.choices {
                    c.label = humanize_generic_choice(&c.value, &c.label);
                }
                rendering_intent = Some(opt);
            }
            _ => {
                if opt.choices.len() > 1 {
                    extra_options.push(opt);
                }
            }
        }
    }

    // Check explicit user PageSize override if present.
    if let Some(ov) = lp_map.get("PageSize").or_else(|| lp_map.get("media")) {
        let (base, is_bl) = if let Some(b) = ov.strip_suffix(".Borderless") {
            (b, true)
        } else {
            (ov.as_str(), false)
        };
        if paper_sizes.iter().any(|p| p.base_value == base) {
            current_paper_size = Some(base.to_string());
            borderless = is_bl
                && paper_sizes
                    .iter()
                    .find(|p| p.base_value == base)
                    .is_some_and(|p| p.supports_borderless);
        }
    }

    let orientation = match lp_map
        .get("orientation-requested")
        .map(String::as_str)
        .unwrap_or("3")
    {
        "4" => "4".to_string(),
        _ => "3".to_string(),
    };
    let number_up = lp_map
        .get("number-up")
        .and_then(|s| s.parse::<u32>().ok())
        .filter(|n| matches!(n, 1 | 2 | 4 | 6 | 9))
        .unwrap_or(1);

    let jobs = query_print_jobs(printer);

    Ok(PrinterPreferences {
        printer_name: printer.to_string(),
        display_name,
        make_model,
        status,
        is_default,
        paper_sizes,
        current_paper_size,
        borderless,
        media_type,
        print_quality,
        color_model,
        duplex,
        input_slot,
        print_scaling,
        rendering_intent,
        orientation,
        number_up,
        extra_options,
        jobs,
    })
}

/// Applies one or more CUPS options for `printer`.
/// Always persists via `lpoptions -p <printer> -o K=V` (used by GTK, LibreOffice, and `lp`),
/// and applies server-wide defaults best-effort via `lpadmin -p <printer> -o K-default=V`.
pub fn apply_printer_options(printer: &str, options: &[(&str, &str)]) -> Result<(), String> {
    validate_printer_name(printer)?;
    if options.is_empty() {
        return Ok(());
    }
    let mut lp_args = vec!["-p".to_string(), printer.to_string()];
    let mut admin_args = vec!["-p".to_string(), printer.to_string()];

    for &(k, v) in options {
        validate_option_token(k)?;
        validate_option_token(v)?;
        lp_args.push("-o".to_string());
        lp_args.push(format!("{k}={v}"));

        if is_lpadmin_default_key(k) {
            admin_args.push("-o".to_string());
            admin_args.push(format!("{k}-default={v}"));
        }
    }

    let out = Command::new("lpoptions")
        .args(&lp_args)
        .output()
        .map_err(|e| format!("failed to run lpoptions: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not save preference: {}", stderr.trim()));
    }

    if admin_args.len() > 2 && which_exists("lpadmin") {
        let _ = Command::new("lpadmin").args(&admin_args).output();
    }
    Ok(())
}

fn is_lpadmin_default_key(key: &str) -> bool {
    matches!(
        key,
        "PageSize"
            | "MediaType"
            | "cupsPrintQuality"
            | "ColorModel"
            | "Duplex"
            | "InputSlot"
            | "OutputBin"
            | "print-scaling"
            | "cupsRenderingIntent"
            | "orientation-requested"
            | "number-up"
    )
}

/// Sets the default CUPS destination for the current user and (best-effort) system-wide.
pub fn set_default_printer(printer: &str) -> Result<(), String> {
    validate_printer_name(printer)?;
    let out = Command::new("lpoptions")
        .args(["-d", printer])
        .output()
        .map_err(|e| format!("failed to run lpoptions: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not set default printer: {}", stderr.trim()));
    }
    if which_exists("lpadmin") {
        let _ = Command::new("lpadmin").args(["-d", printer]).output();
    }
    Ok(())
}

/// Resets user overrides and restores clean standard defaults on `printer`.
pub fn reset_printer_preferences(
    printer: &str,
    prefs: &PrinterPreferences,
) -> Result<(), String> {
    validate_printer_name(printer)?;
    let remove_keys = [
        "PageSize",
        "MediaType",
        "cupsPrintQuality",
        "Quality",
        "ColorModel",
        "Duplex",
        "InputSlot",
        "print-scaling",
        "cupsRenderingIntent",
        "orientation-requested",
        "number-up",
    ];
    for key in remove_keys {
        let _ = Command::new("lpoptions")
            .args(["-p", printer, "-r", key])
            .output();
    }
    for opt in &prefs.extra_options {
        let _ = Command::new("lpoptions")
            .args(["-p", printer, "-r", &opt.key])
            .output();
    }

    let mut defaults: Vec<(&str, &str)> = Vec::new();
    if prefs.paper_sizes.iter().any(|s| s.base_value == "A4") {
        defaults.push(("PageSize", "A4"));
    } else if prefs.paper_sizes.iter().any(|s| s.base_value == "Letter") {
        defaults.push(("PageSize", "Letter"));
    } else if let Some(first) = prefs.paper_sizes.first() {
        defaults.push(("PageSize", first.base_value.as_str()));
    }
    if let Some(ref mt) = prefs.media_type {
        if mt.choices.iter().any(|c| c.value == "Stationery") {
            defaults.push(("MediaType", "Stationery"));
        } else if let Some(c) = mt.choices.iter().find(|c| c.value == "Auto") {
            defaults.push(("MediaType", c.value.as_str()));
        }
    }
    if let Some(ref q) = prefs.print_quality
        && q.choices.iter().any(|c| c.value == "Normal")
    {
        defaults.push((q.key.as_str(), "Normal"));
    }
    if let Some(ref cm) = prefs.color_model
        && cm.choices.iter().any(|c| c.value == "RGB")
    {
        defaults.push(("ColorModel", "RGB"));
    }
    if let Some(ref sc) = prefs.print_scaling
        && sc.choices.iter().any(|c| c.value == "auto")
    {
        defaults.push(("print-scaling", "auto"));
    }
    defaults.push(("orientation-requested", "3"));
    defaults.push(("number-up", "1"));

    apply_printer_options(printer, &defaults)
}

/// Prints the standard CUPS test page to `printer`.
pub fn print_test_page(printer: &str) -> Result<String, String> {
    validate_printer_name(printer)?;
    let candidates = [
        "/usr/share/cups/data/default-testpage.pdf",
        "/usr/share/cups/data/testprint",
    ];
    let Some(path) = candidates.iter().find(|p| Path::new(p).is_file()) else {
        return Err("No CUPS test page file found on this system.".into());
    };
    submit_lp_job(printer, Path::new(path), &[])
}

/// Submits a PDF or image file directly to `printer` using the provided CUPS options.
pub fn print_file_with_options(
    printer: &str,
    file_path: &Path,
    options: &[(&str, &str)],
) -> Result<String, String> {
    validate_printer_name(printer)?;
    if !file_path.is_file() {
        return Err("Selected file does not exist.".into());
    }
    submit_lp_job(printer, file_path, options)
}

fn submit_lp_job(
    printer: &str,
    file_path: &Path,
    options: &[(&str, &str)],
) -> Result<String, String> {
    let mut args = vec!["-d".to_string(), printer.to_string()];
    for &(k, v) in options {
        validate_option_token(k)?;
        validate_option_token(v)?;
        args.push("-o".to_string());
        args.push(format!("{k}={v}"));
    }
    args.push("--".to_string());
    args.push(file_path.to_string_lossy().to_string());

    let out = Command::new("lp")
        .args(&args)
        .output()
        .map_err(|e| format!("failed to run lp: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Print job failed: {}", stderr.trim()));
    }
    let stdout = String::from_utf8_lossy(&out.stdout).trim().to_string();
    Ok(if stdout.is_empty() {
        "Sent job to printer".into()
    } else {
        stdout
    })
}

/// Lists active/pending print jobs queued on `printer`.
pub fn query_print_jobs(printer: &str) -> Vec<PrintJob> {
    if validate_printer_name(printer).is_err() {
        return Vec::new();
    }
    let Ok(out) = Command::new("lpstat")
        .args(["-W", "not-completed", "-o", printer])
        .output()
    else {
        return Vec::new();
    };
    if !out.status.success() {
        return Vec::new();
    }
    parse_lpstat_jobs(&String::from_utf8_lossy(&out.stdout))
}

fn parse_lpstat_jobs(text: &str) -> Vec<PrintJob> {
    let mut jobs = Vec::new();
    for line in text.lines() {
        let parts: Vec<&str> = line.split_whitespace().collect();
        if parts.len() < 3 {
            continue;
        }
        let id = parts[0].to_string();
        let size_bytes = parts[2].parse::<u64>().ok();
        let title = if let Some(pos) = id.rsplit_once('-') {
            format!("Job #{}", pos.1)
        } else {
            id.clone()
        };
        jobs.push(PrintJob {
            id,
            title,
            size_bytes,
            state: "Queued".into(),
        });
    }
    jobs
}

/// Cancels a single print job by ID (e.g. `Canon_G2070_series_USB-12`).
pub fn cancel_print_job(job_id: &str) -> Result<(), String> {
    validate_printer_name(job_id)?;
    let out = Command::new("cancel")
        .arg(job_id)
        .output()
        .map_err(|e| format!("failed to run cancel: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not cancel job: {}", stderr.trim()));
    }
    Ok(())
}

/// Cancels all queued jobs for `printer`.
pub fn cancel_all_print_jobs(printer: &str) -> Result<(), String> {
    validate_printer_name(printer)?;
    let out = Command::new("cancel")
        .args(["-a", printer])
        .output()
        .map_err(|e| format!("failed to run cancel: {e}"))?;
    if !out.status.success() {
        let stderr = String::from_utf8_lossy(&out.stderr);
        return Err(format!("Could not clear print queue: {}", stderr.trim()));
    }
    Ok(())
}

// ============================================================================
// lpoptions & Local CUPS PPD Parsing + Humanizers
// ============================================================================

fn query_lpoptions_map(printer: &str) -> HashMap<String, String> {
    let Ok(out) = Command::new("lpoptions").args(["-p", printer]).output() else {
        return HashMap::new();
    };
    if !out.status.success() {
        return HashMap::new();
    }
    parse_lpoptions_kv(&String::from_utf8_lossy(&out.stdout))
}

fn parse_lpoptions_kv(line: &str) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let chars: Vec<char> = line.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        while i < chars.len() && chars[i].is_whitespace() {
            i += 1;
        }
        if i >= chars.len() {
            break;
        }
        let key_start = i;
        while i < chars.len() && !chars[i].is_whitespace() && chars[i] != '=' {
            i += 1;
        }
        let key: String = chars[key_start..i].iter().collect();
        if i >= chars.len() || chars[i] != '=' {
            // Standalone boolean option flag
            continue;
        }
        i += 1; // skip '='
        let val = if i < chars.len() && chars[i] == '\'' {
            i += 1;
            let vs = i;
            while i < chars.len() && chars[i] != '\'' {
                i += 1;
            }
            let s: String = chars[vs..i].iter().collect();
            if i < chars.len() {
                i += 1;
            }
            s
        } else {
            let vs = i;
            while i < chars.len() && !chars[i].is_whitespace() {
                i += 1;
            }
            chars[vs..i].iter().collect()
        };
        if !key.is_empty() {
            map.insert(key, val);
        }
    }
    map
}

fn fetch_ppd_translations(printer: &str) -> HashMap<(String, String), String> {
    let Ok(addr) = "127.0.0.1:631".parse::<SocketAddr>() else {
        return HashMap::new();
    };
    let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(1500)) else {
        return HashMap::new();
    };
    let _ = stream.set_read_timeout(Some(Duration::from_millis(1500)));
    let _ = stream.set_write_timeout(Some(Duration::from_millis(1500)));

    let encoded = percent_encode_path_segment(printer);
    let req = format!("GET /printers/{encoded}.ppd HTTP/1.0\r\nHost: localhost\r\n\r\n");
    if stream.write_all(req.as_bytes()).is_err() {
        return HashMap::new();
    }
    let mut buf = Vec::new();
    // Bound read to 512 KiB so unexpected responses can't spike memory.
    let mut limited = stream.take(512 * 1024);
    if limited.read_to_end(&mut buf).is_err() {
        return HashMap::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let body = text
        .split_once("\r\n\r\n")
        .map(|(_, b)| b)
        .unwrap_or(&text);
    parse_ppd_translations(body)
}

fn percent_encode_path_segment(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for b in input.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

fn parse_ppd_translations(ppd: &str) -> HashMap<(String, String), String> {
    let mut map = HashMap::new();
    for line in ppd.lines() {
        let Some(rest) = line.strip_prefix('*') else {
            continue;
        };
        if rest.starts_with("OpenUI")
            || rest.starts_with("CloseUI")
            || rest.starts_with("Default")
            || rest.starts_with("OrderDependency")
            || rest.starts_with("Param")
        {
            continue;
        }
        let Some((lhs, _)) = rest.split_once(':') else {
            continue;
        };
        let Some((key, val_and_label)) = lhs.split_once(' ') else {
            continue;
        };
        let Some((value, label)) = val_and_label.split_once('/') else {
            continue;
        };
        let k = key.trim();
        let v = value.trim();
        let l = label.trim();
        if !k.is_empty() && !v.is_empty() && !l.is_empty() {
            map.entry((k.to_string(), v.to_string()))
                .or_insert_with(|| l.to_string());
        }
    }
    map
}

fn parse_lpoptions_list(
    text: &str,
    translations: &HashMap<(String, String), String>,
) -> Vec<PrinterOption> {
    let mut out = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        let Some((lhs, rhs)) = trimmed.split_once(':') else {
            continue;
        };
        let (key, label) = lhs
            .split_once('/')
            .map(|(k, l)| (k.trim(), l.trim()))
            .unwrap_or((lhs.trim(), lhs.trim()));
        if key.is_empty() {
            continue;
        }
        let mut choices = Vec::new();
        let mut current = String::new();
        for tok in rhs.split_whitespace() {
            let (is_cur, raw_val) = match tok.strip_prefix('*') {
                Some(v) => (true, v),
                None => (false, tok),
            };
            if raw_val.is_empty() {
                continue;
            }
            if is_cur {
                current = raw_val.to_string();
            }
            let choice_label = translations
                .get(&(key.to_string(), raw_val.to_string()))
                .cloned()
                .unwrap_or_else(|| raw_val.to_string());
            choices.push(PrinterOptionChoice {
                value: raw_val.to_string(),
                label: choice_label,
            });
        }
        if current.is_empty()
            && let Some(first) = choices.first()
        {
            current = first.value.clone();
        }
        if !choices.is_empty() {
            out.push(PrinterOption {
                key: key.to_string(),
                label: label.to_string(),
                choices,
                current,
            });
        }
    }
    out
}

fn split_borderless_page_sizes(
    opt: &PrinterOption,
    translations: &HashMap<(String, String), String>,
) -> (Vec<PaperSizeOption>, Option<String>, bool) {
    let mut order: Vec<String> = Vec::new();
    let mut borderless_set: std::collections::HashSet<String> = std::collections::HashSet::new();
    let mut raw_labels: HashMap<String, String> = HashMap::new();

    for c in &opt.choices {
        if c.value.starts_with("Custom.") {
            continue;
        }
        let (base, is_bl) = match c.value.strip_suffix(".Borderless") {
            Some(b) => (b, true),
            None => (c.value.as_str(), false),
        };
        if is_bl {
            borderless_set.insert(base.to_string());
        } else if !raw_labels.contains_key(base) {
            order.push(base.to_string());
            let lbl = translations
                .get(&("PageSize".to_string(), base.to_string()))
                .cloned()
                .unwrap_or_else(|| c.label.clone());
            raw_labels.insert(base.to_string(), lbl);
        }
    }
    // Ensure any borderless-only size still appears.
    for bl in &borderless_set {
        if !raw_labels.contains_key(bl) {
            order.push(bl.clone());
            raw_labels.insert(bl.clone(), bl.clone());
        }
    }

    let mut sizes: Vec<PaperSizeOption> = order
        .into_iter()
        .map(|base| {
            let ppd_lbl = raw_labels.get(&base).map(String::as_str);
            PaperSizeOption {
                label: humanize_paper_size(&base, ppd_lbl),
                supports_borderless: borderless_set.contains(&base),
                base_value: base,
            }
        })
        .collect();

    sizes.sort_by_key(|s| (paper_size_rank(&s.base_value), s.label.clone()));

    let (cur_base, cur_bl) = if let Some(b) = opt.current.strip_suffix(".Borderless") {
        (Some(b.to_string()), true)
    } else if !opt.current.is_empty() && !opt.current.starts_with("Custom.") {
        (Some(opt.current.clone()), false)
    } else {
        (sizes.first().map(|s| s.base_value.clone()), false)
    };

    (sizes, cur_base, cur_bl)
}

fn paper_size_rank(base: &str) -> u8 {
    match base {
        "A4" => 0,
        "4x6" => 1,
        "5x7" => 2,
        "Letter" => 3,
        "A5" => 4,
        "A6" => 5,
        "8x10" => 6,
        "3.5x5" => 7,
        "5x5" => 8,
        "Legal" => 9,
        "B5" => 10,
        "Postcard" => 11,
        s if s.starts_with("Env") => 80,
        _ => 40,
    }
}

fn humanize_paper_size(base: &str, ppd_label: Option<&str>) -> String {
    match base {
        "A4" => "A4".into(),
        "A5" => "A5".into(),
        "A6" => "A6".into(),
        "B5" => "JIS B5".into(),
        "4x6" => "4 × 6 in (Photo)".into(),
        "5x7" => "5 × 7 in (Photo)".into(),
        "3.5x5" => "3.5 × 5 in (Photo)".into(),
        "5x5" => "5 × 5 in (Square)".into(),
        "7x10" => "7 × 10 in".into(),
        "8x10" => "8 × 10 in (Photo)".into(),
        "89x89mm" => "89 × 89 mm (Square)".into(),
        "55x91mm" => "55 × 91 mm (Card)".into(),
        "215x345mm" => "215 × 345 mm".into(),
        "Letter" => "US Letter".into(),
        "Legal" => "US Legal".into(),
        "Executive" => "Executive".into(),
        "Oficio" => "Oficio (8.5 × 13.4 in)".into(),
        "FanFoldGermanLegal" => "Foolscap".into(),
        "Postcard" => "Postcard (Hagaki)".into(),
        "Env10" => "Envelope #10".into(),
        "EnvDL" => "Envelope DL".into(),
        "EnvC5" => "Envelope C5".into(),
        "EnvMonarch" => "Envelope Monarch".into(),
        "EnvChou3" => "Envelope Chou 3".into(),
        "EnvChou4" => "Envelope Chou 4".into(),
        "EnvYou4" => "Envelope You 4".into(),
        "EnvYou6" => "Envelope You 6".into(),
        _ => ppd_label
            .filter(|l| !l.trim().is_empty())
            .map(|l| l.replace('″', " in"))
            .unwrap_or_else(|| base.to_string()),
    }
}

/// Humanizes standard IPP and vendor media-type keywords (Canon/Epson/HP/Brother).
pub fn humanize_media_type(value: &str, ppd_label: Option<&str>) -> String {
    let low = value.to_ascii_lowercase();
    match low.as_str() {
        "stationery" => return "Plain Paper".into(),
        "auto" => return "Automatic".into(),
        "envelope" => return "Envelope".into(),
        "cardstock" => return "Card Stock".into(),
        "labels" => return "Labels".into(),
        "transparency" => return "Transparency".into(),
        "photographic" => return "Photo Paper".into(),
        "photographic-glossy" | "photographicglossy" => return "Photo Paper Glossy".into(),
        "photographic-high-gloss" | "photographichighgloss" => {
            return "High-Gloss Photo Paper".into();
        }
        "photographic-semi-gloss" | "photographicsemigloss" => {
            return "Photo Paper Semi-Gloss".into();
        }
        "photographic-matte" | "photographicmatte" => return "Matte Photo Paper".into(),
        "photographic-satin" | "photographicsatin" => return "Satin Photo Paper".into(),
        // Canon IJ/IPP driverless vendor codes (e.g. G2070 / G3070 / PIXMA)
        "com.canonmtglossy" => return "Photo Paper Plus Glossy II".into(),
        "com.canonmtgr" => return "Glossy Photo Paper".into(),
        "com.canonmtsemisuper" => return "Photo Paper Plus Semi-Gloss".into(),
        "com.canonmtluster" => return "Photo Paper Pro Luster".into(),
        "com.canonmtmat" => return "Matte Photo Paper".into(),
        "com.canonmthires" => return "High Resolution Paper".into(),
        "com.canonmtgreeting" => return "Greeting Card".into(),
        "com.canonmtcardstock" => return "Card Stock".into(),
        "com.canon0780" => return "Magnetic Photo Paper".into(),
        "com.canon0781" => return "Restickable Photo Paper".into(),
        "com.canonmtinkjet" => return "Inkjet Hagaki".into(),
        "com.canonmtinkjeta" => return "Inkjet Hagaki (A)".into(),
        "com.canonmthagaki" => return "Hagaki".into(),
        "com.canonmthagakia" => return "Hagaki (A)".into(),
        "com.canonmthagakiglossy" => return "Hagaki Glossy".into(),
        "com.canonmthagakiglossya" => return "Hagaki Glossy (A)".into(),
        _ => {}
    }

    if let Some(lbl) = ppd_label
        && !lbl.trim().is_empty()
        && !lbl.eq_ignore_ascii_case(value)
    {
        return lbl.trim().to_string();
    }
    humanize_generic_choice(value, value)
}

fn media_type_rank(value: &str) -> u8 {
    match value.to_ascii_lowercase().as_str() {
        "stationery" => 0,
        "com.canonmtglossy" | "photographic-glossy" | "photographicglossy" => 1,
        "com.canonmtgr" | "photographic-high-gloss" | "photographichighgloss" => 2,
        "com.canonmtsemisuper" | "photographic-semi-gloss" | "photographicsemigloss" => 3,
        "com.canonmtluster" | "photographic-satin" | "photographicsatin" => 4,
        "com.canonmtmat" | "photographic-matte" | "photographicmatte" => 5,
        "photographic" => 6,
        "com.canonmthires" => 7,
        "com.canonmtcardstock" | "cardstock" => 10,
        "com.canonmtgreeting" => 11,
        "envelope" => 12,
        "labels" => 13,
        "transparency" => 14,
        "auto" => 20,
        s if s.contains("hagaki") || s.contains("inkjet") => 50,
        _ => 30,
    }
}

fn sort_media_types(choices: &mut [PrinterOptionChoice]) {
    choices.sort_by_key(|c| (media_type_rank(&c.value), c.label.clone()));
}

fn humanize_quality(value: &str, ppd_label: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "draft" | "3" => "Draft".into(),
        "normal" | "4" => "Standard".into(),
        "high" | "5" => "High (Best)".into(),
        _ => humanize_generic_choice(value, ppd_label),
    }
}

fn humanize_color_model(value: &str, ppd_label: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "rgb" | "color" => "Color".into(),
        "gray" | "grayscale" | "monochrome" => "Grayscale".into(),
        "autogray" => "Auto Grayscale".into(),
        _ => humanize_generic_choice(value, ppd_label),
    }
}

fn humanize_duplex(value: &str, ppd_label: &str) -> String {
    match value {
        "None" => "One-Sided".into(),
        "DuplexNoTumble" => "Two-Sided (Long Edge)".into(),
        "DuplexTumble" => "Two-Sided (Short Edge)".into(),
        _ => humanize_generic_choice(value, ppd_label),
    }
}

fn humanize_input_slot(value: &str, ppd_label: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "auto" => "Automatic".into(),
        "main" => "Main Tray".into(),
        "rear" => "Rear Tray".into(),
        "manual" => "Manual Feed".into(),
        _ => humanize_generic_choice(value, ppd_label),
    }
}

fn humanize_scaling(value: &str, ppd_label: &str) -> String {
    match value.to_ascii_lowercase().as_str() {
        "auto" => "Automatic".into(),
        "fit" => "Fit to Page".into(),
        "fill" => "Fill Page (Crop)".into(),
        "auto-fit" => "Auto-Fit".into(),
        "none" => "Actual Size (100%)".into(),
        _ => humanize_generic_choice(value, ppd_label),
    }
}

fn humanize_generic_choice(value: &str, ppd_label: &str) -> String {
    if !ppd_label.trim().is_empty() && !ppd_label.eq_ignore_ascii_case(value) {
        return ppd_label.trim().to_string();
    }
    let cleaned = value
        .rsplit('.')
        .next()
        .unwrap_or(value)
        .replace(['-', '_'], " ");
    let mut chars = cleaned.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => value.to_string(),
    }
}

fn which_exists(bin: &str) -> bool {
    Command::new("which")
        .arg(bin)
        .output()
        .is_ok_and(|o| o.status.success())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_lsblk_output_and_formats_sizes() {
        assert_eq!(format_bytes_human(512 * 1024 * 1024 * 1024), "512.0 GiB");
        let sample = "PATH=\"/dev/nvme0n1p2\" MODEL=\"\" FSTYPE=\"ext4\" MOUNTPOINT=\"/\" SIZE=\"256000000000\" RM=\"0\" TYPE=\"part\"\n\
                      PATH=\"/dev/loop0\" MODEL=\"\" FSTYPE=\"squashfs\" MOUNTPOINT=\"/snap/core\" SIZE=\"64000000\" RM=\"0\" TYPE=\"loop\"\n";
        let mut df = HashMap::new();
        df.insert(
            "/dev/nvme0n1p2".to_string(),
            DfEntry {
                used: "90G".into(),
                avail: "148G".into(),
                pct: 38,
            },
        );
        let devs = parse_lsblk_pairs(sample, &df);
        assert_eq!(devs.len(), 1);
        assert_eq!(devs[0].device, "/dev/nvme0n1p2");
        assert_eq!(devs[0].mountpoint.as_deref(), Some("/"));
        assert_eq!(devs[0].used_percent, 38);
    }

    #[test]
    fn validates_printer_names_safely() {
        assert!(validate_printer_name("Canon_G2070_series_USB").is_ok());
        assert!(validate_printer_name("HP-LaserJet.1020").is_ok());
        assert!(validate_printer_name("").is_err());
        assert!(validate_printer_name("-bad").is_err());
        assert!(validate_printer_name("bad;rm").is_err());
    }

    #[test]
    fn parses_canon_g2070_lpoptions_ppd_and_borderless_sizes() {
        let ppd = r#"
*PageSize 4x6/4 x 6″: "<</PageSize[288 432]>>setpagedevice"
*PageSize 4x6.Borderless/4 x 6″ (Borderless): "<</PageSize[288 432]>>setpagedevice"
*PageSize A4/A4: "<</PageSize[595 842]>>setpagedevice"
*PageSize A4.Borderless/A4 (Borderless): "<</PageSize[595 842]>>setpagedevice"
*ColorModel RGB/Color: ""
*ColorModel Gray/Monochrome: ""
*cupsPrintQuality High/High: ""
"#;
        let tr = parse_ppd_translations(ppd);
        assert_eq!(tr.get(&("ColorModel".into(), "RGB".into())).map(String::as_str), Some("Color"));

        let list = "\
PageSize/Media Size: 4x6 4x6.Borderless *A4 A4.Borderless Custom.WIDTHxHEIGHT
MediaType/Media Type: Com.canonMthagaki Com.canonMtglossy Com.canonMtmat *Stationery Photographic
ColorModel/Print Color Mode: *RGB Gray AutoGray
cupsPrintQuality/Print Quality: Draft *Normal High
";
        let opts = parse_lpoptions_list(list, &tr);
        assert_eq!(opts.len(), 4);

        let (sizes, cur, bl) = split_borderless_page_sizes(&opts[0], &tr);
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes[0].base_value, "A4");
        assert!(sizes[0].supports_borderless);
        assert_eq!(sizes[1].base_value, "4x6");
        assert_eq!(sizes[1].label, "4 × 6 in (Photo)");
        assert_eq!(cur.as_deref(), Some("A4"));
        assert!(!bl);

        let mut mt = opts[1].clone();
        for c in &mut mt.choices {
            c.label = humanize_media_type(&c.value, Some(&c.label));
        }
        sort_media_types(&mut mt.choices);
        assert_eq!(mt.choices[0].label, "Plain Paper");
        assert_eq!(mt.choices[1].label, "Photo Paper Plus Glossy II");
        assert_eq!(mt.choices[2].label, "Matte Photo Paper");
    }

    #[test]
    fn parses_lpoptions_kv_with_single_quotes() {
        let kv = parse_lpoptions_kv(
            "device-uri=ipp://Canon/ printer-info='Canon G2070 series (USB)' printer-make-and-model='Canon G2070 series' MediaType=Com.canonMtglossy",
        );
        assert_eq!(kv.get("printer-info").map(String::as_str), Some("Canon G2070 series (USB)"));
        assert_eq!(kv.get("MediaType").map(String::as_str), Some("Com.canonMtglossy"));
    }

    #[test]
    fn parses_lpstat_jobs_cleanly() {
        let jobs = parse_lpstat_jobs("Canon_G2070_series_USB-14 satyajit 102400 Fri 25 Dec 2026\n");
        assert_eq!(jobs.len(), 1);
        assert_eq!(jobs[0].id, "Canon_G2070_series_USB-14");
        assert_eq!(jobs[0].title, "Job #14");
        assert_eq!(jobs[0].size_bytes, Some(102400));
    }
}
