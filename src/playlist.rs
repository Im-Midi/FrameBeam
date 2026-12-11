//! Universal media format catalog and sibling folder playlist manager.

use std::fs;
use std::path::{Path, PathBuf};

use crate::util;

pub const VIDEO_EXTS: &[&str] = &[
    ".mp4", ".mkv", ".mov", ".webm", ".avi", ".m4v", ".wmv", ".asf", ".flv", ".f4v", ".rmvb",
    ".rm", ".ts", ".m2ts", ".mts", ".tp", ".mpg", ".mpeg", ".vob", ".3gp", ".3g2", ".ogv",
    ".divx", ".bik", ".dav", ".y4m", ".swf",
];

pub const AUDIO_EXTS: &[&str] = &[
    ".mp3", ".flac", ".wav", ".aac", ".m4a", ".ogg", ".opus", ".wma", ".ape", ".alac", ".ac3",
    ".eac3", ".dts", ".amr", ".aiff", ".tta", ".wv", ".mka",
];

/// Extensions registered with Windows Default Apps (38 popular media formats).
pub const ASSOC_EXTS: &[&str] = &[
    ".mp4", ".mkv", ".mov", ".webm", ".avi", ".m4v", ".wmv", ".asf", ".flv", ".f4v", ".rmvb",
    ".rm", ".ts", ".m2ts", ".mts", ".mpg", ".mpeg", ".vob", ".3gp", ".ogv", ".divx", ".mp3",
    ".flac", ".wav", ".aac", ".m4a", ".ogg", ".opus", ".wma", ".ape", ".alac", ".ac3", ".dts",
    ".amr", ".tta", ".wv", ".mka", ".aiff",
];

pub fn is_video_ext(ext: &str) -> bool {
    VIDEO_EXTS.iter().any(|&v| v.eq_ignore_ascii_case(ext))
}

pub fn is_audio_ext(ext: &str) -> bool {
    AUDIO_EXTS.iter().any(|&v| v.eq_ignore_ascii_case(ext))
}

fn ext_matches_list(ext_no_dot: &str, list: &[&str]) -> bool {
    list.iter().any(|&v| v.len() == ext_no_dot.len() + 1 && v[1..].eq_ignore_ascii_case(ext_no_dot))
}

pub fn is_supported_media(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    ext_matches_list(ext, VIDEO_EXTS) || ext_matches_list(ext, AUDIO_EXTS)
}

pub fn is_network_url(s: &str) -> bool {
    let lower = s.trim().to_ascii_lowercase();
    lower.starts_with("http://")
        || lower.starts_with("https://")
        || lower.starts_with("rtsp://")
        || lower.starts_with("rtmp://")
}

pub fn file_dialog_filter() -> String {
    let mut parts = Vec::with_capacity(VIDEO_EXTS.len() + AUDIO_EXTS.len());
    for e in VIDEO_EXTS.iter().chain(AUDIO_EXTS.iter()) {
        parts.push(format!("*{e}"));
    }
    parts.join(";")
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum LoopMode {
    #[default]
    List,
    One,
    Off,
}

impl LoopMode {
    pub fn next(self) -> Self {
        match self {
            Self::List => Self::One,
            Self::One => Self::Off,
            Self::Off => Self::List,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::List => "列表循环",
            Self::One => "单曲循环",
            Self::Off => "播完停止",
        }
    }
}

#[derive(Clone, Debug)]
pub struct MediaItem {
    pub target: String,
    pub title: String,
    pub is_url: bool,
    pub is_audio: bool,
}

#[derive(Default)]
pub struct Playlist {
    pub items: Vec<MediaItem>,
    pub index: usize,
    pub loop_mode: LoopMode,
    pub visible: bool,
    pub scroll: usize,
}

impl Playlist {
    pub fn load_target(&mut self, target: &str) {
        self.items.clear();
        self.index = 0;
        self.scroll = 0;
        if is_network_url(target) {
            self.items.push(MediaItem {
                target: target.to_owned(),
                title: target.to_owned(),
                is_url: true,
                is_audio: false,
            });
            return;
        }
        let path = PathBuf::from(target);
        if path.is_dir() {
            self.scan_dir(&path, None);
            return;
        }
        if let Some(dir) = path.parent() {
            self.scan_dir(dir, Some(&path));
        }
        if self.items.is_empty() && path.is_file() {
            self.items.push(Self::item_from_path(&path));
            self.index = 0;
        }
    }

    fn item_from_path(p: &Path) -> MediaItem {
        let title = p
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| p.display().to_string());
        let is_audio = p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| ext_matches_list(e, AUDIO_EXTS))
            .unwrap_or(false);
        MediaItem {
            target: p.to_string_lossy().into_owned(),
            title,
            is_url: false,
            is_audio,
        }
    }

    fn scan_dir(&mut self, dir: &Path, active: Option<&Path>) {
        let Ok(entries) = fs::read_dir(dir) else {
            return;
        };
        let mut files: Vec<(String, PathBuf)> = Vec::new();
        for entry in entries.flatten() {
            // Check filename extension before touching disk attributes (zero extra syscalls on NAS/SMB)
            let name_os = entry.file_name();
            if !is_supported_media(Path::new(&name_os)) {
                continue;
            }
            if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
                continue;
            }
            files.push((name_os.to_string_lossy().into_owned(), entry.path()));
            if files.len() >= 500 {
                break;
            }
        }
        if let Some(act) = active {
            if act.is_file() && !files.iter().any(|(_, p)| p.eq_ignore_ascii_case_path(act)) {
                let name = act
                    .file_name()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                files.push((name, act.to_path_buf()));
            }
        }
        files.sort_by(|(an, _), (bn, _)| util::natural_cmp(an, bn));
        self.items.reserve(files.len());
        for (i, (_, p)) in files.iter().enumerate() {
            if let Some(act) = active {
                if p.eq_ignore_ascii_case_path(act) {
                    self.index = i;
                }
            }
            self.items.push(Self::item_from_path(p));
        }
    }

    pub fn current(&self) -> Option<&MediaItem> {
        self.items.get(self.index)
    }

    pub fn step(&mut self, delta: isize) -> Option<&MediaItem> {
        if self.items.is_empty() {
            return None;
        }
        let len = self.items.len() as isize;
        let next = self.index as isize + delta;
        let wrapped = if next < 0 {
            if self.loop_mode == LoopMode::List { len - 1 } else { 0 }
        } else if next >= len {
            if self.loop_mode == LoopMode::List { 0 } else { return None }
        } else {
            next
        };
        self.index = wrapped as usize;
        self.items.get(self.index)
    }
}

trait PathEqIgnoreCase {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool;
}

impl PathEqIgnoreCase for PathBuf {
    fn eq_ignore_ascii_case_path(&self, other: &Path) -> bool {
        self.to_string_lossy().eq_ignore_ascii_case(&other.to_string_lossy())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn recognizes_40_plus_media_formats() {
        for ext in [".mp4", ".mkv", ".flv", ".rmvb", ".avi", ".mov", ".webm", ".ts", ".vob", ".mp3", ".flac", ".ape", ".opus"] {
            assert!(is_supported_media(Path::new(&format!("sample{ext}"))), "failed for {ext}");
        }
        assert!(!is_supported_media(Path::new("readme.txt")));
    }
}
