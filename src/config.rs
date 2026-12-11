//! Lightweight TOML-subset settings, resume timestamps, and bookmarks.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use crate::util;

pub const APP_NAME_ZH: &str = "帧光播放器";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum AspectMode {
    Auto,
    R16x9,
    R4x3,
    R21x9,
    R1x1,
    Stretch,
}

impl AspectMode {
    pub fn next(self) -> Self {
        match self {
            Self::Auto => Self::R16x9,
            Self::R16x9 => Self::R4x3,
            Self::R4x3 => Self::R21x9,
            Self::R21x9 => Self::R1x1,
            Self::R1x1 => Self::Stretch,
            Self::Stretch => Self::Auto,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Auto => "原始比例",
            Self::R16x9 => "16:9",
            Self::R4x3 => "4:3",
            Self::R21x9 => "21:9",
            Self::R1x1 => "1:1",
            Self::Stretch => "铺满窗口",
        }
    }

    pub fn ratio(self) -> Option<f32> {
        match self {
            Self::Auto | Self::Stretch => None,
            Self::R16x9 => Some(16.0 / 9.0),
            Self::R4x3 => Some(4.0 / 3.0),
            Self::R21x9 => Some(21.0 / 9.0),
            Self::R1x1 => Some(1.0),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ChannelMode {
    Stereo,
    LeftOnly,
    RightOnly,
    MonoMix,
}

impl ChannelMode {
    pub fn next(self) -> Self {
        match self {
            Self::Stereo => Self::LeftOnly,
            Self::LeftOnly => Self::RightOnly,
            Self::RightOnly => Self::MonoMix,
            Self::MonoMix => Self::Stereo,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Stereo => "立体声",
            Self::LeftOnly => "仅左声道",
            Self::RightOnly => "仅右声道",
            Self::MonoMix => "单声道混合",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum EqPreset {
    Flat,
    ClearVoice,
    BassBoost,
}

impl EqPreset {
    pub fn next(self) -> Self {
        match self {
            Self::Flat => Self::ClearVoice,
            Self::ClearVoice => Self::BassBoost,
            Self::BassBoost => Self::Flat,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Flat => "原声直通",
            Self::ClearVoice => "人声教学增强",
            Self::BassBoost => "低音增强",
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Backdrop {
    None,
    Graphite,
    Ocean,
    Sunset,
    Snow,
    Forest,
    Rose,
    Lavender,
    Sky,
}

impl Backdrop {
    pub const ALL: [Backdrop; 9] = [
        Self::None,
        Self::Graphite,
        Self::Ocean,
        Self::Sunset,
        Self::Snow,
        Self::Forest,
        Self::Rose,
        Self::Lavender,
        Self::Sky,
    ];

    pub fn code(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Graphite => "graphite",
            Self::Ocean => "ocean",
            Self::Sunset => "sunset",
            Self::Snow => "snow",
            Self::Forest => "forest",
            Self::Rose => "rose",
            Self::Lavender => "lavender",
            Self::Sky => "sky",
        }
    }

    pub fn from_code(s: &str) -> Self {
        match s.trim() {
            "graphite" => Self::Graphite,
            "ocean" => Self::Ocean,
            "sunset" => Self::Sunset,
            "snow" => Self::Snow,
            "forest" => Self::Forest,
            "rose" => Self::Rose,
            "lavender" => Self::Lavender,
            "sky" => Self::Sky,
            _ => Self::None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::None => "无背景",
            Self::Graphite => "石墨",
            Self::Ocean => "海洋",
            Self::Sunset => "日落",
            Self::Snow => "雪白",
            Self::Forest => "森林",
            Self::Rose => "玫瑰",
            Self::Lavender => "薰衣草",
            Self::Sky => "天青",
        }
    }

    pub fn next(self) -> Self {
        let idx = Self::ALL.iter().position(|&b| b == self).unwrap_or(0);
        Self::ALL[(idx + 1) % Self::ALL.len()]
    }

    pub fn colors(self) -> Option<(u32, u32)> {
        match self {
            Self::None => None,
            Self::Graphite => Some((0xFF2A_2E37, 0xFF15_171C)),
            Self::Ocean => Some((0xFF20_3A5C, 0xFF0B_1A2E)),
            Self::Sunset => Some((0xFFE7_9A6B, 0xFF6E_3A6B)),
            Self::Snow => Some((0xFFF5_F7FB, 0xFFDA_E0EA)),
            Self::Forest => Some((0xFF2F_5D40, 0xFF10_2A1C)),
            Self::Rose => Some((0xFFD8_7A93, 0xFF6B_2740)),
            Self::Lavender => Some((0xFF8E_7CC9, 0xFF3F_3273)),
            Self::Sky => Some((0xFFBF_D9F2, 0xFF8F_B8E0)),
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub volume_pct: i32,
    pub muted: bool,
    pub speed: f64,
    pub auto_annot_on_pause: bool,
    pub shot_backdrop: Backdrop,
    pub watermark: bool,
    pub sub_scale: f32,
    pub sub_pos_pct: i32,
    pub always_on_top: bool,
    pub prefer_ffmpeg: bool,
    pub resume_enabled: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            volume_pct: 100,
            muted: false,
            speed: 1.0,
            auto_annot_on_pause: true,
            shot_backdrop: Backdrop::Ocean,
            watermark: false,
            sub_scale: 1.0,
            sub_pos_pct: 88,
            always_on_top: false,
            prefer_ffmpeg: false,
            resume_enabled: true,
        }
    }
}

impl Config {
    pub fn file_path() -> PathBuf {
        util::data_dir().join("framebeam.toml")
    }

    pub fn load() -> Self {
        Self::load_from(&Self::file_path())
    }

    pub fn load_from(path: &Path) -> Self {
        let mut cfg = Self::default();
        let Ok(raw) = fs::read_to_string(path) else {
            return cfg;
        };
        for line in raw.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let k = k.trim();
            let v = v.trim().trim_matches('"');
            match k {
                "volume_pct" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.volume_pct = n.clamp(0, 300);
                    }
                }
                "muted" => cfg.muted = v == "true",
                "speed" => {
                    if let Ok(n) = v.parse::<f64>() {
                        cfg.speed = n.clamp(0.25, 4.0);
                    }
                }
                "auto_annot_on_pause" => cfg.auto_annot_on_pause = v == "true",
                "shot_backdrop" => cfg.shot_backdrop = Backdrop::from_code(v),
                "watermark" => cfg.watermark = v == "true",
                "sub_scale" => {
                    if let Ok(n) = v.parse::<f32>() {
                        cfg.sub_scale = n.clamp(0.6, 2.2);
                    }
                }
                "sub_pos_pct" => {
                    if let Ok(n) = v.parse::<i32>() {
                        cfg.sub_pos_pct = n.clamp(55, 96);
                    }
                }
                "always_on_top" => cfg.always_on_top = v == "true",
                "prefer_ffmpeg" => cfg.prefer_ffmpeg = v == "true",
                "resume_enabled" => cfg.resume_enabled = v == "true",
                _ => {}
            }
        }
        cfg
    }

    pub fn save(&self) {
        self.save_to(&Self::file_path());
    }

    pub fn save_to(&self, path: &Path) {
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let body = format!(
            "volume_pct = {}\nmuted = {}\nspeed = {:.2}\nauto_annot_on_pause = {}\nshot_backdrop = \"{}\"\nwatermark = {}\nsub_scale = {:.2}\nsub_pos_pct = {}\nalways_on_top = {}\nprefer_ffmpeg = {}\nresume_enabled = {}\n",
            self.volume_pct,
            self.muted,
            self.speed,
            self.auto_annot_on_pause,
            self.shot_backdrop.code(),
            self.watermark,
            self.sub_scale,
            self.sub_pos_pct,
            self.always_on_top,
            self.prefer_ffmpeg,
            self.resume_enabled,
        );
        let _ = fs::write(path, body);
    }
}

#[derive(Clone, Debug)]
pub struct Bookmark {
    pub sec: f64,
    pub label: String,
}

#[derive(Default)]
pub struct HistoryStore {
    pub resume: BTreeMap<String, f64>,
    pub bookmarks: BTreeMap<String, Vec<Bookmark>>,
}

impl HistoryStore {
    fn resume_path() -> PathBuf {
        util::data_dir().join("resume.tsv")
    }

    fn bookmarks_path() -> PathBuf {
        util::data_dir().join("bookmarks.tsv")
    }

    pub fn load() -> Self {
        let mut h = Self::default();
        if let Ok(raw) = fs::read_to_string(Self::resume_path()) {
            for line in raw.lines() {
                if let Some((sec_s, path)) = line.split_once('\t') {
                    if let Ok(sec) = sec_s.parse::<f64>() {
                        if sec > 0.5 && sec.is_finite() {
                            h.resume.insert(path.to_lowercase(), sec);
                        }
                    }
                }
            }
        }
        if let Ok(raw) = fs::read_to_string(Self::bookmarks_path()) {
            for line in raw.lines() {
                let mut parts = line.splitn(3, '\t');
                if let (Some(path), Some(sec_s), Some(label)) = (parts.next(), parts.next(), parts.next()) {
                    if let Ok(sec) = sec_s.parse::<f64>() {
                        h.bookmarks
                            .entry(path.to_lowercase())
                            .or_default()
                            .push(Bookmark { sec, label: label.to_owned() });
                    }
                }
            }
        }
        h
    }

    pub fn set_resume(&mut self, key: &str, sec: f64, duration: f64) {
        let norm = key.to_lowercase();
        if duration > 0.0 && (sec < 3.0 || sec > duration - 4.0) {
            self.resume.remove(&norm);
        } else if sec >= 3.0 {
            self.resume.insert(norm, sec);
        }
        self.save_resume();
    }

    pub fn get_resume(&self, key: &str) -> Option<f64> {
        self.resume.get(&key.to_lowercase()).copied()
    }

    pub fn add_bookmark(&mut self, key: &str, sec: f64, label: String) {
        let entry = self.bookmarks.entry(key.to_lowercase()).or_default();
        entry.push(Bookmark { sec, label });
        entry.sort_by(|a, b| a.sec.partial_cmp(&b.sec).unwrap_or(std::cmp::Ordering::Equal));
        self.save_bookmarks();
    }

    pub fn bookmarks_for(&self, key: &str) -> &[Bookmark] {
        self.bookmarks
            .get(&key.to_lowercase())
            .map(|v| v.as_slice())
            .unwrap_or(&[])
    }

    fn save_resume(&self) {
        let path = Self::resume_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut out = String::new();
        for (k, v) in self.resume.iter().take(500) {
            out.push_str(&format!("{v:.2}\t{k}\n"));
        }
        let _ = fs::write(path, out);
    }

    fn save_bookmarks(&self) {
        let path = Self::bookmarks_path();
        if let Some(dir) = path.parent() {
            let _ = fs::create_dir_all(dir);
        }
        let mut out = String::new();
        for (k, list) in &self.bookmarks {
            for b in list {
                let clean = b.label.replace(['\t', '\r', '\n'], " ");
                out.push_str(&format!("{k}\t{:.2}\t{clean}\n", b.sec));
            }
        }
        let _ = fs::write(path, out);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn config_roundtrip() {
        let dir = std::env::temp_dir().join(format!("fb-cfg-{}", std::process::id()));
        let p = dir.join("framebeam.toml");
        let cfg = Config {
            volume_pct: 185,
            speed: 1.5,
            shot_backdrop: Backdrop::Sunset,
            watermark: true,
            ..Default::default()
        };
        cfg.save_to(&p);
        let loaded = Config::load_from(&p);
        assert_eq!(loaded.volume_pct, 185);
        assert!((loaded.speed - 1.5).abs() < 0.01);
        assert_eq!(loaded.shot_backdrop, Backdrop::Sunset);
        assert!(loaded.watermark);
        let _ = fs::remove_dir_all(dir);
    }
}
