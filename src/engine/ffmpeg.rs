//! Tier-2 Universal FFmpeg Zero-Reencode Raw-Pipe Decoder (+ embedded subtitle extraction).
//! Handles FLV, RMVB, VOB, 10-bit HEVC/Hi10P, AV1, APE, DTS, RTSP/RTMP/HLS and any exotic format.

use std::io::Read;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::OnceLock;

use crate::engine::{DecodedAudio, DecodedVideo, FramePool, MediaInfo};
use crate::util::CREATE_NO_WINDOW;

struct FfmpegBins {
    ffmpeg: Option<PathBuf>,
    ffprobe: Option<PathBuf>,
}

static BINS: OnceLock<FfmpegBins> = OnceLock::new();

fn detect_bins() -> &'static FfmpegBins {
    BINS.get_or_init(|| {
        let mut cands = Vec::new();
        if let Ok(exe) = std::env::current_exe() {
            if let Some(dir) = exe.parent() {
                cands.push(dir.join("ffmpeg.exe"));
                cands.push(dir.join("codecs").join("ffmpeg.exe"));
            }
        }
        if let Ok(path_var) = std::env::var("PATH") {
            for p in path_var.split(';') {
                if !p.trim().is_empty() {
                    cands.push(PathBuf::from(p).join("ffmpeg.exe"));
                }
            }
        }
        if let Ok(local) = std::env::var("LOCALAPPDATA") {
            let l = PathBuf::from(&local);
            cands.push(l.join(r"FrameBeam\codecs\ffmpeg.exe"));
            cands.push(l.join(r"Microsoft\WinGet\Links\ffmpeg.exe"));
            let pkgs = l.join(r"Microsoft\WinGet\Packages");
            if let Ok(rd) = std::fs::read_dir(&pkgs) {
                for e in rd.flatten() {
                    let name = e.file_name().to_string_lossy().to_ascii_lowercase();
                    if name.contains("ffmpeg") {
                        if let Ok(sub) = std::fs::read_dir(e.path()) {
                            for s in sub.flatten() {
                                cands.push(s.path().join("bin").join("ffmpeg.exe"));
                            }
                        }
                    }
                }
            }
        }
        let ffmpeg = cands.into_iter().find(|p| p.is_file());
        let mut ffprobe = ffmpeg
            .as_ref()
            .and_then(|p| p.parent().map(|d| d.join("ffprobe.exe")))
            .filter(|p| p.is_file());
        if ffprobe.is_none() {
            if let Ok(path_var) = std::env::var("PATH") {
                ffprobe = path_var
                    .split(';')
                    .map(|p| PathBuf::from(p).join("ffprobe.exe"))
                    .find(|p| p.is_file());
            }
        }
        FfmpegBins { ffmpeg, ffprobe }
    })
}

pub fn available() -> bool {
    detect_bins().ffmpeg.is_some()
}

#[derive(Default)]
pub struct ProbeMeta {
    pub duration_us: i64,
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_tracks: usize,
    pub has_subtitle: bool,
    pub video_codec: String,
    pub audio_codec: String,
}

pub fn probe(target: &str) -> ProbeMeta {
    let mut meta = ProbeMeta { fps: 30.0, ..Default::default() };
    let Some(ref pb) = detect_bins().ffprobe else {
        return meta;
    };
    let Ok(out) = Command::new(pb)
        .creation_flags(CREATE_NO_WINDOW)
        .args([
            "-v",
            "quiet",
            "-show_entries",
            "format=duration:stream=codec_type,codec_name,width,height,r_frame_rate",
            "-of",
            "default=noprint_wrappers=1",
            target,
        ])
        .output()
    else {
        return meta;
    };
    let text = String::from_utf8_lossy(&out.stdout);
    let mut cur_type = "";
    let mut cur_codec = String::new();
    for raw in text.lines() {
        let Some((k, v)) = raw.trim().split_once('=') else {
            continue;
        };
        match k {
            "duration" => {
                if let Ok(sec) = v.parse::<f64>() {
                    if sec.is_finite() && sec > 0.0 {
                        meta.duration_us = (sec * 1_000_000.0) as i64;
                    }
                }
            }
            "codec_type" => {
                cur_type = match v {
                    "video" => "video",
                    "audio" => "audio",
                    "subtitle" => {
                        meta.has_subtitle = true;
                        "subtitle"
                    }
                    _ => "",
                };
                if cur_type == "video" {
                    meta.has_video = true;
                    if meta.video_codec.is_empty() && !cur_codec.is_empty() {
                        meta.video_codec = cur_codec.clone();
                    }
                } else if cur_type == "audio" {
                    meta.has_audio = true;
                    meta.audio_tracks += 1;
                    if meta.audio_codec.is_empty() && !cur_codec.is_empty() {
                        meta.audio_codec = cur_codec.clone();
                    }
                }
            }
            "codec_name" => {
                cur_codec = v.to_ascii_uppercase();
                if cur_type == "video" && meta.video_codec.is_empty() {
                    meta.video_codec = cur_codec.clone();
                } else if cur_type == "audio" && meta.audio_codec.is_empty() {
                    meta.audio_codec = cur_codec.clone();
                }
            }
            "width" if cur_type == "video" && meta.width == 0 => {
                if let Ok(w) = v.parse::<u32>() {
                    meta.width = w;
                }
            }
            "height" if cur_type == "video" && meta.height == 0 => {
                if let Ok(h) = v.parse::<u32>() {
                    meta.height = h;
                }
            }
            "r_frame_rate" if cur_type == "video" => {
                if let Some((a, b)) = v.split_once('/') {
                    if let (Ok(n), Ok(d)) = (a.parse::<f64>(), b.parse::<f64>()) {
                        if d > 0.0 && n > 0.0 {
                            meta.fps = (n / d).clamp(1.0, 120.0);
                        }
                    }
                }
            }
            _ => {}
        }
    }
    meta
}

/// Extract embedded text subtitle stream 0 (if present) into SRT text.
pub fn extract_embedded_srt(target: &str) -> Option<String> {
    let ff = detect_bins().ffmpeg.as_ref()?;
    let out = Command::new(ff)
        .creation_flags(CREATE_NO_WINDOW)
        .args(["-hide_banner", "-loglevel", "error", "-i", target, "-map", "0:s:0", "-f", "srt", "pipe:1"])
        .output()
        .ok()?;
    if out.status.success() && !out.stdout.is_empty() {
        Some(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        None
    }
}

pub struct FfmpegVideoPipe {
    child: Child,
    stdout: ChildStdout,
    pub w: u32,
    pub h: u32,
    pub fps: f64,
    start_us: i64,
    frame_idx: i64,
}

impl FfmpegVideoPipe {
    pub fn spawn(target: &str, start_us: i64, src_w: u32, src_h: u32, fps: f64) -> Result<Self, String> {
        let ff = detect_bins()
            .ffmpeg
            .as_ref()
            .ok_or_else(|| "未检测到扩展解码内核 FFmpeg".to_owned())?;
        let mut tw = src_w.max(320);
        let mut th = src_h.max(180);
        if tw > 3840 {
            th = ((th as u64 * 3840) / tw as u64) as u32;
            tw = 3840;
        }
        tw = (tw & !1).max(2);
        th = (th & !1).max(2);
        let fps_use = fps.clamp(5.0, 60.0);
        let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
        if start_us > 50_000 {
            args.push("-ss".into());
            args.push(format!("{:.3}", start_us as f64 / 1_000_000.0));
        }
        args.extend([
            "-i".into(),
            target.to_owned(),
            "-an".into(),
            "-sn".into(),
            "-vf".into(),
            format!("scale={tw}:{th}"),
            "-pix_fmt".into(),
            "bgra".into(),
            "-r".into(),
            format!("{fps_use:.3}"),
            "-f".into(),
            "rawvideo".into(),
            "pipe:1".into(),
        ]);
        let mut child = Command::new(ff)
            .creation_flags(CREATE_NO_WINDOW)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 FFmpeg 视频管线失败: {e}"))?;
        let stdout = child.stdout.take().ok_or_else(|| "stdout pipe missing".to_owned())?;
        Ok(Self { child, stdout, w: tw, h: th, fps: fps_use, start_us, frame_idx: 0 })
    }

    pub fn read_frame(&mut self) -> Option<DecodedVideo> {
        let size = (self.w as usize) * (self.h as usize) * 4;
        let mut buf = FramePool::global().checkout(size);
        let mut read = 0usize;
        while read < size {
            match self.stdout.read(&mut buf[read..]) {
                Ok(0) => return None,
                Ok(n) => read += n,
                Err(_) => return None,
            }
        }
        let pts_us = self.start_us + ((self.frame_idx as f64 / self.fps) * 1_000_000.0) as i64;
        self.frame_idx += 1;
        Some(DecodedVideo::new(pts_us, self.w, self.h, buf))
    }
}

impl Drop for FfmpegVideoPipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub struct FfmpegAudioPipe {
    child: Child,
    stdout: ChildStdout,
    start_us: i64,
    frames_read: i64,
}

impl FfmpegAudioPipe {
    pub fn spawn(target: &str, start_us: i64, audio_track_idx: usize) -> Result<Self, String> {
        let ff = detect_bins()
            .ffmpeg
            .as_ref()
            .ok_or_else(|| "未检测到 FFmpeg".to_owned())?;
        let mut args: Vec<String> = vec!["-hide_banner".into(), "-loglevel".into(), "error".into()];
        if start_us > 50_000 {
            args.push("-ss".into());
            args.push(format!("{:.3}", start_us as f64 / 1_000_000.0));
        }
        args.extend([
            "-i".into(),
            target.to_owned(),
            "-vn".into(),
            "-sn".into(),
            "-map".into(),
            format!("0:a:{audio_track_idx}?"),
            "-ar".into(),
            "48000".into(),
            "-ac".into(),
            "2".into(),
            "-f".into(),
            "f32le".into(),
            "pipe:1".into(),
        ]);
        let mut child = Command::new(ff)
            .creation_flags(CREATE_NO_WINDOW)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("启动 FFmpeg 音频管线失败: {e}"))?;
        let stdout = child.stdout.take().ok_or_else(|| "stdout pipe missing".to_owned())?;
        Ok(Self { child, stdout, start_us, frames_read: 0 })
    }

    pub fn read_chunk(&mut self) -> Option<DecodedAudio> {
        const FRAMES: usize = 2048;
        const BYTES_WANT: usize = FRAMES * 2 * 4;
        let mut raw = [0u8; BYTES_WANT];
        let mut got = 0usize;
        while got < BYTES_WANT {
            match self.stdout.read(&mut raw[got..]) {
                Ok(0) => break,
                Ok(n) => got += n,
                Err(_) => break,
            }
        }
        let complete_frames = got / 8;
        if complete_frames == 0 {
            return None;
        }
        let mut stereo = Vec::with_capacity(complete_frames * 2);
        for chunk in raw[..complete_frames * 8].chunks_exact(4) {
            stereo.push(f32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]));
        }
        let pts_us = self.start_us + (self.frames_read * 1_000_000) / 48_000;
        self.frames_read += complete_frames as i64;
        Some(DecodedAudio { pts_us, sample_rate: 48_000, stereo })
    }
}

impl Drop for FfmpegAudioPipe {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

pub fn build_media_info(meta: &ProbeMeta, audio_track_idx: usize) -> MediaInfo {
    let mut codec = String::new();
    if !meta.video_codec.is_empty() {
        codec.push_str(&meta.video_codec);
    }
    if !meta.audio_codec.is_empty() {
        if !codec.is_empty() {
            codec.push_str(" / ");
        }
        codec.push_str(&meta.audio_codec);
    }
    if codec.is_empty() {
        codec = "Universal".into();
    }
    MediaInfo {
        width: meta.width,
        height: meta.height,
        fps: meta.fps,
        duration_us: meta.duration_us,
        has_video: meta.has_video,
        has_audio: meta.has_audio,
        audio_tracks: meta.audio_tracks,
        active_audio_track: audio_track_idx,
        backend: "FFmpeg 全格式解码核",
        codec_summary: codec,
    }
}

pub fn prefer_ffmpeg_for_target(target: &str) -> bool {
    let lower = target.to_ascii_lowercase();
    if lower.starts_with("rtsp://") || lower.starts_with("rtmp://") || lower.contains(".m3u8") {
        return true;
    }
    let ext = Path::new(target)
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        ext.as_str(),
        "flv" | "f4v" | "rmvb" | "rm" | "swf" | "vob" | "tp" | "ogv" | "ape" | "tta" | "wv" | "dts" | "bik" | "dav"
    )
}
