//! PipeWire 6-band Parametric Equalizer backend + RBJ biquad DSP math.
//!
//! Runs a lightweight supervised `pipewire -c <conf>` filter-chain process using PipeWire's
//! built-in zero-dependency biquad filters (`bq_lowshelf`, `bq_peaking`, `bq_highshelf`,
//! `bq_highpass`, `bq_lowpass`) plus a sample-accurate `linear` preamp stage.
//!
//! Real-time frequency, gain, Q, and preamp adjustments stream live over `pw-cli set-param`
//! without restarting audio streams or dropping playback.

use std::{
    f64::consts::PI,
    fs,
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::Mutex,
    thread,
    time::{Duration, Instant},
};

use serde::{Deserialize, Serialize};
use tracing::{debug, info, warn};

use crate::audio;

pub const EQ_MIN_FREQ: f64 = 20.0;
pub const EQ_MAX_FREQ: f64 = 20_000.0;
pub const EQ_MIN_GAIN_DB: f64 = -15.0;
pub const EQ_MAX_GAIN_DB: f64 = 15.0;
pub const EQ_MIN_Q: f64 = 0.30;
pub const EQ_MAX_Q: f64 = 10.0;
pub const EQ_SAMPLE_RATE: f64 = 48_000.0;
pub const EQ_SINK_NODE_NAME: &str = "neon_eq_sink";
pub const EQ_PLAYBACK_NODE_NAME: &str = "neon_eq_playback";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EqFilterKind {
    LowShelf,
    Peaking,
    HighShelf,
    HighPass,
    LowPass,
}

impl EqFilterKind {
    pub const fn label(self) -> &'static str {
        match self {
            Self::LowShelf => "Low Shelf",
            Self::Peaking => "Peaking",
            Self::HighShelf => "High Shelf",
            Self::HighPass => "High Pass",
            Self::LowPass => "Low Pass",
        }
    }

    pub const fn short_label(self) -> &'static str {
        match self {
            Self::LowShelf => "LS",
            Self::Peaking => "PK",
            Self::HighShelf => "HS",
            Self::HighPass => "HP",
            Self::LowPass => "LP",
        }
    }

    pub const fn pw_builtin_label(self) -> &'static str {
        match self {
            Self::LowShelf => "bq_lowshelf",
            Self::Peaking => "bq_peaking",
            Self::HighShelf => "bq_highshelf",
            Self::HighPass => "bq_highpass",
            Self::LowPass => "bq_lowpass",
        }
    }

    pub const fn supports_gain(self) -> bool {
        matches!(self, Self::LowShelf | Self::Peaking | Self::HighShelf)
    }

    pub const fn next(self) -> Self {
        match self {
            Self::LowShelf => Self::Peaking,
            Self::Peaking => Self::HighShelf,
            Self::HighShelf => Self::HighPass,
            Self::HighPass => Self::LowPass,
            Self::LowPass => Self::LowShelf,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct EqBand {
    pub enabled: bool,
    pub kind: EqFilterKind,
    pub freq_hz: f64,
    pub gain_db: f64,
    pub q: f64,
}

impl EqBand {
    pub fn clamped(mut self) -> Self {
        self.freq_hz = self.freq_hz.clamp(EQ_MIN_FREQ, EQ_MAX_FREQ);
        self.gain_db = self.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB);
        self.q = self.q.clamp(EQ_MIN_Q, EQ_MAX_Q);
        self
    }

    /// Frequency passed to PipeWire (`Freq`) taking bypass into account cleanly when needed.
    pub fn effective_gain_db(&self) -> f64 {
        if self.enabled && self.kind.supports_gain() {
            self.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB)
        } else {
            0.0
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EqProfile {
    pub enabled: bool,
    pub preset_name: String,
    pub preamp_db: f64,
    pub bands: [EqBand; 6],
    /// Remembered hardware output sink `node.name` to route filtered audio into and restore on bypass.
    pub target_sink_name: Option<String>,
}

impl Default for EqProfile {
    fn default() -> Self {
        Self::preset_flat()
    }
}

impl EqProfile {
    pub fn default_bands() -> [EqBand; 6] {
        [
            EqBand {
                enabled: true,
                kind: EqFilterKind::LowShelf,
                freq_hz: 65.0,
                gain_db: 0.0,
                q: 0.71,
            },
            EqBand {
                enabled: true,
                kind: EqFilterKind::Peaking,
                freq_hz: 180.0,
                gain_db: 0.0,
                q: 1.15,
            },
            EqBand {
                enabled: true,
                kind: EqFilterKind::Peaking,
                freq_hz: 550.0,
                gain_db: 0.0,
                q: 1.35,
            },
            EqBand {
                enabled: true,
                kind: EqFilterKind::Peaking,
                freq_hz: 1800.0,
                gain_db: 0.0,
                q: 1.20,
            },
            EqBand {
                enabled: true,
                kind: EqFilterKind::Peaking,
                freq_hz: 5200.0,
                gain_db: 0.0,
                q: 1.30,
            },
            EqBand {
                enabled: true,
                kind: EqFilterKind::HighShelf,
                freq_hz: 11000.0,
                gain_db: 0.0,
                q: 0.71,
            },
        ]
    }

    pub fn preset_flat() -> Self {
        Self {
            enabled: false,
            preset_name: "Flat".into(),
            preamp_db: 0.0,
            bands: Self::default_bands(),
            target_sink_name: None,
        }
    }

    pub fn sanitized(mut self) -> Self {
        self.preamp_db = self.preamp_db.clamp(-12.0, 12.0);
        for b in &mut self.bands {
            *b = b.clamped();
        }
        if self.preset_name.trim().is_empty() {
            self.preset_name = "Custom".into();
        }
        self
    }

    /// Returns `(name, preamp_db, bands)` for curated musical presets.
    pub fn preset_by_name(name: &str) -> Option<(String, f64, [EqBand; 6])> {
        let b = |enabled, kind, freq_hz, gain_db, q| EqBand {
            enabled,
            kind,
            freq_hz,
            gain_db,
            q,
        };
        use EqFilterKind::{HighShelf, LowShelf, Peaking};
        match name {
            "Flat" => Some(("Flat".into(), 0.0, Self::default_bands())),
            "Warm" => Some((
                "Warm".into(),
                -2.5,
                [
                    b(true, LowShelf, 85.0, 3.8, 0.71),
                    b(true, Peaking, 220.0, 2.0, 1.05),
                    b(true, Peaking, 650.0, -1.0, 1.30),
                    b(true, Peaking, 2200.0, 0.5, 1.20),
                    b(true, Peaking, 6000.0, -1.5, 1.15),
                    b(true, HighShelf, 11500.0, -1.0, 0.71),
                ],
            )),
            "Vocal" => Some((
                "Vocal".into(),
                -2.0,
                [
                    b(true, LowShelf, 90.0, -2.5, 0.71),
                    b(true, Peaking, 260.0, -1.5, 1.20),
                    b(true, Peaking, 1100.0, 2.5, 1.40),
                    b(true, Peaking, 3100.0, 4.2, 1.30),
                    b(true, Peaking, 6500.0, 2.0, 1.25),
                    b(true, HighShelf, 12000.0, 1.5, 0.71),
                ],
            )),
            "Studio" => Some((
                "Studio".into(),
                -1.5,
                [
                    b(true, LowShelf, 55.0, 1.5, 0.75),
                    b(true, Peaking, 190.0, -1.2, 1.40),
                    b(true, Peaking, 720.0, 0.4, 1.50),
                    b(true, Peaking, 2500.0, 1.4, 1.35),
                    b(true, Peaking, 6400.0, 1.8, 1.40),
                    b(true, HighShelf, 12500.0, 2.0, 0.71),
                ],
            )),
            "Harman" => Some((
                "Harman".into(),
                -4.5,
                [
                    b(true, LowShelf, 105.0, 5.2, 0.70),
                    b(true, Peaking, 240.0, -1.4, 1.10),
                    b(true, Peaking, 800.0, 0.0, 1.20),
                    b(true, Peaking, 2800.0, 3.0, 1.25),
                    b(true, Peaking, 5800.0, -1.8, 1.80),
                    b(true, HighShelf, 10500.0, 1.6, 0.71),
                ],
            )),
            "Night" => Some((
                "Night".into(),
                -1.0,
                [
                    b(true, LowShelf, 75.0, 2.2, 0.71),
                    b(true, Peaking, 240.0, 1.0, 1.15),
                    b(true, Peaking, 900.0, 0.5, 1.20),
                    b(true, Peaking, 2600.0, 1.8, 1.10),
                    b(true, Peaking, 6500.0, -3.2, 1.15),
                    b(true, HighShelf, 11000.0, -4.5, 0.71),
                ],
            )),
            _ => None,
        }
    }

    pub const fn preset_names() -> &'static [&'static str] {
        &["Flat", "Warm", "Vocal", "Studio", "Harman", "Night"]
    }

    /// Computes a safe recommended negative preamp to prevent digital clipping on boosted bands.
    pub fn auto_preamp_db(&self) -> f64 {
        let mut peak_db = 0.0_f64;
        for step in 0..=96 {
            let frac = f64::from(step) / 96.0;
            let f = EQ_MIN_FREQ * (EQ_MAX_FREQ / EQ_MIN_FREQ).powf(frac);
            let mag = self.bands_magnitude_db(f, EQ_SAMPLE_RATE);
            if mag > peak_db {
                peak_db = mag;
            }
        }
        (-peak_db).clamp(-12.0, 0.0)
    }

    /// Evaluates the combined filter-band magnitude (excluding preamp) in dB at `freq_hz`.
    pub fn bands_magnitude_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        self.bands
            .iter()
            .filter(|b| b.enabled)
            .map(|b| band_magnitude_db(b, freq_hz, sample_rate))
            .sum()
    }

    /// Evaluates the total EQ transfer response (preamp + all active bands) in dB at `freq_hz`.
    pub fn total_magnitude_db(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        self.preamp_db + self.bands_magnitude_db(freq_hz, sample_rate)
    }

    /// Returns whether every band's filter topology (`kind` and `Pass` active toggles) matches `other`,
    /// allowing live `pw-cli set-param` updates without respawning `pipewire -c`.
    pub fn same_topology(&self, other: &Self) -> bool {
        self.enabled == other.enabled
            && self.target_sink_name == other.target_sink_name
            && self.bands.iter().zip(other.bands.iter()).all(|(a, b)| {
                a.kind == b.kind
                    && (a.kind.supports_gain() || a.enabled == b.enabled)
            })
    }
}

/// Evaluates RBJ Audio EQ Cookbook discrete-time biquad magnitude response in dB at `freq_hz`.
pub fn band_magnitude_db(band: &EqBand, freq_hz: f64, sample_rate: f64) -> f64 {
    if !band.enabled {
        return 0.0;
    }
    let fs = sample_rate.max(8_000.0);
    let f0 = band.freq_hz.clamp(EQ_MIN_FREQ, fs * 0.49);
    let f = freq_hz.clamp(1.0, fs * 0.495);
    let q = band.q.clamp(EQ_MIN_Q, EQ_MAX_Q);
    let gain_db = band.gain_db.clamp(EQ_MIN_GAIN_DB, EQ_MAX_GAIN_DB);

    if band.kind.supports_gain() && gain_db.abs() < 1e-4 {
        return 0.0;
    }

    let w0 = 2.0 * PI * f0 / fs;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let alpha = sin_w0 / (2.0 * q);
    let a = 10.0_f64.powf(gain_db / 40.0);

    let (b0, b1, b2, a0, a1, a2) = match band.kind {
        EqFilterKind::Peaking => (
            1.0 + alpha * a,
            -2.0 * cos_w0,
            1.0 - alpha * a,
            1.0 + alpha / a,
            -2.0 * cos_w0,
            1.0 - alpha / a,
        ),
        EqFilterKind::LowShelf => {
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                2.0 * a * ((a - 1.0) - (a + 1.0) * cos_w0),
                a * ((a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                -2.0 * ((a - 1.0) + (a + 1.0) * cos_w0),
                (a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
        }
        EqFilterKind::HighShelf => {
            let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
            (
                a * ((a + 1.0) + (a - 1.0) * cos_w0 + two_sqrt_a_alpha),
                -2.0 * a * ((a - 1.0) + (a + 1.0) * cos_w0),
                a * ((a + 1.0) + (a - 1.0) * cos_w0 - two_sqrt_a_alpha),
                (a + 1.0) - (a - 1.0) * cos_w0 + two_sqrt_a_alpha,
                2.0 * ((a - 1.0) - (a + 1.0) * cos_w0),
                (a + 1.0) - (a - 1.0) * cos_w0 - two_sqrt_a_alpha,
            )
        }
        EqFilterKind::LowPass => (
            (1.0 - cos_w0) * 0.5,
            1.0 - cos_w0,
            (1.0 - cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
        EqFilterKind::HighPass => (
            (1.0 + cos_w0) * 0.5,
            -(1.0 + cos_w0),
            (1.0 + cos_w0) * 0.5,
            1.0 + alpha,
            -2.0 * cos_w0,
            1.0 - alpha,
        ),
    };

    let w = 2.0 * PI * f / fs;
    let cw = w.cos();
    let sw = w.sin();
    let c2w = (2.0 * w).cos();
    let s2w = (2.0 * w).sin();

    // Exact magnitude |H(e^{jw})|^2 = |(b0 + b1 e^{-jw} + b2 e^{-2jw}) / (a0 + a1 e^{-jw} + a2 e^{-2jw})|^2
    let num_re = b0 + b1 * cw + b2 * c2w;
    let num_im = -(b1 * sw + b2 * s2w);
    let den_re = a0 + a1 * cw + a2 * c2w;
    let den_im = -(a1 * sw + a2 * s2w);

    let num_sq = num_re * num_re + num_im * num_im;
    let den_sq = (den_re * den_re + den_im * den_im).max(1e-24);
    let ratio = (num_sq / den_sq).max(1e-12);
    10.0 * ratio.log10()
}

pub fn eq_profile_path() -> PathBuf {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))
        .unwrap_or_else(|| PathBuf::from("/tmp"));
    base.join("neon-de").join("eq.json")
}

pub fn load_eq_profile() -> EqProfile {
    let path = eq_profile_path();
    if let Ok(raw) = fs::read_to_string(&path)
        && let Ok(mut parsed) = serde_json::from_str::<EqProfile>(&raw)
    {
        // Never restore a stale hardcoded hardware sink from disk; output routing
        // is resolved dynamically from live WirePlumber/PipeWire state.
        parsed.target_sink_name = None;
        return parsed.sanitized();
    }
    EqProfile::default()
}

pub fn save_eq_profile(profile: &EqProfile) {
    let path = eq_profile_path();
    if let Some(parent) = path.parent() {
        let _ = fs::create_dir_all(parent);
    }
    let mut to_save = profile.clone().sanitized();
    to_save.target_sink_name = None;
    if let Ok(bytes) = serde_json::to_vec_pretty(&to_save) {
        let tmp = path.with_extension("json.tmp");
        if fs::write(&tmp, bytes).is_ok() {
            let _ = fs::rename(&tmp, &path);
        }
    }
}

fn eq_runtime_dir() -> PathBuf {
    std::env::var_os("XDG_RUNTIME_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/tmp"))
        .join("neon-de")
}

fn eq_conf_path() -> PathBuf {
    eq_runtime_dir().join("neon-eq-filter.conf")
}

fn eq_pid_path() -> PathBuf {
    eq_runtime_dir().join("neon-eq.pid")
}

fn eq_target_path() -> PathBuf {
    eq_runtime_dir().join("neon-eq-target")
}

fn read_runtime_target_sink() -> Option<String> {
    let raw = fs::read_to_string(eq_target_path()).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed == EQ_SINK_NODE_NAME {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn write_runtime_target_sink(node_name: &str) {
    if node_name.is_empty() || node_name == EQ_SINK_NODE_NAME {
        return;
    }
    let dir = eq_runtime_dir();
    let _ = fs::create_dir_all(&dir);
    let _ = fs::write(eq_target_path(), node_name);
}

/// Generates a complete standalone `pipewire -c` filter-chain config for `profile`.
pub fn render_pipewire_eq_config(profile: &EqProfile, target_sink_name: Option<&str>) -> String {
    let p = profile.clone().sanitized();
    let preamp_mult = 10.0_f64.powf(p.preamp_db / 20.0);

    let mut nodes_buf = String::new();
    nodes_buf.push_str(&format!(
        "                    {{ type = builtin name = preamp label = linear control = {{ \"Mult\" = {preamp_mult:.6} \"Add\" = 0.0 }} }}\n"
    ));

    let mut active_names: Vec<String> = vec!["preamp".into()];
    for (idx, band) in p.bands.iter().enumerate() {
        // Peak/shelf bands remain in graph with Gain=0 when bypassed so re-enabling them
        // happens instantaneously via `pw-cli set-param` without restarting streams.
        if !band.enabled && !band.kind.supports_gain() {
            continue;
        }
        let name = format!("band_{}", idx + 1);
        let label = band.kind.pw_builtin_label();
        let gain = band.effective_gain_db();
        nodes_buf.push_str(&format!(
            "                    {{ type = builtin name = {name} label = {label} control = {{ \"Freq\" = {:.2} \"Q\" = {:.3} \"Gain\" = {:.3} }} }}\n",
            band.freq_hz, band.q, gain
        ));
        active_names.push(name);
    }

    let mut links_buf = String::new();
    for pair in active_names.windows(2) {
        links_buf.push_str(&format!(
            "                    {{ output = \"{}:Out\" input = \"{}:In\" }}\n",
            pair[0], pair[1]
        ));
    }

    let target_prop = target_sink_name
        .filter(|s| !s.is_empty() && *s != EQ_SINK_NODE_NAME)
        .map(|s| format!("\n                target.object = \"{}\"", s.replace('"', "\\\"")))
        .unwrap_or_default();

    format!(
        r#"# NEON DE Parametric EQ Filter-Chain (auto-generated)
context.properties = {{
    log.level = 0
}}

context.spa-libs = {{
    audio.convert.* = audioconvert/libspa-audioconvert
    support.*       = support/libspa-support
}}

context.modules = [
    {{ name = libpipewire-module-rt
        flags = [ ifexists nofail ]
    }}
    {{ name = libpipewire-module-protocol-native }}
    {{ name = libpipewire-module-client-node }}
    {{ name = libpipewire-module-adapter }}
    {{ name = libpipewire-module-filter-chain
        args = {{
            node.description = "NEON Parametric EQ"
            media.name       = "NEON Parametric EQ"
            filter.graph = {{
                nodes = [
{nodes_buf}                ]
                links = [
{links_buf}                ]
            }}
            audio.channels = 2
            audio.position = [ FL FR ]
            capture.props = {{
                node.name        = "{EQ_SINK_NODE_NAME}"
                node.description = "NEON Parametric EQ"
                media.class      = Audio/Sink
                priority.session = 1500
            }}
            playback.props = {{
                node.name    = "{EQ_PLAYBACK_NODE_NAME}"
                node.passive = true{target_prop}
            }}
        }}
    }}
]
"#
    )
}

/// Builds the JSON payload for `pw-cli set-param <node_id> Props ...`.
pub fn format_live_props_json(profile: &EqProfile) -> String {
    let p = profile.clone().sanitized();
    let preamp_mult = 10.0_f64.powf(p.preamp_db / 20.0);
    let mut parts = vec![format!("\"preamp:Mult\" {preamp_mult:.6}")];
    for (idx, band) in p.bands.iter().enumerate() {
        if !band.enabled && !band.kind.supports_gain() {
            continue;
        }
        let n = idx + 1;
        let gain = band.effective_gain_db();
        parts.push(format!(
            "\"band_{n}:Freq\" {:.2} \"band_{n}:Q\" {:.3} \"band_{n}:Gain\" {:.3}",
            band.freq_hz, band.q, gain
        ));
    }
    format!("{{ params = [ {} ] }}", parts.join(" "))
}

#[derive(Default)]
struct EqRuntimeState {
    child: Option<Child>,
    node_id: Option<u32>,
    active_profile: Option<EqProfile>,
    saved_hw_sink_name: Option<String>,
    active_target_sink_name: Option<String>,
    active_target_sink_id: Option<u32>,
    known_hw_sink_ids: Vec<u32>,
    hw_tracking_initialized: bool,
}

static EQ_RUNTIME: Mutex<EqRuntimeState> = Mutex::new(EqRuntimeState {
    child: None,
    node_id: None,
    active_profile: None,
    saved_hw_sink_name: None,
    active_target_sink_name: None,
    active_target_sink_id: None,
    known_hw_sink_ids: Vec::new(),
    hw_tracking_initialized: false,
});

#[derive(Debug, Clone, PartialEq, Eq)]
struct PhysicalSinkInfo {
    id: u32,
    node_name: String,
    priority: i64,
    is_usb_or_bt: bool,
}

fn list_physical_sinks_from_pw() -> Vec<PhysicalSinkInfo> {
    let Ok(dump_out) = Command::new("pw-dump").output() else {
        return Vec::new();
    };
    if !dump_out.status.success() {
        return Vec::new();
    }
    let Ok(json) = serde_json::from_slice::<serde_json::Value>(&dump_out.stdout) else {
        return Vec::new();
    };
    let Some(arr) = json.as_array() else {
        return Vec::new();
    };

    let mut sinks = Vec::new();
    for obj in arr {
        let media_class = obj
            .pointer("/info/props/media.class")
            .and_then(|v| v.as_str());
        let name = obj
            .pointer("/info/props/node.name")
            .and_then(|v| v.as_str());
        let id = obj.get("id").and_then(|v| v.as_u64());
        if media_class == Some("Audio/Sink")
            && let (Some(n), Some(i)) = (name, id)
            && n != EQ_SINK_NODE_NAME
        {
            let priority = obj
                .pointer("/info/props/priority.session")
                .and_then(|v| v.as_i64())
                .unwrap_or(0);
            let lower = n.to_ascii_lowercase();
            let is_usb_or_bt = lower.contains(".usb-")
                || lower.contains("bluez")
                || lower.contains("bluetooth")
                || lower.contains("headphone");
            sinks.push(PhysicalSinkInfo {
                id: i as u32,
                node_name: n.to_string(),
                priority,
                is_usb_or_bt,
            });
        }
    }
    sinks
}

fn find_current_default_physical_sink_id() -> Option<u32> {
    let status_out = Command::new("wpctl").arg("status").output().ok()?;
    if !status_out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&status_out.stdout);
    audio::parse_wpctl_sinks(&text)
        .into_iter()
        .find(|s| s.is_default && !s.name.contains("NEON Parametric EQ"))
        .map(|s| s.id)
}

fn pick_best_physical_sink_from(
    phys: &[PhysicalSinkInfo],
    live_default_id: Option<u32>,
    preferred_name: Option<&str>,
) -> Option<PhysicalSinkInfo> {
    // 1. If a real physical sink currently holds WirePlumber's default marker (e.g. user
    //    switched to their USB DAC or plugged in headphones), always honor it first.
    if let Some(def_id) = live_default_id
        && let Some(found) = phys.iter().find(|p| p.id == def_id)
    {
        return Some(found.clone());
    }

    // 2. Otherwise keep the explicitly selected / remembered physical sink if still plugged in.
    if let Some(pref) = preferred_name
        && let Some(found) = phys.iter().find(|p| p.node_name == pref)
    {
        return Some(found.clone());
    }

    // 3. Otherwise prefer external USB DACs / Bluetooth headphones and highest WirePlumber
    //    session priority (never blindly grabbing PCI laptop speakers first).
    phys.iter()
        .max_by_key(|p| (p.is_usb_or_bt, p.priority, p.id))
        .cloned()
}

fn pick_best_physical_sink(
    phys: &[PhysicalSinkInfo],
    preferred_name: Option<&str>,
) -> Option<PhysicalSinkInfo> {
    let live_default_id = find_current_default_physical_sink_id();
    pick_best_physical_sink_from(phys, live_default_id, preferred_name)
}

fn move_sink_inputs_matching(target_sink_name: &str, move_eq_only: bool) {
    let Ok(out) = Command::new("pactl")
        .args(["list", "sink-inputs"])
        .output()
    else {
        return;
    };
    if !out.status.success() {
        return;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let mut current_id: Option<String> = None;
    let mut is_eq_stream = false;

    let flush = |id_opt: &mut Option<String>, eq_flag: &mut bool| {
        if let Some(id) = id_opt.take()
            && (*eq_flag == move_eq_only)
        {
            let _ = Command::new("pactl")
                .args(["move-sink-input", &id, target_sink_name])
                .output();
        }
        *eq_flag = false;
    };

    for line in text.lines() {
        let trimmed = line.trim();
        if let Some(rest) = trimmed.strip_prefix("Sink Input #") {
            flush(&mut current_id, &mut is_eq_stream);
            current_id = Some(rest.trim().to_string());
        } else if trimmed.contains(EQ_PLAYBACK_NODE_NAME)
            || trimmed.contains("NEON Parametric EQ")
        {
            is_eq_stream = true;
        }
    }
    flush(&mut current_id, &mut is_eq_stream);
}

/// Moves active application playback streams to `target_sink_name` via `pactl`,
/// carefully skipping the EQ filter-chain's own playback stream (`neon_eq_playback`)
/// to prevent feedback loops.
pub(crate) fn move_app_streams_to_sink_name(target_sink_name: &str) {
    move_sink_inputs_matching(target_sink_name, false);
}

/// Ensures the EQ filter-chain's playback stream (`neon_eq_playback`) is routed into the
/// requested physical hardware sink even if WirePlumber's stream-restore state pointed elsewhere.
fn move_eq_playback_to_sink_name(target_sink_name: &str) {
    if !target_sink_name.is_empty() && target_sink_name != EQ_SINK_NODE_NAME {
        move_sink_inputs_matching(target_sink_name, true);
    }
}

/// Returns the PipeWire `node.name` of the physical hardware sink currently targeted by EQ.
pub fn active_target_sink_name() -> Option<String> {
    let runtime_target = read_runtime_target_sink();
    EQ_RUNTIME.lock().ok().and_then(|st| {
        runtime_target
            .or_else(|| st.active_target_sink_name.clone())
            .or_else(|| st.saved_hw_sink_name.clone())
    })
}

/// Returns the PipeWire node ID of the physical hardware sink currently targeted by EQ.
pub fn active_target_sink_id() -> Option<u32> {
    let runtime_target = read_runtime_target_sink();
    if let Ok(st) = EQ_RUNTIME.lock()
        && let Some(cached_id) = st.active_target_sink_id
        && (runtime_target.is_none() || runtime_target == st.active_target_sink_name)
    {
        return Some(cached_id);
    }
    let target = active_target_sink_name()?;
    let id = find_hw_sink_id_by_name(&target)?;
    if let Ok(mut st) = EQ_RUNTIME.lock() {
        st.active_target_sink_name = Some(target);
        st.active_target_sink_id = Some(id);
    }
    Some(id)
}

/// Returns whether the Parametric EQ filter-chain is currently enabled/running.
pub fn is_eq_active() -> bool {
    if let Ok(st) = EQ_RUNTIME.lock()
        && let Some(ref p) = st.active_profile
    {
        return p.enabled;
    }
    find_eq_node_info().is_some()
}

fn kill_stale_pid_if_any() {
    let pid_path = eq_pid_path();
    let Ok(raw) = fs::read_to_string(&pid_path) else {
        return;
    };
    let Ok(pid) = raw.trim().parse::<u32>() else {
        let _ = fs::remove_file(&pid_path);
        return;
    };
    let cmdline_path = format!("/proc/{pid}/cmdline");
    if let Ok(cmd) = fs::read(&cmdline_path) {
        let cmd_str = String::from_utf8_lossy(&cmd);
        if cmd_str.contains("neon-eq-filter.conf") {
            let _ = Command::new("kill")
                .args(["-TERM", &pid.to_string()])
                .status();
            thread::sleep(Duration::from_millis(60));
        }
    }
    let _ = fs::remove_file(&pid_path);
}

fn find_eq_node_info() -> Option<(u32, Option<u32>)> {
    let status_out = Command::new("wpctl").arg("status").output().ok()?;
    let wpctl_sink_id = if status_out.status.success() {
        let text = String::from_utf8_lossy(&status_out.stdout);
        audio::parse_wpctl_sinks(&text)
            .into_iter()
            .find(|s| s.name.contains("NEON Parametric EQ"))
            .map(|s| s.id)
    } else {
        None
    };
    if let Some(id) = wpctl_sink_id {
        return Some((id, Some(id)));
    }
    let dump_out = Command::new("pw-dump").output().ok()?;
    if !dump_out.status.success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&dump_out.stdout).ok()?;
    let arr = json.as_array()?;
    for obj in arr {
        let name = obj
            .pointer("/info/props/node.name")
            .and_then(|v| v.as_str());
        if name == Some(EQ_SINK_NODE_NAME)
            && let Some(id) = obj.get("id").and_then(|v| v.as_u64())
        {
            return Some((id as u32, wpctl_sink_id));
        }
    }
    None
}

fn resolve_physical_sink_name() -> Option<(u32, String)> {
    let phys = list_physical_sinks_from_pw();
    pick_best_physical_sink(&phys, None).map(|p| (p.id, p.node_name))
}

fn find_hw_sink_name_by_id(sink_id: u32) -> Option<String> {
    list_physical_sinks_from_pw()
        .into_iter()
        .find(|p| p.id == sink_id)
        .map(|p| p.node_name)
}

fn find_hw_sink_id_by_name(node_name: &str) -> Option<u32> {
    let dump_out = Command::new("pw-dump").output().ok()?;
    if !dump_out.status.success() {
        return None;
    }
    let json: serde_json::Value = serde_json::from_slice(&dump_out.stdout).ok()?;
    for obj in json.as_array()? {
        if obj.pointer("/info/props/node.name").and_then(|v| v.as_str()) == Some(node_name) {
            return obj.get("id").and_then(|v| v.as_u64()).map(|i| i as u32);
        }
    }
    None
}

fn stop_eq_process(st: &mut EqRuntimeState) {
    if let Some(mut child) = st.child.take() {
        let _ = child.kill();
        let _ = child.wait();
    }
    kill_stale_pid_if_any();
    st.node_id = None;
    st.active_target_sink_name = None;
    st.active_target_sink_id = None;
}

/// Called when the user explicitly selects a physical output sink (e.g. Jade Audio JA11 USB DAC
/// or built-in laptop speakers) in Quick Settings or NEON Settings.
///
/// - If Parametric EQ is currently active: retargets `neon_eq_sink -> <selected_hw_sink>` so
///   audio switches immediately to the chosen device *without* losing EQ or snapping back to
///   laptop speakers when EQ sliders are adjusted.
/// - If Parametric EQ is disabled: records the chosen device as the preferred EQ target and
///   switches default sink + moves active playback streams directly to it.
pub fn select_output_sink(sink_id: u32) -> Result<(), String> {
    // Ignore direct selection of the virtual EQ sink itself.
    if let Some((eq_id, _)) = find_eq_node_info()
        && eq_id == sink_id
    {
        let _ = audio::set_default_sink_raw(sink_id);
        move_app_streams_to_sink_name(EQ_SINK_NODE_NAME);
        return Ok(());
    }

    let hw_name = find_hw_sink_name_by_id(sink_id);
    let eq_running = {
        let mut st = EQ_RUNTIME.lock().map_err(|_| "EQ mutex poisoned".to_string())?;
        if let Some(ref name) = hw_name {
            st.saved_hw_sink_name = Some(name.clone());
            write_runtime_target_sink(name);
        }
        st.active_profile.as_ref().is_some_and(|p| p.enabled) || find_eq_node_info().is_some()
    };

    if eq_running && let Some(ref target_name) = hw_name {
        let mut prof = {
            let st = EQ_RUNTIME.lock().map_err(|_| "EQ mutex poisoned".to_string())?;
            st.active_profile.clone().unwrap_or_else(load_eq_profile)
        };
        prof.enabled = true;
        prof.target_sink_name = Some(target_name.clone());
        info!(sink_id, target_sink = %target_name, "Retargeting Parametric EQ to selected output device");
        return apply_eq_profile(&prof, false);
    }

    audio::set_default_sink_raw(sink_id)?;
    if let Some(ref name) = hw_name {
        move_app_streams_to_sink_name(name);
    }
    Ok(())
}

/// Watches for USB DAC / headphone hot-plug & unplug events on the background monitor tick.
///
/// When EQ is active:
/// - Plugging in a new physical output (e.g. Jade Audio JA11 USB DAC) automatically retargets
///   `neon_eq_sink -> <new_device>` so audio routes immediately to the headphones with EQ intact.
/// - Unplugging the active target device cleanly falls back to the best remaining physical sink.
/// - External default-sink switches (e.g. via `wpctl` / `pavucontrol` / `neon-settings`) are honored too.
pub fn sync_eq_routing_with_live_sinks(sinks: &[audio::AudioSink]) {
    let hw_ids: Vec<u32> = sinks
        .iter()
        .filter(|s| !s.name.contains("NEON Parametric EQ"))
        .map(|s| s.id)
        .collect();

    let runtime_target = read_runtime_target_sink();
    let (newly_added, eq_enabled, prev_target_name, prev_target_id, live_default_hw_id) = {
        let Ok(mut st) = EQ_RUNTIME.lock() else {
            return;
        };
        let is_enabled = st.active_profile.as_ref().is_some_and(|p| p.enabled);
        let first_run = !st.hw_tracking_initialized;
        let added: Vec<u32> = if first_run {
            Vec::new()
        } else {
            hw_ids
                .iter()
                .copied()
                .filter(|id| !st.known_hw_sink_ids.contains(id))
                .collect()
        };
        st.known_hw_sink_ids = hw_ids.clone();
        st.hw_tracking_initialized = true;

        // If another process (e.g. `neon-settings`) switched the active EQ target,
        // refresh our cached target ID cleanly without respawning.
        if let Some(ref rt) = runtime_target
            && st.active_target_sink_name.as_deref() != Some(rt.as_str())
        {
            st.active_target_sink_name = Some(rt.clone());
            st.saved_hw_sink_name = Some(rt.clone());
            st.active_target_sink_id = None;
        }

        let live_def = sinks
            .iter()
            .find(|s| s.is_default && !s.name.contains("NEON Parametric EQ"))
            .map(|s| s.id);
        (
            added,
            is_enabled,
            st.active_target_sink_name.clone(),
            st.active_target_sink_id,
            live_def,
        )
    };

    if !eq_enabled {
        return;
    }

    // 1. Hot-plugged external output device (e.g. USB DAC / Bluetooth headphones) -> route EQ there!
    if let Some(&new_id) = newly_added.last() {
        info!(new_id, "Detected newly connected audio output; routing Parametric EQ to it");
        let _ = select_output_sink(new_id);
        return;
    }

    // Fast path: cached target sink ID is still plugged in and matches live default -> zero subprocesses!
    if let Some(target_id) = prev_target_id
        && hw_ids.contains(&target_id)
        && (live_default_hw_id.is_none() || live_default_hw_id == Some(target_id))
    {
        return;
    }

    // 2. Active target sink was unplugged -> fall back cleanly to best remaining physical sink.
    if let Some(ref cur_target) = prev_target_name
        && find_hw_sink_id_by_name(cur_target).is_none()
        && let Some((fallback_id, fallback_name)) = resolve_physical_sink_name()
    {
        info!(
            old = %cur_target,
            new = %fallback_name,
            "Active EQ output disconnected; falling back to available hardware sink"
        );
        let _ = select_output_sink(fallback_id);
        return;
    }

    // 3. External tool switched WirePlumber default to a different physical sink while EQ is active.
    if let Some(def_id) = live_default_hw_id
        && let Some(def_name) = find_hw_sink_name_by_id(def_id)
        && prev_target_name.as_deref() != Some(def_name.as_str())
    {
        info!(
            target = %def_name,
            "Following live default hardware sink for Parametric EQ"
        );
        let _ = select_output_sink(def_id);
    }
}

/// Applies or updates the live PipeWire Parametric EQ backend.
///
/// - When `!profile.enabled`: tears down the virtual EQ sink and restores the physical output sink.
/// - When `profile.enabled` and filter topology matches the running instance: updates parameters
///   in real time via `pw-cli set-param` with zero audio interruption.
/// - When topology changed or not running yet: spawns `pipewire -c <conf>` cleanly and routes
///   `@DEFAULT_AUDIO_SINK@` into `neon_eq_sink -> <physical_sink>`.
pub fn apply_eq_profile(profile: &EqProfile, persist: bool) -> Result<(), String> {
    let mut profile = profile.clone().sanitized();
    if persist {
        save_eq_profile(&profile);
    }

    let mut st = EQ_RUNTIME.lock().map_err(|_| "EQ mutex poisoned".to_string())?;

    let prior_eq_vol_mute = st
        .node_id
        .and_then(audio::query_node_volume)
        .or_else(|| find_eq_node_info().and_then(|(id, _)| audio::query_node_volume(id)));

    if !profile.enabled {
        let restore_vol_mute = prior_eq_vol_mute.or_else(audio::query_default_sink_volume);
        let restore_name = st
            .active_target_sink_name
            .clone()
            .or_else(read_runtime_target_sink)
            .or_else(|| st.saved_hw_sink_name.clone())
            .or(profile.target_sink_name.clone())
            .or_else(|| resolve_physical_sink_name().map(|(_, n)| n));
        stop_eq_process(&mut st);
        if let Some(hw_name) = restore_name
            && let Some(hw_id) = find_hw_sink_id_by_name(&hw_name)
        {
            if let Some((vol, muted)) = restore_vol_mute {
                let _ = audio::set_node_volume(hw_id, vol);
                let _ = audio::set_node_mute(hw_id, muted);
            }
            let _ = audio::set_default_sink_raw(hw_id);
            move_app_streams_to_sink_name(&hw_name);
        }
        st.active_profile = Some(profile);
        info!("Disabled NEON Parametric EQ virtual sink");
        return Ok(());
    }

    // Resolve the active physical output sink dynamically:
    //  1. Explicit target passed by `select_output_sink` (`!persist`, if still connected)
    //  2. Live WirePlumber default physical sink (e.g. user plugged in / selected USB DAC!)
    //  3. Shared runtime target / saved hardware sink (if still connected)
    //  4. Highest-priority physical sink (preferring USB DAC / BT over PCI laptop speakers)
    let phys_sinks = list_physical_sinks_from_pw();
    let explicit_target = if !persist {
        profile
            .target_sink_name
            .as_deref()
            .filter(|n| phys_sinks.iter().any(|p| p.node_name == *n))
            .map(str::to_string)
    } else {
        None
    };

    let preferred_name = read_runtime_target_sink().or_else(|| st.saved_hw_sink_name.clone());
    let chosen_phys = if let Some(ref explicit) = explicit_target {
        phys_sinks.iter().find(|p| &p.node_name == explicit).cloned()
    } else {
        pick_best_physical_sink(&phys_sinks, preferred_name.as_deref())
    };

    if let Some(ref phys) = chosen_phys {
        profile.target_sink_name = Some(phys.node_name.clone());
        st.saved_hw_sink_name = Some(phys.node_name.clone());
        write_runtime_target_sink(&phys.node_name);
    }
    let target_name = profile.target_sink_name.clone();
    let hw_id = chosen_phys.as_ref().map(|p| p.id);
    let hw_vol_mute = hw_id.and_then(audio::query_node_volume);

    // Verify child process is still alive if we think we're running.
    let child_alive = st
        .child
        .as_mut()
        .is_some_and(|c| matches!(c.try_wait(), Ok(None)));
    if !child_alive {
        st.child = None;
        st.node_id = None;
        st.active_target_sink_name = None;
        st.active_target_sink_id = None;
    }

    let target_matches = st.active_target_sink_name.is_some()
        && st.active_target_sink_name == target_name;
    let eq_still_default = find_current_default_physical_sink_id().is_none();

    // Fast live update via `pw-cli set-param` ONLY when topology AND target hardware sink match!
    if child_alive
        && target_matches
        && let (Some(node_id), Some(prev)) = (st.node_id, st.active_profile.as_ref())
        && prev.same_topology(&profile)
    {
        let payload = format_live_props_json(&profile);
        let id_str = node_id.to_string();
        let out = Command::new("pw-cli")
            .args(["set-param", &id_str, "Props", &payload])
            .output()
            .map_err(|e| format!("failed to run pw-cli set-param: {e}"))?;
        if out.status.success() {
            if !eq_still_default {
                let _ = audio::set_default_sink_raw(node_id);
                move_app_streams_to_sink_name(EQ_SINK_NODE_NAME);
            }
            if let Some(ref hw_name) = target_name {
                move_eq_playback_to_sink_name(hw_name);
            }
            st.active_profile = Some(profile);
            debug!(node_id, "Updated live Parametric EQ parameters via pw-cli");
            return Ok(());
        }
        warn!(
            stderr = %String::from_utf8_lossy(&out.stderr),
            "Live pw-cli set-param failed; respawning filter-chain"
        );
    }

    // Preserve effective user volume before respawning EQ (or inherit physical sink volume)
    // and set the physical sink to unity 1.00 so two volume nodes never multiply (1.5x * 1.5x).
    let effective_vol_mute = if target_matches {
        prior_eq_vol_mute.or(hw_vol_mute)
    } else {
        hw_vol_mute.or(prior_eq_vol_mute)
    };

    // Spawn or respawn PipeWire filter-chain client.
    stop_eq_process(&mut st);

    let rt_dir = eq_runtime_dir();
    fs::create_dir_all(&rt_dir).map_err(|e| format!("create runtime dir failed: {e}"))?;
    let conf_path = eq_conf_path();
    let conf_text = render_pipewire_eq_config(&profile, target_name.as_deref());
    fs::write(&conf_path, conf_text).map_err(|e| format!("write EQ config failed: {e}"))?;

    let child = Command::new("pipewire")
        .arg("-c")
        .arg(&conf_path)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| format!("failed to spawn PipeWire filter-chain: {e}"))?;

    let pid = child.id();
    let _ = fs::write(eq_pid_path(), pid.to_string());
    st.child = Some(child);

    // Wait briefly for WirePlumber / PipeWire to register the virtual EQ sink node.
    let deadline = Instant::now() + Duration::from_millis(1200);
    let mut found_id: Option<u32> = None;
    while Instant::now() < deadline {
        if let Some((node_id, _)) = find_eq_node_info() {
            found_id = Some(node_id);
            break;
        }
        thread::sleep(Duration::from_millis(45));
    }

    if let Some(node_id) = found_id {
        st.node_id = Some(node_id);
        st.active_target_sink_name = target_name.clone();
        st.active_target_sink_id = hw_id;
        if let Some(target_hw_id) = hw_id {
            let _ = audio::set_node_volume(target_hw_id, 1.0);
            let _ = audio::set_node_mute(target_hw_id, false);
        }
        if let Some((vol, muted)) = effective_vol_mute {
            let _ = audio::set_node_volume(node_id, vol);
            let _ = audio::set_node_mute(node_id, muted);
        }
        if let Some(ref hw_name) = target_name {
            move_eq_playback_to_sink_name(hw_name);
        }
        let _ = audio::set_default_sink_raw(node_id);
        move_app_streams_to_sink_name(EQ_SINK_NODE_NAME);
        info!(node_id, pid, target = ?target_name, "Activated NEON Parametric EQ sink");
    } else {
        warn!(pid, "Spawned PipeWire EQ filter-chain, waiting for node registration");
    }

    st.active_profile = Some(profile);
    Ok(())
}

/// Tears down any spawned PipeWire EQ process cleanly (called on shell shutdown).
pub fn shutdown_eq_runtime() {
    if let Ok(mut st) = EQ_RUNTIME.lock() {
        stop_eq_process(&mut st);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rbj_peaking_lowshelf_highshelf_and_pass_responses_match_dsp_theory() {
        let flat = EqBand {
            enabled: true,
            kind: EqFilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 0.0,
            q: 1.0,
        };
        assert!(band_magnitude_db(&flat, 20.0, 48_000.0).abs() < 1e-6);
        assert!(band_magnitude_db(&flat, 1000.0, 48_000.0).abs() < 1e-6);
        assert!(band_magnitude_db(&flat, 15_000.0, 48_000.0).abs() < 1e-6);

        let peak = EqBand {
            enabled: true,
            kind: EqFilterKind::Peaking,
            freq_hz: 1000.0,
            gain_db: 6.0,
            q: 2.0,
        };
        let at_center = band_magnitude_db(&peak, 1000.0, 48_000.0);
        let far_low = band_magnitude_db(&peak, 30.0, 48_000.0);
        let far_high = band_magnitude_db(&peak, 18_000.0, 48_000.0);
        assert!((at_center - 6.0).abs() < 0.05, "expected ~+6dB at center, got {at_center}");
        assert!(far_low.abs() < 0.15);
        assert!(far_high.abs() < 0.15);

        let ls = EqBand {
            enabled: true,
            kind: EqFilterKind::LowShelf,
            freq_hz: 200.0,
            gain_db: 5.0,
            q: 0.71,
        };
        assert!((band_magnitude_db(&ls, 25.0, 48_000.0) - 5.0).abs() < 0.15);
        assert!(band_magnitude_db(&ls, 10_000.0, 48_000.0).abs() < 0.1);

        let hs = EqBand {
            enabled: true,
            kind: EqFilterKind::HighShelf,
            freq_hz: 6000.0,
            gain_db: -4.0,
            q: 0.71,
        };
        assert!(band_magnitude_db(&hs, 40.0, 48_000.0).abs() < 0.1);
        assert!(band_magnitude_db(&hs, 18_000.0, 48_000.0) < -3.4);

        let hp = EqBand {
            enabled: true,
            kind: EqFilterKind::HighPass,
            freq_hz: 200.0,
            gain_db: 0.0,
            q: 0.707,
        };
        assert!(band_magnitude_db(&hp, 20.0, 48_000.0) < -30.0);
        assert!((band_magnitude_db(&hp, 200.0, 48_000.0) - (-3.01)).abs() < 0.15);
        assert!(band_magnitude_db(&hp, 5000.0, 48_000.0).abs() < 0.05);
    }

    #[test]
    fn generated_pipewire_eq_config_and_live_props_stay_valid() {
        let (_, preamp, bands) = EqProfile::preset_by_name("Harman").unwrap();
        let prof = EqProfile {
            enabled: true,
            preset_name: "Harman".into(),
            preamp_db: preamp,
            bands,
            target_sink_name: Some("alsa_output.pci-0000_00_1f.3.analog-stereo".into()),
        };

        let cfg = render_pipewire_eq_config(&prof, prof.target_sink_name.as_deref());
        assert!(cfg.contains("libpipewire-module-filter-chain"));
        assert!(cfg.contains("label = bq_lowshelf"));
        assert!(cfg.contains("label = bq_peaking"));
        assert!(cfg.contains("label = bq_highshelf"));
        assert!(cfg.contains("target.object = \"alsa_output.pci-0000_00_1f.3.analog-stereo\""));
        assert!(cfg.contains("output = \"preamp:Out\" input = \"band_1:In\""));
        assert!(cfg.contains("output = \"band_5:Out\" input = \"band_6:In\""));

        let live = format_live_props_json(&prof);
        assert!(live.starts_with("{ params = ["));
        assert!(live.contains("\"preamp:Mult\""));
        assert!(live.contains("\"band_1:Freq\" 105.00"));
        assert!(live.contains("\"band_6:Gain\" 1.600"));
    }

    #[test]
    fn topology_comparison_allows_live_param_updates_without_respawn() {
        let mut a = EqProfile::preset_flat();
        a.enabled = true;
        let mut b = a.clone();
        b.preamp_db = -3.0;
        b.bands[0].gain_db = 4.5;
        b.bands[2].freq_hz = 740.0;
        b.bands[2].q = 2.4;
        b.bands[3].enabled = false; // Peaking bypass stays Gain=0 in graph!
        assert!(a.same_topology(&b));

        let mut c = b.clone();
        c.bands[0].kind = EqFilterKind::HighPass;
        assert!(!a.same_topology(&c));
    }

    #[test]
    fn physical_sink_selection_prefers_usb_dac_and_honors_user_choice() {
        let speakers = PhysicalSinkInfo {
            id: 56,
            node_name: "alsa_output.pci-0000_00_1f.3.analog-stereo".into(),
            priority: 1009,
            is_usb_or_bt: false,
        };
        let dac = PhysicalSinkInfo {
            id: 4695,
            node_name: "alsa_output.usb-FIIO_JadeAudio_JA11_2020-02-20.analog-stereo".into(),
            priority: 1008,
            is_usb_or_bt: true,
        };
        let sinks = vec![speakers.clone(), dac.clone()];

        // 1. With no live physical default and no saved preference, USB DAC wins over PCI speakers
        //    even if PCI speakers have slightly higher raw PipeWire priority.
        let picked = pick_best_physical_sink_from(&sinks, None, None).unwrap();
        assert_eq!(picked.id, dac.id);

        // 2. If user explicitly selected speakers while USB DAC is connected, honor preferred_name.
        let picked_pref =
            pick_best_physical_sink_from(&sinks, None, Some(&speakers.node_name)).unwrap();
        assert_eq!(picked_pref.id, speakers.id);

        // 3. If WirePlumber's live default physical sink is the USB DAC, it overrides stale pref.
        let picked_live =
            pick_best_physical_sink_from(&sinks, Some(dac.id), Some(&speakers.node_name)).unwrap();
        assert_eq!(picked_live.id, dac.id);

        // 4. If preferred USB DAC is unplugged, cleanly fall back to remaining speakers.
        let picked_fallback =
            pick_best_physical_sink_from(&[speakers.clone()], None, Some(&dac.node_name)).unwrap();
        assert_eq!(picked_fallback.id, speakers.id);
    }
}
