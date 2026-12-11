//! Multi-format subtitle engine: SRT, WebVTT, ASS/SSA, and LRC with automatic
//! UTF-8 / UTF-16 / GBK (CP936) charset detection and millisecond sync offset.

use std::fs;
use std::path::{Path, PathBuf};

use crate::util;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Cue {
    pub start_ms: i64,
    pub end_ms: i64,
    pub text: String,
}

#[derive(Clone, Default)]
pub struct SubtitleTrack {
    pub name: String,
    pub cues: Vec<Cue>,
    max_end_ms: Vec<i64>,
    pub visible: bool,
    pub offset_ms: i64,
}

impl SubtitleTrack {
    pub fn load_file(path: &Path) -> Result<Self, String> {
        let bytes = fs::read(path).map_err(|e| format!("读取字幕失败: {e}"))?;
        if bytes.len() > 8 * 1024 * 1024 {
            return Err("字幕文件超过 8 MB".into());
        }
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let text = util::decode_text_auto(&bytes);
        let name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "subtitle".into());
        Self::parse(&name, &ext, &text)
    }

    pub fn parse(name: &str, ext: &str, content: &str) -> Result<Self, String> {
        let mut cues = match ext {
            "ass" | "ssa" => parse_ass(content),
            "lrc" => parse_lrc(content),
            _ => parse_srt_vtt(content),
        };
        cues.sort_by_key(|c| c.start_ms);
        let mut max_end_ms = Vec::with_capacity(cues.len());
        let mut cur_max = i64::MIN;
        for c in &cues {
            cur_max = cur_max.max(c.end_ms);
            max_end_ms.push(cur_max);
        }
        Ok(Self {
            name: name.to_owned(),
            cues,
            max_end_ms,
            visible: true,
            offset_ms: 0,
        })
    }

    pub fn active_at(&self, time_ms: i64) -> Option<String> {
        if !self.visible || self.cues.is_empty() {
            return None;
        }
        let t = time_ms + self.offset_ms;
        // Binary search to first cue with start_ms > t, then walk backwards using prefix max_end_ms.
        let idx = self.cues.partition_point(|c| c.start_ms <= t);
        let mut lines = Vec::new();
        let mut i = idx;
        while i > 0 {
            i -= 1;
            if self.max_end_ms[i] < t {
                break;
            }
            let cue = &self.cues[i];
            if t >= cue.start_ms && t <= cue.end_ms {
                lines.push(cue.text.as_str());
            }
        }
        if lines.is_empty() {
            None
        } else {
            lines.reverse();
            Some(lines.join("\n"))
        }
    }
}

pub fn find_matching_subtitle(media_path: &Path) -> Option<PathBuf> {
    let dir = media_path.parent()?;
    let stem = media_path.file_stem()?.to_string_lossy().to_lowercase();
    let entries = fs::read_dir(dir).ok()?;
    let mut best: Option<(u8, PathBuf)> = None;
    for entry in entries.flatten() {
        let name_os = entry.file_name();
        let name_p = Path::new(&name_os);
        let Some(ext) = name_p.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        let prio = if ext.eq_ignore_ascii_case("srt") {
            1
        } else if ext.eq_ignore_ascii_case("ass") {
            2
        } else if ext.eq_ignore_ascii_case("vtt") {
            3
        } else if ext.eq_ignore_ascii_case("ssa") {
            4
        } else if ext.eq_ignore_ascii_case("lrc") {
            5
        } else {
            continue;
        };
        if !entry.file_type().map(|ft| ft.is_file()).unwrap_or(false) {
            continue;
        }
        let sub_stem = name_p
            .file_stem()
            .map(|s| s.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        let exact = sub_stem == stem;
        let tagged = !exact && sub_stem.starts_with(&stem) && sub_stem.as_bytes().get(stem.len()) == Some(&b'.');
        if !exact && !tagged {
            continue;
        }
        let score = prio + if exact { 0 } else { 10 };
        if best.as_ref().map(|(s, _)| score < *s).unwrap_or(true) {
            best = Some((score, entry.path()));
        }
    }
    best.map(|(_, p)| p)
}

fn parse_ts(s: &str) -> Option<i64> {
    let s = s.split_whitespace().next()?;
    let (main, frac) = match s.split_once(',').or_else(|| s.split_once('.')) {
        Some((a, b)) => (a, b),
        None => (s, "0"),
    };
    let nums: Vec<i64> = main.split(':').filter_map(|p| p.trim().parse::<i64>().ok()).collect();
    let (h, m, sec) = match nums.as_slice() {
        [h, m, sec] => (*h, *m, *sec),
        [m, sec] => (0, *m, *sec),
        _ => return None,
    };
    let mut ms_str = frac.chars().take_while(|c| c.is_ascii_digit()).collect::<String>();
    while ms_str.len() < 3 {
        ms_str.push('0');
    }
    ms_str.truncate(3);
    let ms = ms_str.parse::<i64>().unwrap_or(0);
    Some(((h * 3600 + m * 60 + sec) * 1000) + ms)
}

fn strip_html_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut in_tag = false;
    for ch in s.chars() {
        match ch {
            '<' => in_tag = true,
            '>' if in_tag => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out
}

fn strip_ass_tags(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut depth = 0usize;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '{' {
            depth += 1;
        } else if ch == '}' && depth > 0 {
            depth -= 1;
        } else if depth == 0 {
            if ch == '\\' {
                match chars.peek().copied() {
                    Some('N') | Some('n') => {
                        chars.next();
                        out.push('\n');
                    }
                    Some('h') => {
                        chars.next();
                        out.push(' ');
                    }
                    _ => out.push(ch),
                }
            } else {
                out.push(ch);
            }
        }
    }
    out
}

fn parse_srt_vtt(s: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    let mut block: Vec<&str> = Vec::with_capacity(6);
    let flush = |block: &mut Vec<&str>, cues: &mut Vec<Cue>| {
        if block.is_empty() {
            return;
        }
        let first = block[0];
        if !first.starts_with("WEBVTT") && !first.starts_with("NOTE") {
            let (timing, body_start) = if first.contains("-->") {
                (Some(first), 1)
            } else if block.len() >= 2 && block[1].contains("-->") {
                (Some(block[1]), 2)
            } else {
                (None, 0)
            };
            if let Some(timing) = timing {
                if let Some((a, b)) = timing.split_once("-->") {
                    if let (Some(start_ms), Some(end_ms)) = (parse_ts(a), parse_ts(b)) {
                        let mut text = String::new();
                        for l in &block[body_start..] {
                            let clean = strip_html_tags(l);
                            let clean = clean.trim();
                            if !clean.is_empty() {
                                if !text.is_empty() {
                                    text.push('\n');
                                }
                                text.push_str(clean);
                            }
                        }
                        if !text.is_empty() {
                            cues.push(Cue { start_ms, end_ms, text });
                        }
                    }
                }
            }
        }
        block.clear();
    };
    for raw in s.lines() {
        let line = raw.trim();
        if line.is_empty() {
            flush(&mut block, &mut cues);
        } else {
            block.push(line);
        }
    }
    flush(&mut block, &mut cues);
    cues
}

fn parse_ass(s: &str) -> Vec<Cue> {
    let mut cues = Vec::new();
    for line in s.lines() {
        let line = line.trim();
        let Some(rest) = line.strip_prefix("Dialogue:") else {
            continue;
        };
        let parts: Vec<&str> = rest.splitn(10, ',').collect();
        if parts.len() < 10 {
            continue;
        }
        let (Some(start_ms), Some(end_ms)) = (parse_ts(parts[1]), parse_ts(parts[2])) else {
            continue;
        };
        let text = strip_ass_tags(parts[9]).trim().to_owned();
        if !text.is_empty() {
            cues.push(Cue { start_ms, end_ms, text });
        }
    }
    cues
}

fn parse_lrc(s: &str) -> Vec<Cue> {
    let mut pts: Vec<(i64, String)> = Vec::new();
    for line in s.lines() {
        let mut cur = line.trim();
        let mut times = Vec::new();
        while let Some(rest) = cur.strip_prefix('[') {
            let Some((tag, after)) = rest.split_once(']') else {
                break;
            };
            if let Some(ms) = parse_ts(tag) {
                times.push(ms);
            }
            cur = after.trim_start();
        }
        if !cur.is_empty() {
            for t in times {
                pts.push((t, cur.to_owned()));
            }
        }
    }
    pts.sort_by_key(|(t, _)| *t);
    let mut cues = Vec::with_capacity(pts.len());
    for i in 0..pts.len() {
        let start_ms = pts[i].0;
        let end_ms = if i + 1 < pts.len() {
            pts[i + 1].0.max(start_ms + 500)
        } else {
            start_ms + 5000
        };
        cues.push(Cue { start_ms, end_ms, text: pts[i].1.clone() });
    }
    cues
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_srt_ass_and_offset() {
        let srt = "1\n00:00:01,000 --> 00:00:03,500\n<b>你好，帧光</b>\n\n";
        let mut tr = SubtitleTrack::parse("demo.srt", "srt", srt).unwrap();
        assert_eq!(tr.active_at(1500).as_deref(), Some("你好，帧光"));
        tr.offset_ms = -1000;
        assert_eq!(tr.active_at(1500), None);
        assert_eq!(tr.active_at(2500).as_deref(), Some("你好，帧光"));

        let ass = "[Events]\nDialogue: 0,0:00:02.00,0:00:05.00,Default,,0,0,0,,{\\an8}第一行\\N第二行\n";
        let ta = SubtitleTrack::parse("demo.ass", "ass", ass).unwrap();
        assert_eq!(ta.active_at(3000).as_deref(), Some("第一行\n第二行"));
    }
}
