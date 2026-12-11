//! Unified dual-engine player controller: GPU Media Foundation + Universal FFmpeg fallback,
//! master A/V sync clock, color LUT (Brightness/Contrast/Saturation), rotation/mirror, and A-B loop.

pub mod audio_out;
pub mod ffmpeg;
pub mod mf;

use std::collections::VecDeque;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};

use crate::config::{ChannelMode, EqPreset};
use crate::engine::audio_out::{AudioChunk, AudioOut};
use crate::engine::ffmpeg::{FfmpegAudioPipe, FfmpegVideoPipe};
use crate::engine::mf::MfDecoder;

/// Lock-light recycled BGRA buffer pool: eliminates 500 MB/s - 2 GB/s VirtualAlloc +
/// Windows kernel 4KB page-zeroing fault churn during 1080p/4K playback.
pub struct FramePool(Mutex<Vec<Vec<u8>>>);

impl FramePool {
    pub fn global() -> &'static Arc<Self> {
        static POOL: OnceLock<Arc<FramePool>> = OnceLock::new();
        POOL.get_or_init(|| Arc::new(FramePool(Mutex::new(Vec::with_capacity(10)))))
    }

    pub fn checkout(self: &Arc<Self>, len: usize) -> FrameBuf {
        let mut vec = if let Ok(mut q) = self.0.lock() {
            if let Some(pos) = q.iter().position(|v| v.capacity() >= len) {
                q.swap_remove(pos)
            } else {
                q.pop().unwrap_or_default()
            }
        } else {
            Vec::new()
        };
        if vec.capacity() < len {
            vec.clear();
            vec.reserve_exact(len);
        }
        // Safety: all callers immediately overwrite 100% of `0..len` bytes (NV12/RGB32/FFmpeg pipe).
        #[allow(clippy::uninit_vec)]
        unsafe {
            vec.set_len(len);
        }
        FrameBuf { data: vec, pool: Some(Arc::clone(self)) }
    }
}

pub struct FrameBuf {
    data: Vec<u8>,
    pool: Option<Arc<FramePool>>,
}

impl Clone for FrameBuf {
    fn clone(&self) -> Self {
        let mut out = FramePool::global().checkout(self.data.len());
        out.data.copy_from_slice(&self.data);
        out
    }
}

impl Deref for FrameBuf {
    type Target = [u8];
    #[inline]
    fn deref(&self) -> &[u8] {
        &self.data
    }
}

impl DerefMut for FrameBuf {
    #[inline]
    fn deref_mut(&mut self) -> &mut [u8] {
        &mut self.data
    }
}

impl Drop for FrameBuf {
    fn drop(&mut self) {
        if let Some(pool) = self.pool.take() {
            let mut vec = std::mem::take(&mut self.data);
            if vec.capacity() >= 64 * 1024 {
                vec.clear();
                if let Ok(mut q) = pool.0.lock() {
                    if q.len() < 10 {
                        q.push(vec);
                    }
                }
            }
        }
    }
}

static NEXT_VIDEO_SEQ: AtomicU64 = AtomicU64::new(1);

#[derive(Clone)]
pub struct DecodedVideo {
    pub seq: u64,
    pub pts_us: i64,
    pub w: u32,
    pub h: u32,
    pub bgra: FrameBuf,
}

impl DecodedVideo {
    pub fn new(pts_us: i64, w: u32, h: u32, bgra: FrameBuf) -> Self {
        Self {
            seq: NEXT_VIDEO_SEQ.fetch_add(1, Ordering::Relaxed),
            pts_us,
            w,
            h,
            bgra,
        }
    }
}

#[derive(Clone)]
pub struct DecodedAudio {
    pub pts_us: i64,
    pub sample_rate: u32,
    pub stereo: Vec<f32>,
}

#[derive(Clone, Debug, Default)]
pub struct MediaInfo {
    pub width: u32,
    pub height: u32,
    pub fps: f64,
    pub duration_us: i64,
    pub has_video: bool,
    pub has_audio: bool,
    pub audio_tracks: usize,
    pub active_audio_track: usize,
    pub backend: &'static str,
    pub codec_summary: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ColorParams {
    pub brightness: i32, // -50..50
    pub contrast: i32,   // -50..50
    pub saturation: i32, // -50..50
}

impl ColorParams {
    pub fn is_identity(self) -> bool {
        self.brightness == 0 && self.contrast == 0 && self.saturation == 0
    }
}

/// Apply KMPlayer brightness/contrast/saturation + optional 90-deg rotation and H/V mirror
/// into a caller-reused BGRA buffer (zero per-frame heap churn, fixed-point integer luma,
/// hoisted branches, and 32x32 cache-tiled transpose for 90°/270° rotations).
#[allow(clippy::too_many_arguments)]
pub fn transform_frame_into(
    out: &mut Vec<u8>,
    src: &[u8],
    sw: u32,
    sh: u32,
    color: ColorParams,
    rotate_quads: u8,
    flip_h: bool,
    flip_v: bool,
) -> (u32, u32) {
    let rq = rotate_quads % 4;
    let (dw, dh) = if rq % 2 == 1 { (sh, sw) } else { (sw, sh) };
    let need_geo = rq != 0 || flip_h || flip_v;
    let need_col = !color.is_identity();
    let total_bytes = (dw as usize) * (dh as usize) * 4;
    if out.capacity() < total_bytes {
        out.clear();
        out.reserve_exact(total_bytes);
    }
    #[allow(clippy::uninit_vec)]
    unsafe {
        out.set_len(total_bytes);
    }
    if !need_geo && !need_col {
        out.copy_from_slice(&src[..total_bytes]);
        return (sw, sh);
    }

    let mut lut = [0u8; 256];
    let contrast_k = 1.0 + color.contrast as f32 / 50.0;
    let bright_off = color.brightness as f32 * 2.55;
    for (i, entry) in lut.iter_mut().enumerate() {
        let v = ((i as f32 - 128.0) * contrast_k + 128.0 + bright_off).clamp(0.0, 255.0);
        *entry = v as u8;
    }
    let sat_k256 = ((1.0 + color.saturation as f32 / 50.0) * 256.0).round() as i32;
    let do_sat = color.saturation != 0;

    #[inline(always)]
    fn map_px(px: u32, need_col: bool, do_sat: bool, lut: &[u8; 256], sat_k256: i32) -> u32 {
        if !need_col {
            return px | 0xFF00_0000;
        }
        let mut b = lut[(px & 0xFF) as usize] as i32;
        let mut g = lut[((px >> 8) & 0xFF) as usize] as i32;
        let mut r = lut[((px >> 16) & 0xFF) as usize] as i32;
        if do_sat {
            let luma = (77 * r + 150 * g + 29 * b) >> 8;
            r = (luma + (((r - luma) * sat_k256) >> 8)).clamp(0, 255);
            g = (luma + (((g - luma) * sat_k256) >> 8)).clamp(0, 255);
            b = (luma + (((b - luma) * sat_k256) >> 8)).clamp(0, 255);
        }
        0xFF00_0000 | ((r as u32) << 16) | ((g as u32) << 8) | (b as u32)
    }

    let sw_u = sw as usize;
    let sh_u = sh as usize;
    let dw_u = dw as usize;
    let dh_u = dh as usize;

    let src_u32 = unsafe { std::slice::from_raw_parts(src.as_ptr() as *const u32, sw_u * sh_u) };
    let dst_u32 = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u32, dw_u * dh_u) };

    if rq == 0 || rq == 2 {
        let rev_x = flip_h ^ (rq == 2);
        let rev_y = flip_v ^ (rq == 2);
        for sy in 0..sh_u {
            let dy = if rev_y { dh_u - 1 - sy } else { sy };
            let s_row = &src_u32[sy * sw_u..(sy + 1) * sw_u];
            let d_row = &mut dst_u32[dy * dw_u..(dy + 1) * dw_u];
            if !rev_x {
                for sx in 0..sw_u {
                    d_row[sx] = map_px(s_row[sx], need_col, do_sat, &lut, sat_k256);
                }
            } else {
                for sx in 0..sw_u {
                    d_row[dw_u - 1 - sx] = map_px(s_row[sx], need_col, do_sat, &lut, sat_k256);
                }
            }
        }
    } else {
        // 32x32 cache-tiled transpose for 90° (rq == 1) and 270° (rq == 3)
        const TILE: usize = 32;
        let mut by = 0;
        while by < sh_u {
            let y_end = (by + TILE).min(sh_u);
            let mut bx = 0;
            while bx < sw_u {
                let x_end = (bx + TILE).min(sw_u);
                for sy in by..y_end {
                    let my = if flip_v { sh_u - 1 - sy } else { sy };
                    let dx = if rq == 1 { dw_u - 1 - my } else { my };
                    let s_off = sy * sw_u;
                    for sx in bx..x_end {
                        let mx = if flip_h { sw_u - 1 - sx } else { sx };
                        let dy = if rq == 1 { mx } else { dh_u - 1 - mx };
                        dst_u32[dy * dw_u + dx] = map_px(src_u32[s_off + sx], need_col, do_sat, &lut, sat_k256);
                    }
                }
                bx += TILE;
            }
            by += TILE;
        }
    }
    (dw, dh)
}

pub fn transform_frame(
    src: &[u8],
    sw: u32,
    sh: u32,
    color: ColorParams,
    rotate_quads: u8,
    flip_h: bool,
    flip_v: bool,
) -> (Vec<u8>, u32, u32) {
    let mut out = Vec::new();
    let (dw, dh) = transform_frame_into(&mut out, src, sw, sh, color, rotate_quads, flip_h, flip_v);
    (out, dw, dh)
}

pub struct Snapshot {
    pub frame: Option<Arc<DecodedVideo>>,
    pub info: MediaInfo,
    pub pos_sec: f64,
    pub duration_sec: f64,
    pub paused: bool,
    pub ended: bool,
    pub audio_peak: f32,
    pub error: Option<String>,
    pub embedded_srt: Option<String>,
}

struct SharedState {
    frame: Mutex<Option<Arc<DecodedVideo>>>,
    info: Mutex<MediaInfo>,
    error: Mutex<Option<String>>,
    embedded_srt: Mutex<Option<String>>,
    pos_us: AtomicI64,
    paused: AtomicBool,
    ended: AtomicBool,
    stop: AtomicBool,
    seek_req_us: AtomicI64, // -1 = none
    seek_fast: AtomicBool,
    step_req: AtomicI64,    // +1 / -1 frames
    speed_x1000: AtomicU32,
    audio_delay_ms: AtomicI64,
    ab_a_us: AtomicI64, // -1 = none
    ab_b_us: AtomicI64, // -1 = none
}

impl SharedState {
    fn new(speed_x1000: u32, audio_delay_ms: i64) -> Arc<Self> {
        Arc::new(Self {
            frame: Mutex::new(None),
            info: Mutex::new(MediaInfo::default()),
            error: Mutex::new(None),
            embedded_srt: Mutex::new(None),
            pos_us: AtomicI64::new(0),
            paused: AtomicBool::new(true),
            ended: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            seek_req_us: AtomicI64::new(-1),
            seek_fast: AtomicBool::new(false),
            step_req: AtomicI64::new(0),
            speed_x1000: AtomicU32::new(speed_x1000),
            audio_delay_ms: AtomicI64::new(audio_delay_ms),
            ab_a_us: AtomicI64::new(-1),
            ab_b_us: AtomicI64::new(-1),
        })
    }
}

pub struct PlayerEngine {
    shared: Arc<SharedState>,
    audio: Arc<AudioOut>,
    worker: Option<JoinHandle<()>>,
    pub target: String,
    pub force_ffmpeg: bool,
    pub audio_track_idx: usize,
}

impl PlayerEngine {
    pub fn new() -> Self {
        Self {
            shared: SharedState::new(1000, 0),
            audio: Arc::new(AudioOut::start()),
            worker: None,
            target: String::new(),
            force_ffmpeg: false,
            audio_track_idx: 0,
        }
    }

    pub fn stop_playback(&mut self) {
        let prev_speed = self.shared.speed_x1000.load(Ordering::Relaxed);
        let prev_delay = self.shared.audio_delay_ms.load(Ordering::Relaxed);
        self.shared.stop.store(true, Ordering::Release);
        self.audio.set_playing(false);
        self.audio.flush();
        if let Some(h) = self.worker.take() {
            // Reap the previous decode thread off the UI thread so switching/closing never stalls.
            let _ = thread::Builder::new()
                .name("fb-reap".into())
                .spawn(move || {
                    let _ = h.join();
                });
        }
        // Isolate the next playback session onto a fresh SharedState so a dying worker cannot overwrite state.
        self.shared = SharedState::new(prev_speed, prev_delay);
    }

    pub fn open(&mut self, target: &str, start_sec: f64, prefer_ffmpeg: bool) {
        self.stop_playback();
        self.target = target.to_owned();
        self.force_ffmpeg = prefer_ffmpeg;
        self.audio_track_idx = 0;
        *self.shared.error.lock().unwrap() = None;
        *self.shared.embedded_srt.lock().unwrap() = None;
        *self.shared.frame.lock().unwrap() = None;
        self.shared.pos_us.store((start_sec.max(0.0) * 1_000_000.0) as i64, Ordering::Relaxed);
        self.shared.paused.store(false, Ordering::Release);
        self.shared.ended.store(false, Ordering::Release);
        self.audio.set_playing(true);

        let sh = Arc::clone(&self.shared);
        let audio = Arc::clone(&self.audio);
        let tgt = self.target.clone();
        let start_us = (start_sec.max(0.0) * 1_000_000.0) as i64;
        let use_ff = prefer_ffmpeg || ffmpeg::prefer_ffmpeg_for_target(&tgt);
        let a_idx = self.audio_track_idx;

        self.worker = thread::Builder::new()
            .name("fb-decode".into())
            .spawn(move || decode_worker(sh, audio, tgt, start_us, use_ff, a_idx))
            .ok();
    }

    pub fn reopen_with_options(&mut self, prefer_ffmpeg: bool, audio_track_idx: usize) {
        if self.target.is_empty() {
            return;
        }
        let pos = self.shared.pos_us.load(Ordering::Relaxed) as f64 / 1_000_000.0;
        let tgt = self.target.clone();
        self.stop_playback();
        self.force_ffmpeg = prefer_ffmpeg;
        self.audio_track_idx = audio_track_idx;
        self.shared.paused.store(false, Ordering::Release);
        self.audio.set_playing(true);
        let sh = Arc::clone(&self.shared);
        let audio = Arc::clone(&self.audio);
        self.worker = thread::Builder::new()
            .name("fb-decode".into())
            .spawn(move || decode_worker(sh, audio, tgt, (pos * 1_000_000.0) as i64, prefer_ffmpeg, audio_track_idx))
            .ok();
    }

    pub fn set_paused(&self, paused: bool) {
        self.shared.paused.store(paused, Ordering::Release);
        self.audio.set_playing(!paused);
    }

    pub fn toggle_pause(&self) -> bool {
        let next = !self.shared.paused.load(Ordering::Acquire);
        self.set_paused(next);
        next
    }

    pub fn seek_sec(&self, sec: f64) {
        let target_us = (sec.max(0.0) * 1_000_000.0) as i64;
        self.shared.ended.store(false, Ordering::Relaxed);
        self.shared.seek_fast.store(false, Ordering::Relaxed);
        self.shared.pos_us.store(target_us, Ordering::Relaxed);
        self.shared.seek_req_us.store(target_us, Ordering::Release);
        self.audio.flush();
    }

    /// Lightweight scrub-drag preview seek (caps long-GOP walk to ~20 ms while dragging;
    /// final mouse-up calls `seek_sec` for exact frame accuracy).
    pub fn seek_preview_sec(&self, sec: f64) {
        let target_us = (sec.max(0.0) * 1_000_000.0) as i64;
        self.shared.ended.store(false, Ordering::Relaxed);
        self.shared.seek_fast.store(true, Ordering::Relaxed);
        self.shared.pos_us.store(target_us, Ordering::Relaxed);
        self.shared.seek_req_us.store(target_us, Ordering::Release);
        self.audio.flush();
    }

    pub fn step_frame(&self, delta: i64) {
        self.set_paused(true);
        if delta < 0 {
            let cur = self.shared.pos_us.load(Ordering::Relaxed);
            let step_us = 33_333i64 * (-delta);
            self.seek_sec(((cur - step_us).max(0)) as f64 / 1_000_000.0);
        } else {
            self.shared.step_req.fetch_add(delta, Ordering::Release);
        }
    }

    pub fn set_speed(&self, speed: f64) {
        let clamped = speed.clamp(0.25, 4.0);
        self.shared.speed_x1000.store((clamped * 1000.0).round() as u32, Ordering::Relaxed);
        self.audio.set_speed(clamped);
    }

    pub fn set_volume(&self, pct: i32) {
        self.audio.set_volume(pct);
    }

    pub fn set_muted(&self, muted: bool) {
        self.audio.set_muted(muted);
    }

    pub fn set_channel_mode(&self, m: ChannelMode) {
        self.audio.set_channel_mode(m);
    }

    pub fn set_eq(&self, eq: EqPreset) {
        self.audio.set_eq(eq);
    }

    pub fn set_audio_delay_ms(&self, ms: i64) {
        self.shared.audio_delay_ms.store(ms.clamp(-5000, 5000), Ordering::Relaxed);
    }

    pub fn set_ab_loop(&self, a_sec: Option<f64>, b_sec: Option<f64>) {
        self.shared
            .ab_a_us
            .store(a_sec.map(|s| (s * 1_000_000.0) as i64).unwrap_or(-1), Ordering::Relaxed);
        self.shared
            .ab_b_us
            .store(b_sec.map(|s| (s * 1_000_000.0) as i64).unwrap_or(-1), Ordering::Relaxed);
    }

    pub fn snapshot(&self) -> Snapshot {
        let info = self.shared.info.lock().unwrap().clone();
        let frame = self.shared.frame.lock().unwrap().clone();
        let error = self.shared.error.lock().unwrap().clone();
        let embedded_srt = self.shared.embedded_srt.lock().unwrap().take();
        Snapshot {
            frame,
            duration_sec: info.duration_us as f64 / 1_000_000.0,
            info,
            pos_sec: self.shared.pos_us.load(Ordering::Relaxed) as f64 / 1_000_000.0,
            paused: self.shared.paused.load(Ordering::Acquire),
            ended: self.shared.ended.load(Ordering::Acquire),
            audio_peak: self.audio.peak(),
            error,
            embedded_srt,
        }
    }
}

impl Default for PlayerEngine {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for PlayerEngine {
    fn drop(&mut self) {
        self.stop_playback();
    }
}

/// Synchronous single-frame decode helper for deterministic `--qa-render` verification.
pub fn decode_single_frame_for_qa(target: &str, sec: f64, force_ffmpeg: bool) -> Result<(DecodedVideo, MediaInfo), String> {
    let start_us = (sec.max(0.0) * 1_000_000.0) as i64;
    if !force_ffmpeg && !ffmpeg::prefer_ffmpeg_for_target(target) {
        unsafe {
            let co = CoInitializeEx(None, COINIT_MULTITHREADED);
            let res = (|| -> Result<(DecodedVideo, MediaInfo), String> {
                let mut dec = MfDecoder::open(target, 0)?;
                let v = if start_us > 0 {
                    dec.seek_to_video_frame(start_us, false, || false)?
                } else {
                    dec.read_video()?
                };
                if let Some(frame) = v {
                    return Ok((frame, dec.info.clone()));
                }
                Err("MF reached EOF before target frame".into())
            })();
            if co.is_ok() {
                CoUninitialize();
            }
            if res.is_ok() {
                return res;
            }
        }
    }
    let meta = ffmpeg::probe(target);
    let info = ffmpeg::build_media_info(&meta, 0);
    let mut vp = FfmpegVideoPipe::spawn(target, start_us, meta.width.max(640), meta.height.max(360), meta.fps)?;
    let frame = vp.read_frame().ok_or_else(|| "FFmpeg returned no video frame".to_owned())?;
    Ok((frame, info))
}

fn decode_worker(
    sh: Arc<SharedState>,
    audio: Arc<AudioOut>,
    target: String,
    start_us: i64,
    prefer_ffmpeg: bool,
    audio_track_idx: usize,
) {
    unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let mut ran = false;
        if !prefer_ffmpeg {
            if let Ok(mut dec) = MfDecoder::open(&target, audio_track_idx) {
                ran = true;
                *sh.info.lock().unwrap() = dec.info.clone();
                run_mf_loop(&sh, &audio, &mut dec, start_us);
            }
        }
        if !ran {
            if ffmpeg::available() {
                run_ffmpeg_loop(&sh, &audio, &target, start_us, audio_track_idx);
            } else {
                *sh.error.lock().unwrap() = Some(
                    "Windows GPU 内核暂不支持此编码，放入 ffmpeg.exe 即可解锁全格式解码".into(),
                );
                sh.paused.store(true, Ordering::Release);
            }
        }
        if co.is_ok() {
            CoUninitialize();
        }
    }
}

fn run_mf_loop(sh: &SharedState, audio: &AudioOut, dec: &mut MfDecoder, initial_us: i64) {
    let mut video_q: VecDeque<DecodedVideo> = VecDeque::new();
    let mut video_eof = !dec.has_video();
    let mut audio_eof = !dec.has_audio();
    let mut wall_ref = Instant::now();
    let mut media_ref_us = initial_us;
    let mut max_clock_us = initial_us;
    let mut audio_min_pts_us = initial_us;
    let mut pts_anchored = initial_us > 50_000;
    let mut was_paused = false;

    if initial_us > 50_000 {
        if dec.has_video() {
            if let Ok(Some(v)) = dec.seek_to_video_frame(initial_us, false, || sh.stop.load(Ordering::Acquire)) {
                if dec.take_media_type_changed() {
                    *sh.info.lock().unwrap() = dec.info.clone();
                }
                let actual = v.pts_us.max(initial_us);
                *sh.frame.lock().unwrap() = Some(Arc::new(v));
                sh.pos_us.store(initial_us, Ordering::Relaxed);
                media_ref_us = actual;
                max_clock_us = initial_us;
                audio_min_pts_us = initial_us;
                wall_ref = Instant::now();
            }
        } else {
            let _ = dec.seek_us(initial_us);
        }
    }

    while !sh.stop.load(Ordering::Acquire) {
        // Handle seek (coalescing rapid scrubs to the newest target)
        let req_seek = sh.seek_req_us.swap(-1, Ordering::AcqRel);
        if req_seek >= 0 {
            let mut target_seek = req_seek;
            loop {
                let newer = sh.seek_req_us.swap(-1, Ordering::AcqRel);
                if newer >= 0 {
                    target_seek = newer;
                } else {
                    break;
                }
            }
            let fast = sh.seek_fast.load(Ordering::Relaxed);
            video_q.clear();
            audio.flush();
            video_eof = !dec.has_video();
            audio_eof = !dec.has_audio();
            if dec.has_video() {
                let seek_res = dec.seek_to_video_frame(target_seek, fast, || {
                    sh.stop.load(Ordering::Acquire) || sh.seek_req_us.load(Ordering::Acquire) >= 0
                });
                if sh.stop.load(Ordering::Acquire) {
                    break;
                }
                if sh.seek_req_us.load(Ordering::Acquire) >= 0 {
                    continue;
                }
                if let Ok(Some(v)) = seek_res {
                    if dec.take_media_type_changed() {
                        *sh.info.lock().unwrap() = dec.info.clone();
                    }
                    let v_pts = v.pts_us;
                    *sh.frame.lock().unwrap() = Some(Arc::new(v));
                    sh.pos_us.store(target_seek, Ordering::Relaxed);
                    if fast && v_pts + 80_000 < target_seek {
                        media_ref_us = v_pts;
                        max_clock_us = v_pts;
                        audio_min_pts_us = v_pts;
                    } else {
                        let actual = v_pts.max(target_seek);
                        media_ref_us = actual;
                        max_clock_us = target_seek;
                        audio_min_pts_us = target_seek;
                    }
                    pts_anchored = true;
                    wall_ref = Instant::now();
                } else {
                    sh.pos_us.store(target_seek, Ordering::Relaxed);
                    media_ref_us = target_seek;
                    max_clock_us = target_seek;
                    audio_min_pts_us = target_seek;
                    pts_anchored = true;
                    wall_ref = Instant::now();
                }
            } else {
                let _ = dec.seek_us(target_seek);
                sh.pos_us.store(target_seek, Ordering::Relaxed);
                media_ref_us = target_seek;
                max_clock_us = target_seek;
                audio_min_pts_us = target_seek;
                pts_anchored = true;
                wall_ref = Instant::now();
            }
        }

        // Handle forward frame step while paused
        let steps = sh.step_req.swap(0, Ordering::AcqRel);
        if steps > 0 {
            for _ in 0..steps {
                let next_v = if let Some(v) = video_q.pop_front() {
                    Some(v)
                } else if !video_eof {
                    match dec.read_video() {
                        Ok(Some(v)) => {
                            if dec.take_media_type_changed() {
                                *sh.info.lock().unwrap() = dec.info.clone();
                            }
                            Some(v)
                        }
                        _ => {
                            video_eof = true;
                            None
                        }
                    }
                } else {
                    None
                };
                if let Some(v) = next_v {
                    sh.pos_us.store(v.pts_us, Ordering::Relaxed);
                    media_ref_us = v.pts_us;
                    max_clock_us = v.pts_us;
                    audio_min_pts_us = v.pts_us;
                    *sh.frame.lock().unwrap() = Some(Arc::new(v));
                }
            }
        }

        // Guarantee an immediate first visible frame even if paused right after open
        if !video_eof && sh.frame.lock().unwrap().is_none() {
            match dec.read_video() {
                Ok(Some(v)) => {
                    if dec.take_media_type_changed() {
                        *sh.info.lock().unwrap() = dec.info.clone();
                    }
                    if !pts_anchored {
                        pts_anchored = true;
                        if v.pts_us > 100_000 {
                            media_ref_us = v.pts_us;
                            max_clock_us = v.pts_us;
                            audio_min_pts_us = v.pts_us;
                            wall_ref = Instant::now();
                        }
                    }
                    let arc = Arc::new(v);
                    *sh.frame.lock().unwrap() = Some(Arc::clone(&arc));
                }
                _ => {
                    video_eof = true;
                }
            }
        }

        let paused = sh.paused.load(Ordering::Acquire);
        if paused {
            was_paused = true;
            thread::sleep(Duration::from_millis(12));
            continue;
        }
        if was_paused {
            was_paused = false;
            media_ref_us = max_clock_us;
            wall_ref = Instant::now();
        }

        // Top up video queue independently (strictly bounded at 5 decoded RGB32 frames)
        while !video_eof
            && video_q.len() < 5
            && sh.seek_req_us.load(Ordering::Acquire) < 0
            && !sh.stop.load(Ordering::Acquire)
        {
            match dec.read_video() {
                Ok(Some(v)) => {
                    if dec.take_media_type_changed() {
                        *sh.info.lock().unwrap() = dec.info.clone();
                    }
                    if !pts_anchored {
                        pts_anchored = true;
                        if v.pts_us > 100_000 {
                            media_ref_us = v.pts_us;
                            max_clock_us = v.pts_us;
                            audio_min_pts_us = v.pts_us;
                            wall_ref = Instant::now();
                        }
                    }
                    video_q.push_back(v);
                }
                Ok(None) | Err(_) => {
                    video_eof = true;
                    break;
                }
            }
        }

        // Top up audio queue independently (never starved by video queue cap!)
        while !audio_eof
            && audio.queued_ms() < 320
            && sh.seek_req_us.load(Ordering::Acquire) < 0
            && !sh.stop.load(Ordering::Acquire)
        {
            match dec.read_audio() {
                Ok(Some(a)) => {
                    let dur_us = ((a.stereo.len() / 2) as i64 * 1_000_000) / a.sample_rate.max(8000) as i64;
                    if a.pts_us + dur_us < audio_min_pts_us - 25_000 {
                        // Discard pre-roll audio from the seek keyframe prior to target_seek
                        continue;
                    }
                    audio.push(AudioChunk {
                        pts_us: a.pts_us,
                        sample_rate: a.sample_rate,
                        samples: a.stereo,
                    });
                }
                Ok(None) | Err(_) => {
                    audio_eof = true;
                    break;
                }
            }
        }

        let speed = sh.speed_x1000.load(Ordering::Relaxed) as f64 / 1000.0;
        let delay_us = sh.audio_delay_ms.load(Ordering::Relaxed) * 1000;
        let raw_now_us = if dec.has_audio() {
            if let Some(ac) = audio.clock_us() {
                media_ref_us = (ac - delay_us).max(0);
                wall_ref = Instant::now();
                media_ref_us
            } else {
                media_ref_us + (wall_ref.elapsed().as_micros() as f64 * speed) as i64
            }
        } else {
            media_ref_us + (wall_ref.elapsed().as_micros() as f64 * speed) as i64
        };
        max_clock_us = max_clock_us.max(raw_now_us);
        let now_us = max_clock_us;
        sh.pos_us.store(now_us, Ordering::Relaxed);

        // A-B teaching repeat loop
        let ab_a = sh.ab_a_us.load(Ordering::Relaxed);
        let ab_b = sh.ab_b_us.load(Ordering::Relaxed);
        if ab_a >= 0 && ab_b > ab_a + 200_000 && now_us >= ab_b {
            sh.seek_req_us.store(ab_a, Ordering::Release);
            continue;
        }

        // Present latest due video frame with a single mutex lock
        let mut latest_due: Option<DecodedVideo> = None;
        while let Some(front) = video_q.front() {
            if front.pts_us <= now_us + 8_000 {
                latest_due = video_q.pop_front();
            } else {
                break;
            }
        }
        let presented = if let Some(frame) = latest_due {
            *sh.frame.lock().unwrap() = Some(Arc::new(frame));
            true
        } else {
            false
        };

        if video_eof && audio_eof && video_q.is_empty() && audio.queued_ms() <= 15 {
            sh.ended.store(true, Ordering::Release);
            sh.paused.store(true, Ordering::Release);
            audio.set_playing(false);
            continue;
        }

        if !presented {
            let sleep_ms = video_q
                .front()
                .map(|f| {
                    let wait_us = (f.pts_us - now_us).max(0);
                    let wait_ms = ((wait_us as f64 / speed.max(0.25)) / 1000.0) as u64;
                    wait_ms.clamp(2, 6)
                })
                .unwrap_or(4);
            thread::sleep(Duration::from_millis(sleep_ms));
        }
    }
}

fn run_ffmpeg_loop(
    sh: &Arc<SharedState>,
    audio: &AudioOut,
    target: &str,
    initial_us: i64,
    audio_track_idx: usize,
) {
    let meta = ffmpeg::probe(target);
    let info = ffmpeg::build_media_info(&meta, audio_track_idx);
    *sh.info.lock().unwrap() = info.clone();
    if meta.has_subtitle {
        // Extract embedded subtitle asynchronously so video playback never stalls on open
        let sh_sub = Arc::clone(sh);
        let tgt_sub = target.to_owned();
        let _ = thread::Builder::new().name("fb-sub".into()).spawn(move || {
            if let Some(srt) = ffmpeg::extract_embedded_srt(&tgt_sub) {
                if !sh_sub.stop.load(Ordering::Acquire) {
                    *sh_sub.embedded_srt.lock().unwrap() = Some(srt);
                }
            }
        });
    }

    let mut cur_start = initial_us;
    let mut vpipe = if info.has_video {
        FfmpegVideoPipe::spawn(target, cur_start, meta.width, meta.height, meta.fps).ok()
    } else {
        None
    };
    let mut apipe = if info.has_audio {
        FfmpegAudioPipe::spawn(target, cur_start, audio_track_idx).ok()
    } else {
        None
    };
    if vpipe.is_none() && apipe.is_none() {
        *sh.error.lock().unwrap() = Some("FFmpeg 无法打开此媒体文件".into());
        sh.paused.store(true, Ordering::Release);
        return;
    }

    let mut next_frame: Option<DecodedVideo> = vpipe.as_mut().and_then(|v| v.read_frame());
    if let Some(ref f) = next_frame {
        *sh.frame.lock().unwrap() = Some(Arc::new(f.clone()));
    }
    let mut wall_ref = Instant::now();
    let mut media_ref_us = cur_start;
    let mut max_clock_us = cur_start;
    let mut was_paused = false;

    while !sh.stop.load(Ordering::Acquire) {
        let req_seek = sh.seek_req_us.swap(-1, Ordering::AcqRel);
        if req_seek >= 0 {
            let mut target_seek = req_seek;
            loop {
                let newer = sh.seek_req_us.swap(-1, Ordering::AcqRel);
                if newer >= 0 {
                    target_seek = newer;
                } else {
                    break;
                }
            }
            cur_start = target_seek;
            audio.flush();
            vpipe = if info.has_video {
                FfmpegVideoPipe::spawn(target, cur_start, meta.width, meta.height, meta.fps).ok()
            } else {
                None
            };
            apipe = if info.has_audio {
                FfmpegAudioPipe::spawn(target, cur_start, audio_track_idx).ok()
            } else {
                None
            };
            next_frame = vpipe.as_mut().and_then(|v| v.read_frame());
            if let Some(ref f) = next_frame {
                *sh.frame.lock().unwrap() = Some(Arc::new(f.clone()));
            }
            media_ref_us = cur_start;
            max_clock_us = cur_start;
            wall_ref = Instant::now();
        }

        let steps = sh.step_req.swap(0, Ordering::AcqRel);
        if steps > 0 {
            for _ in 0..steps {
                if let Some(f) = vpipe.as_mut().and_then(|v| v.read_frame()) {
                    sh.pos_us.store(f.pts_us, Ordering::Relaxed);
                    media_ref_us = f.pts_us;
                    max_clock_us = f.pts_us;
                    *sh.frame.lock().unwrap() = Some(Arc::new(f));
                }
            }
        }

        if sh.paused.load(Ordering::Acquire) {
            was_paused = true;
            thread::sleep(Duration::from_millis(12));
            continue;
        }
        if was_paused {
            was_paused = false;
            media_ref_us = max_clock_us;
            wall_ref = Instant::now();
        }

        // Feed audio pipe while below 320ms buffer
        if let Some(ref mut ap) = apipe {
            while audio.queued_ms() < 320 && sh.seek_req_us.load(Ordering::Acquire) < 0 {
                if let Some(a) = ap.read_chunk() {
                    audio.push(AudioChunk {
                        pts_us: a.pts_us,
                        sample_rate: a.sample_rate,
                        samples: a.stereo,
                    });
                } else {
                    apipe = None;
                    break;
                }
            }
        }

        let speed = sh.speed_x1000.load(Ordering::Relaxed) as f64 / 1000.0;
        let delay_us = sh.audio_delay_ms.load(Ordering::Relaxed) * 1000;
        let raw_now_us = if info.has_audio {
            if let Some(ac) = audio.clock_us() {
                media_ref_us = (ac - delay_us).max(0);
                wall_ref = Instant::now();
                media_ref_us
            } else {
                media_ref_us + (wall_ref.elapsed().as_micros() as f64 * speed) as i64
            }
        } else {
            media_ref_us + (wall_ref.elapsed().as_micros() as f64 * speed) as i64
        };
        max_clock_us = max_clock_us.max(raw_now_us);
        let now_us = max_clock_us;
        sh.pos_us.store(now_us, Ordering::Relaxed);

        let ab_a = sh.ab_a_us.load(Ordering::Relaxed);
        let ab_b = sh.ab_b_us.load(Ordering::Relaxed);
        if ab_a >= 0 && ab_b > ab_a + 200_000 && now_us >= ab_b {
            sh.seek_req_us.store(ab_a, Ordering::Release);
            continue;
        }

        if next_frame.is_some() {
            let mut latest_due: Option<DecodedVideo> = None;
            let mut skipped = 0usize;
            while let Some(ref f) = next_frame {
                if f.pts_us <= now_us + 10_000 {
                    latest_due = next_frame.take();
                    next_frame = vpipe.as_mut().and_then(|v| v.read_frame());
                    skipped += 1;
                    if skipped >= 4 {
                        break;
                    }
                } else {
                    break;
                }
            }
            if let Some(frame) = latest_due {
                *sh.frame.lock().unwrap() = Some(Arc::new(frame));
            } else {
                thread::sleep(Duration::from_millis(4));
            }
        } else if apipe.is_none() && audio.queued_ms() <= 15 {
            sh.ended.store(true, Ordering::Release);
            sh.paused.store(true, Ordering::Release);
            audio.set_playing(false);
        } else {
            thread::sleep(Duration::from_millis(6));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rotate_flip_and_color_transform() {
        // 2x1 BGRA image: [red, blue]
        let src = vec![0, 0, 200, 255, 200, 0, 0, 255];
        let (rot, w, h) = transform_frame(&src, 2, 1, ColorParams::default(), 1, false, false);
        assert_eq!((w, h), (1, 2));
        assert_eq!(rot[2], 200);
        assert_eq!(rot[4], 200);

        let (bright, _, _) = transform_frame(
            &src,
            2,
            1,
            ColorParams { brightness: 20, contrast: 0, saturation: 0 },
            0,
            false,
            false,
        );
        assert!(bright[2] > 200);

        let mut reuse = Vec::new();
        let (w2, h2) = transform_frame_into(&mut reuse, &src, 2, 1, ColorParams::default(), 2, false, false);
        assert_eq!((w2, h2), (2, 1));
        // 180 deg rotation swaps pixel 0 (red) and pixel 1 (blue)
        assert_eq!(reuse[0], 200);
        assert_eq!(reuse[6], 200);
        let (w3, h3) = transform_frame_into(&mut reuse, &src, 2, 1, ColorParams::default(), 3, false, false);
        assert_eq!((w3, h3), (1, 2));
        assert_eq!(reuse[0], 200);
        assert_eq!(reuse[6], 200);
    }

    #[test]
    fn frame_pool_recycles_and_video_seq_is_monotonic() {
        let pool = Arc::new(FramePool(Mutex::new(Vec::new())));
        let mut b1 = pool.checkout(80 * 1024);
        b1.fill(0x5A);
        let ptr1 = b1.as_ptr();
        let f1 = DecodedVideo::new(1000, 160, 128, b1);
        let seq1 = f1.seq;
        drop(f1);

        let b2 = pool.checkout(80 * 1024);
        assert_eq!(b2.as_ptr(), ptr1, "FramePool should recycle matching buffer without reallocating");
        let f2 = DecodedVideo::new(2000, 160, 128, b2);
        assert!(f2.seq > seq1, "DecodedVideo::seq must strictly increase to prevent ABA reuse");
    }
}
