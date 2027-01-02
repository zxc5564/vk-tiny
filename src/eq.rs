//! Zero-dependency pure-Rust audio DSP equalizer & effects engine.
//! - 10-band ISO graphic/parametric biquad cascade (Direct Form II Transposed, `f64`).
//! - Preamp + response-aware Auto-Preamp (0–100%), Bass/Treble shelves, AutoEQ profile layer
//!   (Equalizer APO `ParametricEQ` & `GraphicEQ:` parser), Bauer BS2B Crossfeed,
//!   stereo-linked DRC Compressor, and transparent peak Limiter.
//! - Zero-cost bypass when disabled or neutral, click-free coefficient smoothing,
//!   Nyquist guard (`0.45 * sample_rate`), NaN/Inf/denormal protection.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::f64::consts::PI;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Mutex;

pub const BAND_COUNT: usize = 10;
pub const BAND_FREQS: [f64; BAND_COUNT] = [
    31.25, 62.5, 125.0, 250.0, 500.0, 1000.0, 2000.0, 4000.0, 8000.0, 16000.0,
];
pub const BAND_LABELS: [&str; BAND_COUNT] = [
    "31", "62", "125", "250", "500", "1k", "2k", "4k", "8k", "16k",
];
pub const EQ_MIN_DB: f32 = -12.0;
pub const EQ_MAX_DB: f32 = 12.0;
pub const PREAMP_MIN_DB: f32 = -12.0;
pub const PREAMP_MAX_DB: f32 = 12.0;
pub const BASS_SUB_FREQ_HZ: f64 = 70.0;
pub const BASS_SUB_MAX_DB: f64 = 11.0;
pub const BASS_PUNCH_FREQ_HZ: f64 = 115.0;
pub const BASS_PUNCH_MAX_DB: f64 = 7.0;
pub const BASS_MUD_FREQ_HZ: f64 = 280.0;
pub const BASS_MUD_CUT_DB: f64 = -2.5;
pub const TREBLE_FREQ_HZ: f64 = 6_500.0;
pub const TREBLE_MAX_DB: f64 = 12.0;
pub const MAX_AUTO_EQ_FILTERS: usize = 16;

const PEAKING_Q: f64 = 1.414_213_562_373_095_1;
const SHELF_Q: f64 = 0.707_106_781_186_547_6;
const TONE_SHELF_Q: f64 = 0.58;
const BASS_PUNCH_Q: f64 = 1.15;
const BASS_MUD_Q: f64 = 1.2;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CompMode {
    #[default]
    #[serde(alias = "Light")]
    Off,
    Speech,
    Night,
    Loud,
}

impl CompMode {
    pub const ALL: [CompMode; 4] = [
        CompMode::Off,
        CompMode::Speech,
        CompMode::Night,
        CompMode::Loud,
    ];

    fn params(self) -> Option<(f64, f64, f64, f64, f64)> {
        // (threshold_db, ratio, attack_ms, release_ms, makeup_db)
        match self {
            CompMode::Off => None,
            CompMode::Speech => Some((-20.0, 3.5, 8.0, 120.0, 3.0)),
            CompMode::Night => Some((-26.0, 5.0, 6.0, 220.0, 5.5)),
            CompMode::Loud => Some((-22.0, 4.0, 5.0, 140.0, 4.5)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CrossfeedMode {
    #[default]
    Off,
    Low,
    Medium,
    High,
}

impl CrossfeedMode {
    pub const ALL: [CrossfeedMode; 4] = [
        CrossfeedMode::Off,
        CrossfeedMode::Low,
        CrossfeedMode::Medium,
        CrossfeedMode::High,
    ];

    fn params(self) -> Option<(f64, f64)> {
        // Bauer BS2B: (cutoff_hz, feed_db)
        match self {
            CrossfeedMode::Off => None,
            CrossfeedMode::Low => Some((700.0, 4.5)),
            CrossfeedMode::Medium => Some((700.0, 6.0)),
            CrossfeedMode::High => Some((650.0, 9.5)),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum EqFilterKind {
    Peaking,
    LowShelf,
    HighShelf,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqBandParam {
    pub kind: EqFilterKind,
    pub freq: f64,
    pub gain_db: f64,
    pub q: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AutoEqProfile {
    pub name: String,
    #[serde(default)]
    pub preamp_db: f64,
    #[serde(default)]
    pub filters: Vec<EqBandParam>,
}

pub struct BuiltinPreset {
    pub id: &'static str,
    pub label_ru: &'static str,
    pub label_en: &'static str,
    pub bands_db: [f32; BAND_COUNT],
}

pub const BUILTIN_PRESETS: [BuiltinPreset; 8] = [
    BuiltinPreset {
        id: "Flat",
        label_ru: "Ровный",
        label_en: "Flat",
        bands_db: [0.0; BAND_COUNT],
    },
    BuiltinPreset {
        id: "Bass Boost",
        label_ru: "Усиление баса",
        label_en: "Bass Boost",
        bands_db: [6.0, 5.0, 3.5, 1.5, 0.0, 0.0, 0.0, 0.0, 1.0, 1.5],
    },
    BuiltinPreset {
        id: "Vocal",
        label_ru: "Вокал",
        label_en: "Vocal",
        bands_db: [-2.0, -1.5, -0.5, 1.0, 3.0, 3.5, 2.5, 1.0, 0.0, -1.0],
    },
    BuiltinPreset {
        id: "Rock",
        label_ru: "Рок",
        label_en: "Rock",
        bands_db: [4.0, 3.0, 1.5, -0.5, -1.5, -0.5, 1.5, 3.0, 3.5, 3.0],
    },
    BuiltinPreset {
        id: "Electronic",
        label_ru: "Электроника",
        label_en: "Electronic",
        bands_db: [5.0, 4.0, 1.5, 0.0, -1.5, 0.5, 1.0, 2.5, 4.0, 4.5],
    },
    BuiltinPreset {
        id: "Pop",
        label_ru: "Поп",
        label_en: "Pop",
        bands_db: [-1.0, 1.5, 3.0, 3.5, 2.0, -0.5, -1.0, 0.5, 1.5, 2.0],
    },
    BuiltinPreset {
        id: "Treble",
        label_ru: "Высокие",
        label_en: "Treble",
        bands_db: [0.0, 0.0, 0.0, 0.0, 0.0, 1.0, 2.5, 4.0, 5.0, 5.5],
    },
    BuiltinPreset {
        id: "Night",
        label_ru: "Ночной",
        label_en: "Night",
        bands_db: [3.0, 2.0, 0.5, 0.0, 1.0, 1.5, 0.5, -1.0, -2.0, -2.5],
    },
];

fn default_true() -> bool {
    true
}
fn default_flat_str() -> String {
    "Flat".to_string()
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct EqProfile {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default = "default_flat_str")]
    pub preset: String,
    #[serde(default)]
    pub preamp_db: f32,
    #[serde(default)]
    pub auto_preamp_pct: u8,
    #[serde(default)]
    pub bass_pct: u8,
    #[serde(default)]
    pub treble_pct: u8,
    #[serde(default)]
    pub bands_db: [f32; BAND_COUNT],
    #[serde(default)]
    pub auto_eq_enabled: bool,
    #[serde(default)]
    pub auto_eq: Option<AutoEqProfile>,
    #[serde(default)]
    pub comp_mode: CompMode,
    #[serde(default)]
    pub crossfeed: CrossfeedMode,
    #[serde(default = "default_true")]
    pub limiter: bool,
}

impl Default for EqProfile {
    fn default() -> Self {
        Self {
            enabled: false,
            preset: default_flat_str(),
            preamp_db: 0.0,
            auto_preamp_pct: 0,
            bass_pct: 0,
            treble_pct: 0,
            bands_db: [0.0; BAND_COUNT],
            auto_eq_enabled: false,
            auto_eq: None,
            comp_mode: CompMode::Off,
            crossfeed: CrossfeedMode::Off,
            limiter: true,
        }
    }
}

impl EqProfile {
    pub fn clamp(&mut self) {
        self.preamp_db = if self.preamp_db.is_finite() {
            self.preamp_db.clamp(PREAMP_MIN_DB, PREAMP_MAX_DB)
        } else {
            0.0
        };
        self.auto_preamp_pct = self.auto_preamp_pct.min(100);
        self.bass_pct = self.bass_pct.min(100);
        self.treble_pct = self.treble_pct.min(100);
        for b in &mut self.bands_db {
            *b = if b.is_finite() {
                b.clamp(EQ_MIN_DB, EQ_MAX_DB)
            } else {
                0.0
            };
        }
        if let Some(ref mut aeq) = self.auto_eq {
            aeq.preamp_db = if aeq.preamp_db.is_finite() {
                aeq.preamp_db.clamp(-24.0, 12.0)
            } else {
                0.0
            };
            aeq.filters.truncate(MAX_AUTO_EQ_FILTERS);
            for f in &mut aeq.filters {
                f.freq = if f.freq.is_finite() {
                    f.freq.clamp(20.0, 20_000.0)
                } else {
                    1000.0
                };
                f.gain_db = if f.gain_db.is_finite() {
                    f.gain_db.clamp(-24.0, 24.0)
                } else {
                    0.0
                };
                f.q = if f.q.is_finite() {
                    f.q.clamp(0.1, 20.0)
                } else {
                    SHELF_Q
                };
            }
        }
    }

    pub fn is_effect_active(&self) -> bool {
        if !self.enabled {
            return false;
        }
        self.preamp_db.abs() > 0.01
            || self.bass_pct > 0
            || self.treble_pct > 0
            || self.bands_db.iter().any(|&b| b.abs() > 0.01)
            || (self.auto_eq_enabled
                && self
                    .auto_eq
                    .as_ref()
                    .is_some_and(|p| !p.filters.is_empty() || p.preamp_db.abs() > 0.01))
            || self.comp_mode != CompMode::Off
            || self.crossfeed != CrossfeedMode::Off
    }

    /// Updates `self.preset` to the matching built-in or user custom preset (within 0.05 dB),
    /// or `"Custom"` if none matches.
    pub fn sync_preset_name(&mut self, custom: &[CustomEqPreset]) {
        if let Some(bp) = BUILTIN_PRESETS.iter().find(|bp| {
            bp.bands_db
                .iter()
                .zip(self.bands_db.iter())
                .all(|(a, b)| (a - b).abs() < 0.05)
        }) {
            self.preset = bp.id.to_string();
        } else if let Some(cp) = custom.iter().find(|cp| {
            cp.bands_db
                .iter()
                .zip(self.bands_db.iter())
                .all(|(a, b)| (a - b).abs() < 0.05)
        }) {
            self.preset = cp.name.clone();
        } else {
            self.preset = "Custom".to_string();
        }
    }

    /// Computes combined EQ filter magnitude (dB) at `freq_hz` (`include_auto_eq` toggles AutoEQ layer).
    pub fn response_db_at(&self, freq_hz: f64, sample_rate: f64, include_auto_eq: bool) -> f64 {
        let mut mag_db = 0.0;
        let sr = sample_rate.max(8_000.0);
        if include_auto_eq && self.auto_eq_enabled {
            if let Some(ref aeq) = self.auto_eq {
                for f in &aeq.filters {
                    let c = biquad_coeffs(f.kind, f.freq, f.gain_db, f.q, sr);
                    mag_db += biquad_mag_db(&c, freq_hz, sr);
                }
            }
        }
        for i in 0..BAND_COUNT {
            let g = self.bands_db[i] as f64;
            if g.abs() < 0.01 {
                continue;
            }
            let kind = band_kind(i);
            let q = if kind == EqFilterKind::Peaking {
                PEAKING_Q
            } else {
                SHELF_Q
            };
            let c = biquad_coeffs(kind, BAND_FREQS[i], g, q, sr);
            mag_db += biquad_mag_db(&c, freq_hz, sr);
        }
        if self.bass_pct > 0 {
            let amt = self.bass_pct as f64 / 100.0;
            let sub = biquad_coeffs(
                EqFilterKind::LowShelf,
                BASS_SUB_FREQ_HZ,
                amt * BASS_SUB_MAX_DB,
                SHELF_Q,
                sr,
            );
            let punch = biquad_coeffs(
                EqFilterKind::Peaking,
                BASS_PUNCH_FREQ_HZ,
                amt * BASS_PUNCH_MAX_DB,
                BASS_PUNCH_Q,
                sr,
            );
            let mud = biquad_coeffs(
                EqFilterKind::Peaking,
                BASS_MUD_FREQ_HZ,
                amt * BASS_MUD_CUT_DB,
                BASS_MUD_Q,
                sr,
            );
            mag_db += biquad_mag_db(&sub, freq_hz, sr)
                + biquad_mag_db(&punch, freq_hz, sr)
                + biquad_mag_db(&mud, freq_hz, sr);
        }
        if self.treble_pct > 0 {
            let g = (self.treble_pct as f64 / 100.0) * TREBLE_MAX_DB;
            let c = biquad_coeffs(EqFilterKind::HighShelf, TREBLE_FREQ_HZ, g, TONE_SHELF_Q, sr);
            mag_db += biquad_mag_db(&c, freq_hz, sr);
        }
        mag_db
    }

    /// Computes AutoEQ-only magnitude (dB) at `freq_hz` for optional graph overlay.
    pub fn auto_eq_response_db_at(&self, freq_hz: f64, sample_rate: f64) -> f64 {
        let mut mag_db = 0.0;
        let sr = sample_rate.max(8_000.0);
        if self.auto_eq_enabled {
            if let Some(ref aeq) = self.auto_eq {
                for f in &aeq.filters {
                    let c = biquad_coeffs(f.kind, f.freq, f.gain_db, f.q, sr);
                    mag_db += biquad_mag_db(&c, freq_hz, sr);
                }
            }
        }
        mag_db
    }

    /// Samples combined EQ frequency response across 48 log-spaced points to compute true peak boost.
    pub fn auto_headroom_db(&self, sample_rate: f64) -> f64 {
        const POINTS: usize = 48;
        let lo = 20.0f64.ln();
        let hi = (sample_rate.max(8_000.0) * 0.45).min(20_000.0).ln();
        let mut peak_db = 0.0f64;
        for i in 0..POINTS {
            let t = i as f64 / (POINTS - 1) as f64;
            let freq = (lo + (hi - lo) * t).exp();
            let resp = self.response_db_at(freq, sample_rate, true);
            if resp > peak_db {
                peak_db = resp;
            }
        }
        if self.auto_eq_enabled {
            if let Some(ref aeq) = self.auto_eq {
                // If user already imported a negative AutoEQ preamp, count it so we don't double-attenuate.
                if aeq.preamp_db < 0.0 {
                    peak_db = (peak_db + aeq.preamp_db).max(0.0);
                }
            }
        }
        peak_db.clamp(0.0, 24.0)
    }

    /// Effective total preamp gain in dB (manual + optional AutoEQ preamp - Auto-Preamp headroom).
    pub fn effective_preamp_db(&self, sample_rate: f64) -> f64 {
        let mut db = self.preamp_db as f64;
        if self.auto_eq_enabled {
            if let Some(ref aeq) = self.auto_eq {
                db += aeq.preamp_db;
            }
        }
        if self.auto_preamp_pct > 0 {
            let head = self.auto_headroom_db(sample_rate);
            db -= head * (self.auto_preamp_pct as f64 / 100.0);
        }
        db.clamp(-30.0, 24.0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum ProfileTarget {
    #[default]
    Global,
    Device(String),
    Named(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct NamedEqProfile {
    pub name: String,
    #[serde(default)]
    pub profile: EqProfile,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct CustomEqPreset {
    pub name: String,
    #[serde(default)]
    pub bands_db: [f32; BAND_COUNT],
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EqSettings {
    #[serde(default)]
    pub selected: ProfileTarget,
    #[serde(default)]
    pub default_profile: EqProfile,
    #[serde(default)]
    pub device_profiles: HashMap<String, EqProfile>,
    #[serde(default)]
    pub named_profiles: Vec<NamedEqProfile>,
    #[serde(default)]
    pub custom_presets: Vec<CustomEqPreset>,
}

impl Default for EqSettings {
    fn default() -> Self {
        Self {
            selected: ProfileTarget::Global,
            default_profile: EqProfile::default(),
            device_profiles: HashMap::new(),
            named_profiles: Vec::new(),
            custom_presets: Vec::new(),
        }
    }
}

impl EqSettings {
    /// Returns the profile currently selected for editing & playback.
    /// A device without its own override seamlessly mirrors `default_profile`.
    pub fn active_profile(&self) -> EqProfile {
        let mut p = match &self.selected {
            ProfileTarget::Global => self.default_profile.clone(),
            ProfileTarget::Device(id) => self
                .device_profiles
                .get(id)
                .cloned()
                .unwrap_or_else(|| self.default_profile.clone()),
            ProfileTarget::Named(name) => self
                .named_profiles
                .iter()
                .find(|np| np.name == *name)
                .map(|np| np.profile.clone())
                .unwrap_or_else(|| self.default_profile.clone()),
        };
        p.clamp();
        p
    }

    /// Saves a manual edit into the currently selected target.
    /// Editing a device for the first time forks `default_profile` into a persistent override.
    pub fn save_active_profile(&mut self, mut profile: EqProfile) {
        profile.clamp();
        match &self.selected {
            ProfileTarget::Global => {
                self.default_profile = profile;
            }
            ProfileTarget::Device(id) => {
                if id.is_empty() {
                    self.default_profile = profile;
                    return;
                }
                // Drop redundant override if the edited device profile is identical to Global.
                if profile == self.default_profile {
                    self.device_profiles.remove(id);
                    return;
                }
                if self.device_profiles.len() >= 64 && !self.device_profiles.contains_key(id) {
                    if let Some(first_key) = self.device_profiles.keys().next().cloned() {
                        self.device_profiles.remove(&first_key);
                    }
                }
                self.device_profiles.insert(id.clone(), profile);
            }
            ProfileTarget::Named(name) => {
                if let Some(np) = self.named_profiles.iter_mut().find(|n| n.name == *name) {
                    np.profile = profile;
                } else {
                    self.default_profile = profile;
                }
            }
        }
    }

    /// Updates `selected` when Windows switches the default output device.
    /// If the new device has its own saved override, switch to it; otherwise keep a named
    /// profile active or fall back to `Global`.
    pub fn handle_physical_device_change(&mut self, new_device_id: &str) -> EqProfile {
        if !new_device_id.is_empty() && self.device_profiles.contains_key(new_device_id) {
            self.selected = ProfileTarget::Device(new_device_id.to_string());
        } else if matches!(self.selected, ProfileTarget::Device(_)) {
            self.selected = ProfileTarget::Global;
        }
        self.active_profile()
    }

    pub fn create_named_profile(&mut self, raw_name: &str) -> Option<String> {
        let name = raw_name.trim();
        if name.is_empty() {
            return None;
        }
        let clean: String = name.chars().take(48).collect();
        if self.named_profiles.iter().any(|n| n.name.eq_ignore_ascii_case(&clean)) {
            self.selected = ProfileTarget::Named(
                self.named_profiles
                    .iter()
                    .find(|n| n.name.eq_ignore_ascii_case(&clean))
                    .unwrap()
                    .name
                    .clone(),
            );
            return Some(clean);
        }
        if self.named_profiles.len() >= 32 {
            return None;
        }
        let mut base = self.default_profile.clone();
        base.clamp();
        self.named_profiles.push(NamedEqProfile {
            name: clean.clone(),
            profile: base,
        });
        self.selected = ProfileTarget::Named(clean.clone());
        Some(clean)
    }

    pub fn remove_device_override(&mut self, device_id: &str) -> bool {
        let removed = self.device_profiles.remove(device_id).is_some();
        if self.selected == ProfileTarget::Device(device_id.to_string()) {
            self.selected = ProfileTarget::Global;
        }
        removed
    }

    pub fn delete_named_profile(&mut self, name: &str) -> bool {
        let before = self.named_profiles.len();
        self.named_profiles.retain(|n| n.name != name);
        let removed = self.named_profiles.len() != before;
        if self.selected == ProfileTarget::Named(name.to_string()) {
            self.selected = ProfileTarget::Global;
        }
        removed
    }

    pub fn save_custom_preset(&mut self, raw_name: &str, mut bands_db: [f32; BAND_COUNT]) -> Option<String> {
        let name = raw_name.trim();
        if name.is_empty() {
            return None;
        }
        let clean: String = name.chars().take(48).collect();
        for b in &mut bands_db {
            *b = if b.is_finite() {
                b.clamp(EQ_MIN_DB, EQ_MAX_DB)
            } else {
                0.0
            };
        }
        if let Some(existing) = self
            .custom_presets
            .iter_mut()
            .find(|p| p.name.eq_ignore_ascii_case(&clean))
        {
            existing.bands_db = bands_db;
            return Some(existing.name.clone());
        }
        if self.custom_presets.len() >= 32 {
            return None;
        }
        self.custom_presets.push(CustomEqPreset {
            name: clean.clone(),
            bands_db,
        });
        Some(clean)
    }

    pub fn delete_custom_preset(&mut self, name: &str) -> bool {
        let before = self.custom_presets.len();
        self.custom_presets.retain(|p| p.name != name);
        self.custom_presets.len() != before
    }
}

/// Lock-free bridge between UI thread and audio render thread.
pub struct EqSharedState {
    active: AtomicBool,
    revision: AtomicU64,
    reset_epoch: AtomicU64,
    profile: Mutex<EqProfile>,
}

impl EqSharedState {
    pub fn new() -> Self {
        Self {
            active: AtomicBool::new(false),
            revision: AtomicU64::new(1),
            reset_epoch: AtomicU64::new(1),
            profile: Mutex::new(EqProfile::default()),
        }
    }

    pub fn set_profile(&self, mut profile: EqProfile) {
        profile.clamp();
        let active = profile.is_effect_active();
        if let Ok(mut g) = self.profile.lock() {
            *g = profile;
        }
        self.active.store(active, Ordering::Release);
        self.revision.fetch_add(1, Ordering::Release);
    }

    pub fn request_reset(&self) {
        self.reset_epoch.fetch_add(1, Ordering::Relaxed);
    }

    #[inline]
    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::Relaxed)
    }
}

impl Default for EqSharedState {
    fn default() -> Self {
        Self::new()
    }
}

#[derive(Clone, Copy)]
struct BiquadCoeffs {
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl BiquadCoeffs {
    const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };
}

#[derive(Clone, Copy)]
struct Biquad {
    cur: BiquadCoeffs,
    target: BiquadCoeffs,
    z1_l: f64,
    z2_l: f64,
    z1_r: f64,
    z2_r: f64,
    ramping: u32,
    bypass: bool,
}

impl Default for Biquad {
    fn default() -> Self {
        Self {
            cur: BiquadCoeffs::IDENTITY,
            target: BiquadCoeffs::IDENTITY,
            z1_l: 0.0,
            z2_l: 0.0,
            z1_r: 0.0,
            z2_r: 0.0,
            ramping: 0,
            bypass: true,
        }
    }
}

impl Biquad {
    fn reset_state(&mut self) {
        self.z1_l = 0.0;
        self.z2_l = 0.0;
        self.z1_r = 0.0;
        self.z2_r = 0.0;
    }

    fn set_target(&mut self, target: BiquadCoeffs, bypass: bool, smooth_frames: u32, snap: bool) {
        self.target = target;
        if snap {
            self.cur = target;
            self.ramping = 0;
            self.bypass = bypass;
        } else if !bypass || !self.bypass {
            self.bypass = false;
            self.ramping = smooth_frames.max(1);
        }
    }

    #[inline]
    fn process_stereo(&mut self, l: f64, r: f64, alpha: f64, target_bypass: bool) -> (f64, f64) {
        if self.bypass && self.ramping == 0 {
            return (l, r);
        }
        if self.ramping > 0 {
            self.ramping -= 1;
            if self.ramping == 0 {
                self.cur = self.target;
                self.bypass = target_bypass;
                if target_bypass {
                    self.reset_state();
                    return (l, r);
                }
            } else {
                self.cur.b0 += (self.target.b0 - self.cur.b0) * alpha;
                self.cur.b1 += (self.target.b1 - self.cur.b1) * alpha;
                self.cur.b2 += (self.target.b2 - self.cur.b2) * alpha;
                self.cur.a1 += (self.target.a1 - self.cur.a1) * alpha;
                self.cur.a2 += (self.target.a2 - self.cur.a2) * alpha;
            }
        }
        let c = self.cur;
        // Direct Form II Transposed
        let yl = c.b0 * l + self.z1_l;
        self.z1_l = c.b1 * l - c.a1 * yl + self.z2_l;
        self.z2_l = c.b2 * l - c.a2 * yl;

        let yr = c.b0 * r + self.z1_r;
        self.z1_r = c.b1 * r - c.a1 * yr + self.z2_r;
        self.z2_r = c.b2 * r - c.a2 * yr;

        (yl, yr)
    }
}

#[inline]
fn band_kind(idx: usize) -> EqFilterKind {
    if idx == 0 {
        EqFilterKind::LowShelf
    } else if idx == BAND_COUNT - 1 {
        EqFilterKind::HighShelf
    } else {
        EqFilterKind::Peaking
    }
}

#[inline]
fn db_to_lin(db: f64) -> f64 {
    10.0f64.powf(db / 20.0)
}

/// RBJ Audio EQ Cookbook biquad design in `f64`, with Nyquist guard (`freq >= 0.45 * sr` -> identity).
fn biquad_coeffs(kind: EqFilterKind, freq: f64, gain_db: f64, q: f64, sample_rate: f64) -> BiquadCoeffs {
    let sr = sample_rate.max(8_000.0);
    if gain_db.abs() < 0.005 || freq <= 1.0 || freq >= sr * 0.45 {
        return BiquadCoeffs::IDENTITY;
    }
    let a = 10.0f64.powf(gain_db / 40.0);
    let w0 = 2.0 * PI * freq / sr;
    let cos_w0 = w0.cos();
    let sin_w0 = w0.sin();
    let q_safe = q.clamp(0.1, 20.0);
    let alpha = sin_w0 / (2.0 * q_safe);

    let (b0, b1, b2, a0, a1, a2) = match kind {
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
    };
    if a0.abs() < 1e-18 {
        return BiquadCoeffs::IDENTITY;
    }
    BiquadCoeffs {
        b0: b0 / a0,
        b1: b1 / a0,
        b2: b2 / a0,
        a1: a1 / a0,
        a2: a2 / a0,
    }
}

fn biquad_mag_db(c: &BiquadCoeffs, freq_hz: f64, sample_rate: f64) -> f64 {
    let w = 2.0 * PI * freq_hz / sample_rate.max(8_000.0);
    let cos1 = w.cos();
    let sin1 = w.sin();
    let cos2 = (2.0 * w).cos();
    let sin2 = (2.0 * w).sin();
    let num_re = c.b0 + c.b1 * cos1 + c.b2 * cos2;
    let num_im = -(c.b1 * sin1 + c.b2 * sin2);
    let den_re = 1.0 + c.a1 * cos1 + c.a2 * cos2;
    let den_im = -(c.a1 * sin1 + c.a2 * sin2);
    let num = num_re * num_re + num_im * num_im;
    let den = (den_re * den_re + den_im * den_im).max(1e-24);
    10.0 * (num / den).max(1e-24).log10()
}

/// Real-time stereo DSP processor owned by the audio render thread (zero mutexes on hot path).
pub struct EqProcessor {
    last_rev: u64,
    last_reset: u64,
    was_bypassed: bool,
    sample_rate: u32,
    smooth_alpha: f64,
    preamp_cur: f64,
    preamp_target: f64,
    bands: [Biquad; BAND_COUNT],
    bands_bypass: [bool; BAND_COUNT],
    // Multi-stage psychoacoustic + sub-punch Bass Boost (sub shelf + kick punch - mud dip + low-band warmth)
    bass_sub: Biquad,
    bass_punch: Biquad,
    bass_mud: Biquad,
    bass_bypass: bool,
    bass_warmth_mix: f64,
    bass_lp_a0: f64,
    bass_lp_b1: f64,
    bass_lp_l: f64,
    bass_lp_r: f64,
    treble: Biquad,
    treble_bypass: bool,
    auto_eq: [Biquad; MAX_AUTO_EQ_FILTERS],
    auto_eq_bypass: [bool; MAX_AUTO_EQ_FILTERS],
    auto_eq_count: usize,
    // Bauer BS2B Crossfeed
    crossfeed_on: bool,
    xf_a0: f64,
    xf_b1: f64,
    xf_direct: f64,
    xf_cross: f64,
    xf_l: f64,
    xf_r: f64,
    // Stereo-linked DRC Compressor
    comp_on: bool,
    comp_thr_db: f64,
    comp_ratio: f64,
    comp_att: f64,
    comp_rel: f64,
    comp_makeup: f64,
    comp_env: f64,
    // Transparent peak Limiter (-0.5 dBFS)
    limiter_on: bool,
    lim_att: f64,
    lim_rel: f64,
    lim_env: f64,
}

impl Default for EqProcessor {
    fn default() -> Self {
        Self::new()
    }
}

impl EqProcessor {
    pub fn new() -> Self {
        Self {
            last_rev: 0,
            last_reset: 0,
            was_bypassed: true,
            sample_rate: 0,
            smooth_alpha: 0.002,
            preamp_cur: 1.0,
            preamp_target: 1.0,
            bands: [Biquad::default(); BAND_COUNT],
            bands_bypass: [true; BAND_COUNT],
            bass_sub: Biquad::default(),
            bass_punch: Biquad::default(),
            bass_mud: Biquad::default(),
            bass_bypass: true,
            bass_warmth_mix: 0.0,
            bass_lp_a0: 0.015,
            bass_lp_b1: 0.985,
            bass_lp_l: 0.0,
            bass_lp_r: 0.0,
            treble: Biquad::default(),
            treble_bypass: true,
            auto_eq: [Biquad::default(); MAX_AUTO_EQ_FILTERS],
            auto_eq_bypass: [true; MAX_AUTO_EQ_FILTERS],
            auto_eq_count: 0,
            crossfeed_on: false,
            xf_a0: 0.0,
            xf_b1: 0.0,
            xf_direct: 1.0,
            xf_cross: 0.0,
            xf_l: 0.0,
            xf_r: 0.0,
            comp_on: false,
            comp_thr_db: -18.0,
            comp_ratio: 1.0,
            comp_att: 0.01,
            comp_rel: 0.001,
            comp_makeup: 1.0,
            comp_env: 0.0,
            limiter_on: true,
            lim_att: 0.05,
            lim_rel: 0.001,
            lim_env: 0.0,
        }
    }

    fn reset_states(&mut self) {
        for b in &mut self.bands {
            b.reset_state();
        }
        self.bass_sub.reset_state();
        self.bass_punch.reset_state();
        self.bass_mud.reset_state();
        self.bass_lp_l = 0.0;
        self.bass_lp_r = 0.0;
        self.treble.reset_state();
        for b in &mut self.auto_eq {
            b.reset_state();
        }
        self.xf_l = 0.0;
        self.xf_r = 0.0;
        self.comp_env = 0.0;
        self.lim_env = 0.0;
        self.preamp_cur = self.preamp_target;
    }

    fn apply_profile(&mut self, p: &EqProfile, sr: u32, snap: bool) {
        let sr_f = sr.max(8_000) as f64;
        let smooth_frames = ((sr_f * 0.012) as u32).max(64);
        self.smooth_alpha = 1.0 - (-1.0 / (sr_f * 0.004)).exp();

        let preamp_db = if p.enabled {
            p.effective_preamp_db(sr_f)
        } else {
            0.0
        };
        self.preamp_target = db_to_lin(preamp_db);
        if snap {
            self.preamp_cur = self.preamp_target;
        }

        // 10-band ISO EQ
        for i in 0..BAND_COUNT {
            let g = if p.enabled { p.bands_db[i] as f64 } else { 0.0 };
            let kind = band_kind(i);
            let q = if kind == EqFilterKind::Peaking {
                PEAKING_Q
            } else {
                SHELF_Q
            };
            let bypass = g.abs() < 0.01 || BAND_FREQS[i] >= sr_f * 0.45;
            let c = if bypass {
                BiquadCoeffs::IDENTITY
            } else {
                biquad_coeffs(kind, BAND_FREQS[i], g, q, sr_f)
            };
            self.bands_bypass[i] = bypass;
            self.bands[i].set_target(c, bypass, smooth_frames, snap);
        }

        // Multi-stage Bass Boost: deep 70 Hz sub-shelf + tight 115 Hz punch - 280 Hz anti-mud dip + low-band harmonic warmth
        let bass_amt = if p.enabled { p.bass_pct as f64 / 100.0 } else { 0.0 };
        self.bass_bypass = bass_amt < 0.005;
        let sub_c = if self.bass_bypass {
            BiquadCoeffs::IDENTITY
        } else {
            biquad_coeffs(
                EqFilterKind::LowShelf,
                BASS_SUB_FREQ_HZ,
                bass_amt * BASS_SUB_MAX_DB,
                SHELF_Q,
                sr_f,
            )
        };
        let punch_c = if self.bass_bypass {
            BiquadCoeffs::IDENTITY
        } else {
            biquad_coeffs(
                EqFilterKind::Peaking,
                BASS_PUNCH_FREQ_HZ,
                bass_amt * BASS_PUNCH_MAX_DB,
                BASS_PUNCH_Q,
                sr_f,
            )
        };
        let mud_c = if self.bass_bypass {
            BiquadCoeffs::IDENTITY
        } else {
            biquad_coeffs(
                EqFilterKind::Peaking,
                BASS_MUD_FREQ_HZ,
                bass_amt * BASS_MUD_CUT_DB,
                BASS_MUD_Q,
                sr_f,
            )
        };
        self.bass_sub.set_target(sub_c, self.bass_bypass, smooth_frames, snap);
        self.bass_punch.set_target(punch_c, self.bass_bypass, smooth_frames, snap);
        self.bass_mud.set_target(mud_c, self.bass_bypass, smooth_frames, snap);
        let lp_x = (-2.0 * PI * 110.0 / sr_f).exp();
        self.bass_lp_b1 = lp_x;
        self.bass_lp_a0 = 1.0 - lp_x;
        self.bass_warmth_mix = if self.bass_bypass {
            0.0
        } else {
            bass_amt * bass_amt * 0.22
        };

        let treble_db = if p.enabled {
            (p.treble_pct as f64 / 100.0) * TREBLE_MAX_DB
        } else {
            0.0
        };
        self.treble_bypass = treble_db < 0.01 || TREBLE_FREQ_HZ >= sr_f * 0.45;
        let treble_c = if self.treble_bypass {
            BiquadCoeffs::IDENTITY
        } else {
            biquad_coeffs(EqFilterKind::HighShelf, TREBLE_FREQ_HZ, treble_db, TONE_SHELF_Q, sr_f)
        };
        self.treble
            .set_target(treble_c, self.treble_bypass, smooth_frames, snap);

        // AutoEQ profile layer
        let aeq_filters = if p.enabled && p.auto_eq_enabled {
            p.auto_eq.as_ref().map(|a| a.filters.as_slice()).unwrap_or(&[])
        } else {
            &[]
        };
        let count = aeq_filters.len().min(MAX_AUTO_EQ_FILTERS);
        self.auto_eq_count = count;
        for i in 0..MAX_AUTO_EQ_FILTERS {
            if let Some(f) = aeq_filters.get(i) {
                let bypass = f.gain_db.abs() < 0.01 || f.freq >= sr_f * 0.45;
                let c = if bypass {
                    BiquadCoeffs::IDENTITY
                } else {
                    biquad_coeffs(f.kind, f.freq, f.gain_db, f.q, sr_f)
                };
                self.auto_eq_bypass[i] = bypass;
                self.auto_eq[i].set_target(c, bypass, smooth_frames, snap);
            } else {
                self.auto_eq_bypass[i] = true;
                self.auto_eq[i].set_target(BiquadCoeffs::IDENTITY, true, smooth_frames, snap);
            }
        }

        // Bauer BS2B Crossfeed
        if let Some((fc, feed_db)) = if p.enabled { p.crossfeed.params() } else { None } {
            self.crossfeed_on = true;
            let x = (-2.0 * PI * fc / sr_f).exp();
            let feed_lin = db_to_lin(-feed_db); // attenuated crossfeed level
            let norm = 1.0 / (1.0 + feed_lin * 0.5);
            self.xf_b1 = x;
            self.xf_a0 = 1.0 - x;
            self.xf_direct = norm;
            self.xf_cross = feed_lin * norm;
        } else {
            self.crossfeed_on = false;
            self.xf_l = 0.0;
            self.xf_r = 0.0;
        }

        // Stereo-linked DRC Compressor
        if let Some((thr_db, ratio, att_ms, rel_ms, makeup_db)) =
            if p.enabled { p.comp_mode.params() } else { None }
        {
            self.comp_on = true;
            self.comp_thr_db = thr_db;
            self.comp_ratio = ratio;
            self.comp_att = 1.0 - (-1.0 / (sr_f * att_ms / 1000.0)).exp();
            self.comp_rel = 1.0 - (-1.0 / (sr_f * rel_ms / 1000.0)).exp();
            self.comp_makeup = db_to_lin(makeup_db);
        } else {
            self.comp_on = false;
            self.comp_env = 0.0;
        }

        // Transparent peak Limiter (-0.3 dBFS ≈ 0.966) with crisp release to avoid pumping.
        self.limiter_on = p.enabled && p.limiter;
        self.lim_att = 1.0 - (-1.0 / (sr_f * 0.0005)).exp();
        self.lim_rel = 1.0 - (-1.0 / (sr_f * 0.045)).exp();
    }

    #[inline]
    pub fn process_stereo(
        &mut self,
        l_in: f32,
        r_in: f32,
        vol: f32,
        sample_rate: u32,
        shared: &EqSharedState,
    ) -> (f32, f32) {
        if !shared.is_active() {
            self.was_bypassed = true;
            return (l_in * vol, r_in * vol);
        }
        let rev = shared.revision.load(Ordering::Acquire);
        let reset_ep = shared.reset_epoch.load(Ordering::Relaxed);
        let sr_changed = sample_rate != self.sample_rate;
        if rev != self.last_rev || sr_changed || self.was_bypassed {
            if let Ok(g) = shared.profile.try_lock() {
                let snap = sr_changed || self.last_rev == 0 || self.was_bypassed;
                self.sample_rate = sample_rate.max(8_000);
                self.apply_profile(&g, self.sample_rate, snap);
                if snap {
                    self.reset_states();
                }
                self.last_rev = rev;
                self.was_bypassed = false;
            }
        }
        if reset_ep != self.last_reset {
            self.last_reset = reset_ep;
            self.reset_states();
        }

        // Smooth preamp gain (~4 ms one-pole)
        if (self.preamp_target - self.preamp_cur).abs() > 1e-6 {
            self.preamp_cur += (self.preamp_target - self.preamp_cur) * self.smooth_alpha;
        } else {
            self.preamp_cur = self.preamp_target;
        }
        let mut l = l_in as f64 * self.preamp_cur;
        let mut r = r_in as f64 * self.preamp_cur;

        // 1. AutoEQ layer
        for i in 0..self.auto_eq_count {
            (l, r) = self.auto_eq[i].process_stereo(l, r, self.smooth_alpha, self.auto_eq_bypass[i]);
        }
        // 2. 10-band ISO EQ
        for i in 0..BAND_COUNT {
            (l, r) = self.bands[i].process_stereo(l, r, self.smooth_alpha, self.bands_bypass[i]);
        }
        // 3. Multi-stage Bass Boost (sub shelf + kick punch - anti-mud dip + isolated low-band warmth) & Treble
        (l, r) = self.bass_sub.process_stereo(l, r, self.smooth_alpha, self.bass_bypass);
        (l, r) = self.bass_punch.process_stereo(l, r, self.smooth_alpha, self.bass_bypass);
        (l, r) = self.bass_mud.process_stereo(l, r, self.smooth_alpha, self.bass_bypass);
        if self.bass_warmth_mix > 0.001 {
            self.bass_lp_l = self.bass_lp_a0 * l + self.bass_lp_b1 * self.bass_lp_l;
            self.bass_lp_r = self.bass_lp_a0 * r + self.bass_lp_b1 * self.bass_lp_r;
            // Warm harmonic reinforcement strictly on <110 Hz (never phase-cancels, vocals untouched!).
            let wl = (self.bass_lp_l * 1.3).tanh() * 0.85;
            let wr = (self.bass_lp_r * 1.3).tanh() * 0.85;
            l += wl * self.bass_warmth_mix;
            r += wr * self.bass_warmth_mix;
        }
        (l, r) = self.treble.process_stereo(l, r, self.smooth_alpha, self.treble_bypass);

        // 4. Bauer BS2B Crossfeed (headphone speaker-like stage)
        if self.crossfeed_on {
            self.xf_l = self.xf_a0 * l + self.xf_b1 * self.xf_l;
            self.xf_r = self.xf_a0 * r + self.xf_b1 * self.xf_r;
            let nl = self.xf_direct * l + self.xf_cross * self.xf_r;
            let nr = self.xf_direct * r + self.xf_cross * self.xf_l;
            l = nl;
            r = nr;
        }

        // 5. Stereo-linked DRC Compressor (6 dB soft knee)
        if self.comp_on {
            let peak = l.abs().max(r.abs());
            let coeff = if peak > self.comp_env {
                self.comp_att
            } else {
                self.comp_rel
            };
            self.comp_env += coeff * (peak - self.comp_env);
            let env_db = if self.comp_env > 1e-6 {
                20.0 * self.comp_env.log10()
            } else {
                -120.0
            };
            const KNEE: f64 = 6.0;
            let over = env_db - self.comp_thr_db;
            let gain_red_db = if over <= -KNEE * 0.5 {
                0.0
            } else if over >= KNEE * 0.5 {
                over * (1.0 / self.comp_ratio - 1.0)
            } else {
                let x = over + KNEE * 0.5;
                (1.0 / self.comp_ratio - 1.0) * (x * x) / (2.0 * KNEE)
            };
            let g = db_to_lin(gain_red_db) * self.comp_makeup;
            l *= g;
            r *= g;
        }

        // Apply player volume BEFORE the output limiter so boosting at <100% volume
        // genuinely raises loudness while still protecting the output from clipping at 0 dBFS.
        let v = vol.clamp(0.0, 1.0) as f64;
        l *= v;
        r *= v;

        // 6. Output peak protection:
        //    - When Limiter is ON: transparent peak limiter (-0.3 dBFS, 0.5 ms attack / 45 ms release).
        //    - Always apply memoryless soft ceiling <= 0.995 so Windows Audio Engine's CAudioLimiter
        //      never catches >1.0 float samples and pumps the mix in "waves".
        if self.limiter_on {
            const CEIL: f64 = 0.966_050_879;
            let peak = l.abs().max(r.abs());
            let coeff = if peak > self.lim_env {
                self.lim_att
            } else {
                self.lim_rel
            };
            self.lim_env += coeff * (peak - self.lim_env);
            if self.lim_env > CEIL {
                let g = CEIL / self.lim_env;
                l *= g;
                r *= g;
            }
        }
        l = soft_ceiling(l);
        r = soft_ceiling(r);

        // Flush NaN/Inf and sub-normal tails.
        if !l.is_finite() || l.abs() < 1e-20 {
            l = 0.0;
        }
        if !r.is_finite() || r.abs() < 1e-20 {
            r = 0.0;
        }
        (l as f32, r as f32)
    }
}

#[inline]
fn soft_ceiling(x: f64) -> f64 {
    let ax = x.abs();
    if ax <= 0.92 {
        x
    } else {
        // Asymptotes strictly below 0.995 so WASAPI shared-mode float never triggers CAudioLimiter.
        let excess = (ax - 0.92) / 0.075;
        let shaped = 0.92 + 0.075 * excess.tanh();
        shaped.copysign(x)
    }
}

fn parse_f64_loose(s: &str) -> Option<f64> {
    let cleaned: String = s
        .trim()
        .trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%' || c == ';')
        .replace(',', ".");
    cleaned.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Parses Equalizer APO `ParametricEQ` OR `GraphicEQ:` text (e.g. from AutoEQ / Squiglink).
pub fn parse_autoeq_text(text: &str, default_name: &str) -> Result<AutoEqProfile, String> {
    let clean = text.trim_start_matches('\u{feff}');
    let mut preamp_db = 0.0f64;
    let mut filters = Vec::new();
    let mut graphic_pts: Vec<(f64, f64)> = Vec::new();
    let mut detected_name: Option<String> = None;

    for raw_line in clean.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(comment) = line.strip_prefix('#') {
            let c = comment.trim();
            if detected_name.is_none() && !c.is_empty() && c.len() <= 64 {
                detected_name = Some(c.to_string());
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("Preamp:")
            .or_else(|| line.strip_prefix("preamp:"))
        {
            if let Some(tok) = rest.split_whitespace().next() {
                if let Some(v) = parse_f64_loose(tok) {
                    preamp_db = v.clamp(-24.0, 12.0);
                }
            }
            continue;
        }
        if let Some(rest) = line
            .strip_prefix("GraphicEQ:")
            .or_else(|| line.strip_prefix("graphiceq:"))
        {
            for pair in rest.split(';') {
                let mut it = pair.split_whitespace();
                let (Some(fs), Some(gs)) = (it.next(), it.next()) else {
                    continue;
                };
                if let (Some(f), Some(g)) = (parse_f64_loose(fs), parse_f64_loose(gs)) {
                    if (20.0..=20_000.0).contains(&f) {
                        graphic_pts.push((f, g.clamp(-24.0, 24.0)));
                    }
                }
            }
            continue;
        }
        // Equalizer APO: "Filter 1: ON PK Fc 105 Hz Gain 3.4 dB Q 0.70"
        let lower = line.to_ascii_lowercase();
        if lower.starts_with("filter") && lower.contains(':') {
            let after_colon = line.split_once(':').map(|(_, r)| r).unwrap_or("");
            let toks: Vec<&str> = after_colon.split_whitespace().collect();
            if toks.len() < 4 || !toks[0].eq_ignore_ascii_case("ON") {
                continue;
            }
            let kind = match toks[1].to_ascii_uppercase().as_str() {
                "PK" | "PEAK" | "PEAKING" => EqFilterKind::Peaking,
                "LS" | "LSC" | "LSQ" | "LOWSHELF" => EqFilterKind::LowShelf,
                "HS" | "HSC" | "HSQ" | "HIGHSHELF" => EqFilterKind::HighShelf,
                _ => continue,
            };
            let mut fc: Option<f64> = None;
            let mut gain: Option<f64> = None;
            let mut q: Option<f64> = None;
            let mut idx = 2;
            while idx + 1 < toks.len() {
                match toks[idx].to_ascii_lowercase().as_str() {
                    "fc" => fc = parse_f64_loose(toks[idx + 1]),
                    "gain" => gain = parse_f64_loose(toks[idx + 1]),
                    "q" => q = parse_f64_loose(toks[idx + 1]),
                    _ => {
                        idx += 1;
                        continue;
                    }
                }
                idx += 2;
            }
            if let (Some(f), Some(g)) = (fc, gain) {
                if filters.len() < MAX_AUTO_EQ_FILTERS && (20.0..=20_000.0).contains(&f) {
                    filters.push(EqBandParam {
                        kind,
                        freq: f,
                        gain_db: g.clamp(-24.0, 24.0),
                        q: q.unwrap_or(if kind == EqFilterKind::Peaking {
                            PEAKING_Q
                        } else {
                            SHELF_Q
                        })
                        .clamp(0.1, 20.0),
                    });
                }
            }
        }
    }

    if !filters.is_empty() {
        return Ok(AutoEqProfile {
            name: detected_name.unwrap_or_else(|| default_name.to_string()),
            preamp_db,
            filters,
        });
    }

    if graphic_pts.len() >= 2 {
        graphic_pts.sort_by(|a, b| a.0.total_cmp(&b.0));
        let mut out_filters = Vec::with_capacity(BAND_COUNT);
        for (i, &target_f) in BAND_FREQS.iter().enumerate() {
            let log_f = target_f.ln();
            let g = if target_f <= graphic_pts[0].0 {
                graphic_pts[0].1
            } else if target_f >= graphic_pts[graphic_pts.len() - 1].0 {
                graphic_pts[graphic_pts.len() - 1].1
            } else {
                let mut val = 0.0;
                for win in graphic_pts.windows(2) {
                    let (f0, g0) = win[0];
                    let (f1, g1) = win[1];
                    if target_f >= f0 && target_f <= f1 {
                        let span = (f1.ln() - f0.ln()).max(1e-9);
                        let t = ((log_f - f0.ln()) / span).clamp(0.0, 1.0);
                        val = g0 + (g1 - g0) * t;
                        break;
                    }
                }
                val
            };
            let kind = band_kind(i);
            out_filters.push(EqBandParam {
                kind,
                freq: target_f,
                gain_db: g.clamp(-24.0, 24.0),
                q: if kind == EqFilterKind::Peaking {
                    PEAKING_Q
                } else {
                    SHELF_Q
                },
            });
        }
        return Ok(AutoEqProfile {
            name: detected_name.unwrap_or_else(|| default_name.to_string()),
            preamp_db,
            filters: out_filters,
        });
    }

    Err("No valid AutoEQ / GraphicEQ filters found".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rms(xs: &[f32]) -> f64 {
        let s: f64 = xs.iter().map(|&x| (x as f64) * (x as f64)).sum();
        (s / xs.len().max(1) as f64).sqrt()
    }

    #[test]
    fn disabled_eq_is_bit_exact_bypass() {
        let shared = EqSharedState::new();
        let mut dsp = EqProcessor::new();
        let inp = (0.37f32, -0.62f32);
        assert_eq!(dsp.process_stereo(inp.0, inp.1, 1.0, 48_000, &shared), inp);
    }

    #[test]
    fn peaking_band_matches_target_gain_at_1khz() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.auto_preamp_pct = 0;
        p.limiter = false;
        p.bands_db[5] = 6.0; // 1 kHz +6 dB
        let shared = EqSharedState::new();
        shared.set_profile(p);

        let mut dsp = EqProcessor::new();
        let sr = 48_000u32;
        let mut out = Vec::new();
        for n in 0..4800 {
            let x = (2.0 * PI * 1000.0 * n as f64 / sr as f64).sin() as f32 * 0.25;
            let (yl, _) = dsp.process_stereo(x, x, 1.0, sr, &shared);
            if n >= 2400 {
                out.push(yl);
            }
        }
        let ratio_db = 20.0 * (rms(&out) / (0.25 / 2.0f64.sqrt())).log10();
        assert!((ratio_db - 6.0).abs() < 0.35, "got {ratio_db:.2} dB");
    }

    #[test]
    fn limiter_clamps_hot_signal_without_nan() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.auto_preamp_pct = 0;
        p.preamp_db = 12.0;
        p.bands_db[5] = 12.0;
        p.limiter = true;
        let shared = EqSharedState::new();
        shared.set_profile(p);

        let mut dsp = EqProcessor::new();
        let mut max_abs = 0.0f32;
        for n in 0..4800 {
            let x = (2.0 * PI * 1000.0 * n as f64 / 48_000.0).sin() as f32 * 0.9;
            let (yl, yr) = dsp.process_stereo(x, -x, 1.0, 48_000, &shared);
            assert!(yl.is_finite() && yr.is_finite());
            if n > 200 {
                max_abs = max_abs.max(yl.abs()).max(yr.abs());
            }
        }
        assert!(max_abs <= 1.0, "max_abs={max_abs}");
    }

    #[test]
    fn preamp_boosts_loud_track_at_half_volume_even_with_limiter() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.preamp_db = 6.0;
        p.limiter = true;
        let shared = EqSharedState::new();
        shared.set_profile(p);

        let mut dsp = EqProcessor::new();
        let mut out = Vec::new();
        for n in 0..4800 {
            let x = (2.0 * PI * 1000.0 * n as f64 / 48_000.0).sin() as f32 * 0.9;
            let (yl, _) = dsp.process_stereo(x, x, 0.5, 48_000, &shared);
            if n >= 2400 {
                out.push(yl);
            }
        }
        let baseline = 0.9 * 0.5 / 2.0f64.sqrt();
        let boost_db = 20.0 * (rms(&out) / baseline).log10();
        assert!(boost_db > 5.0, "expected ~+6 dB boost at 50% vol with limiter, got {boost_db:.2} dB");
    }

    #[test]
    fn parses_parametric_and_graphic_autoeq() {
        let para = "\u{feff}# WH-1000XM5\r\nPreamp: -5.4 dB\r\nFilter 1: ON LSC Fc 105 Hz Gain 4.5 dB Q 0.70\r\nFilter 2: ON PK Fc 2500 Hz Gain -3.2 dB Q 1.80\r\nFilter 3: OFF PK Fc 500 Hz Gain 5 dB Q 1.0\r\n";
        let p = parse_autoeq_text(para, "Headphones").unwrap();
        assert_eq!(p.name, "WH-1000XM5");
        assert!((p.preamp_db + 5.4).abs() < 1e-6);
        assert_eq!(p.filters.len(), 2);
        assert_eq!(p.filters[0].kind, EqFilterKind::LowShelf);
        assert_eq!(p.filters[1].kind, EqFilterKind::Peaking);

        let graphic = "GraphicEQ: 25 -2.0; 100 3.0; 1000 0.0; 10000 -1.5; 20000 -2.0";
        let g = parse_autoeq_text(graphic, "IEM").unwrap();
        assert_eq!(g.filters.len(), BAND_COUNT);
        assert!(g.filters[2].gain_db > 1.0); // 125 Hz near +3.0
    }

    #[test]
    fn crossfeed_and_compressor_operate_cleanly() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.crossfeed = CrossfeedMode::High;
        p.comp_mode = CompMode::Night;
        let shared = EqSharedState::new();
        shared.set_profile(p);

        let mut dsp = EqProcessor::new();
        let mut right_energy = 0.0f64;
        for n in 0..1024 {
            let l = if n < 64 { 0.8f32 } else { 0.0 };
            let (yl, yr) = dsp.process_stereo(l, 0.0, 1.0, 48_000, &shared);
            assert!(yl.is_finite() && yr.is_finite());
            right_energy += (yr as f64).abs();
        }
        assert!(right_energy > 0.5, "expected crossfeed bleed into right channel");
    }

    #[test]
    fn auto_headroom_accounts_for_overlapping_boosts() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.bands_db[1] = 8.0; // 62 Hz
        p.bands_db[2] = 8.0; // 125 Hz
        p.bass_pct = 50; // +6 dB @ 90 Hz
        let head = p.auto_headroom_db(48_000.0);
        assert!(head > 12.0, "expected stacked boost > 12 dB, got {head:.2}");
    }

    #[test]
    fn preamp_bass_treble_boost_measurably() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.preamp_db = 6.0;
        p.auto_preamp_pct = 0;
        p.bass_pct = 100;
        p.treble_pct = 100;
        p.limiter = false;
        let shared = EqSharedState::new();
        shared.set_profile(p);

        for (freq, min_db) in [(50.0f64, 15.0), (1000.0, 5.5), (12_000.0, 14.0)] {
            let mut dsp = EqProcessor::new();
            let mut out = Vec::new();
            for n in 0..9600 {
                let x = (2.0 * PI * freq * n as f64 / 48_000.0).sin() as f32 * 0.05;
                let (yl, _) = dsp.process_stereo(x, x, 1.0, 48_000, &shared);
                if n >= 4800 {
                    out.push(yl);
                }
            }
            let ratio_db = 20.0 * (rms(&out) / (0.05 / 2.0f64.sqrt())).log10();
            assert!(
                ratio_db >= min_db,
                "freq={freq}Hz got only {ratio_db:.2} dB (expected >= {min_db:.2})"
            );
        }
    }

    #[test]
    fn live_transition_from_default_profile_boosts_immediately() {
        let shared = EqSharedState::new();
        let mut dsp = EqProcessor::new();
        let mut p = EqProfile::default();
        assert_eq!(p.auto_preamp_pct, 0);
        p.enabled = true;
        p.bass_pct = 100;
        p.treble_pct = 100;
        p.preamp_db = 6.0;
        shared.set_profile(p);
        let mut out = Vec::new();
        for n in 0..4800 {
            let x = (2.0 * PI * 1000.0 * n as f64 / 48_000.0).sin() as f32 * 0.05;
            let (yl, _) = dsp.process_stereo(x, x, 1.0, 48_000, &shared);
            if n >= 2400 {
                out.push(yl);
            }
        }
        let ratio_db = 20.0 * (rms(&out) / (0.05 / 2.0f64.sqrt())).log10();
        assert!(ratio_db > 5.5, "got only {ratio_db:.2} dB");
    }

    #[test]
    fn rapid_drag_updates_converge_to_full_bass_and_preamp() {
        let shared = EqSharedState::new();
        let mut dsp = EqProcessor::new();
        let mut p = EqProfile::default();
        p.enabled = true;
        p.limiter = false;
        shared.set_profile(p.clone());

        // Simulate dragging Bass 0->100% and Preamp 0->+12 dB in tiny rapid updates (every 5 ms @ 48 kHz = 240 frames)
        for step in 1..=20 {
            p.bass_pct = (step * 5) as u8;
            p.preamp_db = step as f32 * 0.6;
            shared.set_profile(p.clone());
            for n in 0..240 {
                let x = (2.0 * PI * 60.0 * ((step - 1) * 240 + n) as f64 / 48_000.0).sin() as f32 * 0.02;
                let _ = dsp.process_stereo(x, x, 1.0, 48_000, &shared);
            }
        }
        // Now measure steady state at 60 Hz and 1 kHz after 50 ms
        let mut out60 = Vec::new();
        let mut out1k = Vec::new();
        for n in 0..9600 {
            let x60 = (2.0 * PI * 60.0 * n as f64 / 48_000.0).sin() as f32 * 0.02;
            let (y, _) = dsp.process_stereo(x60, x60, 1.0, 48_000, &shared);
            if n >= 4800 {
                out60.push(y);
            }
        }
        for n in 0..9600 {
            let x1k = (2.0 * PI * 1000.0 * n as f64 / 48_000.0).sin() as f32 * 0.02;
            let (y, _) = dsp.process_stereo(x1k, x1k, 1.0, 48_000, &shared);
            if n >= 4800 {
                out1k.push(y);
            }
        }
        let d60 = 20.0 * (rms(&out60) / (0.02 / 2.0f64.sqrt())).log10();
        let d1k = 20.0 * (rms(&out1k) / (0.02 / 2.0f64.sqrt())).log10();
        assert!(d60 > 18.0, "60Hz={d60:+.2}");
        assert!(d1k > 11.0, "1kHz={d1k:+.2}");
    }

    #[test]
    fn device_profiles_mirror_global_until_edited_and_named_copies_global() {
        let mut s = EqSettings::default();
        s.default_profile.enabled = true;
        s.default_profile.bass_pct = 40;

        // Device A has no override -> mirrors Global
        s.selected = ProfileTarget::Device("devA".into());
        assert_eq!(s.active_profile().bass_pct, 40);

        // First edit on Device A forks independently without changing Global
        let mut pa = s.active_profile();
        pa.bass_pct = 85;
        s.save_active_profile(pa);
        assert_eq!(s.default_profile.bass_pct, 40);
        assert_eq!(s.device_profiles.get("devA").unwrap().bass_pct, 85);

        // Changing Global no longer affects Device A
        s.default_profile.bass_pct = 10;
        assert_eq!(s.handle_physical_device_change("devA").bass_pct, 85);
        assert_eq!(s.selected, ProfileTarget::Device("devA".into()));

        // Switching to uncustomized Device B falls back to Global
        assert_eq!(s.handle_physical_device_change("devB").bass_pct, 10);
        assert_eq!(s.selected, ProfileTarget::Global);

        // Named profile copies Global and remembers its own tweaks
        let name = s.create_named_profile("Cinema").unwrap();
        assert_eq!(name, "Cinema");
        assert_eq!(s.active_profile().bass_pct, 10);
        let mut pc = s.active_profile();
        pc.bass_pct = 60;
        s.save_active_profile(pc);
        assert_eq!(s.default_profile.bass_pct, 10);
        assert_eq!(s.handle_physical_device_change("devB").bass_pct, 60);
        assert_eq!(s.selected, ProfileTarget::Named("Cinema".into()));

        // Reverting Device A removes override so selecting Device A mirrors Global again
        assert!(s.remove_device_override("devA"));
        s.selected = ProfileTarget::Device("devA".into());
        assert_eq!(s.active_profile().bass_pct, 10);
        // Physical switch from uncustomized Device A resets selection to Global
        assert_eq!(s.handle_physical_device_change("devA").bass_pct, 10);
        assert_eq!(s.selected, ProfileTarget::Global);
    }

    #[test]
    fn custom_presets_save_sync_and_delete() {
        let mut s = EqSettings::default();
        let bands = [3.0, 2.0, 1.0, 0.0, -1.0, 0.5, 1.5, 2.5, 3.0, 2.0];
        let saved = s.save_custom_preset("My V-Shape", bands).unwrap();
        assert_eq!(saved, "My V-Shape");

        let mut p = EqProfile::default();
        p.bands_db = bands;
        p.sync_preset_name(&s.custom_presets);
        assert_eq!(p.preset, "My V-Shape");

        p.bands_db = [0.0; BAND_COUNT];
        p.sync_preset_name(&s.custom_presets);
        assert_eq!(p.preset, "Flat");

        assert!(s.delete_custom_preset("My V-Shape"));
        assert!(s.custom_presets.is_empty());
    }

    #[test]
    fn multistage_bass_boosts_sub_and_punch_without_mud() {
        let mut p = EqProfile::default();
        p.enabled = true;
        p.bass_pct = 100;
        let sub_db = p.response_db_at(50.0, 48_000.0, false);
        let punch_db = p.response_db_at(115.0, 48_000.0, false);
        let mud_db = p.response_db_at(300.0, 48_000.0, false);
        let mid_db = p.response_db_at(1000.0, 48_000.0, false);
        assert!(sub_db > 9.0, "sub_db={sub_db:.2}");
        assert!(punch_db > 7.0, "punch_db={punch_db:.2}");
        assert!(mud_db < punch_db - 6.0, "mud_db={mud_db:.2} vs punch={punch_db:.2}");
        assert!(mid_db.abs() < 1.0, "mid_db={mid_db:.2}");
    }
}
