//! Low-latency WASAPI shared-mode audio output with 0%–300% soft-limited boost,
//! variable-speed resampling (0.25x–4.0x), channel routing, and lecture EQ.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, AtomicI32, AtomicI64, AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use windows::Win32::Media::Audio::{
    eConsole, eRender, IAudioClient, IAudioRenderClient, IMMDeviceEnumerator, MMDeviceEnumerator,
    AUDCLNT_SHAREMODE_SHARED, WAVEFORMATEXTENSIBLE,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_ALL,
    COINIT_MULTITHREADED,
};

use crate::config::{ChannelMode, EqPreset};

const WAVE_FORMAT_PCM: u16 = 1;
const WAVE_FORMAT_IEEE_FLOAT: u16 = 3;
const WAVE_FORMAT_EXTENSIBLE: u16 = 0xFFFE;
const BUFFER_100NS: i64 = 1_600_000; // 160 ms

#[derive(Clone)]
pub struct AudioChunk {
    pub pts_us: i64,
    pub sample_rate: u32,
    /// Interleaved stereo f32 `[L0, R0, L1, R1, ...]`.
    pub samples: Vec<f32>,
}

struct AudioShared {
    queue: Mutex<VecDeque<AudioChunk>>,
    queued_frames: AtomicI64,
    playing: AtomicBool,
    stop: AtomicBool,
    flush_gen: AtomicU32,
    volume_pct: AtomicI32,
    muted: AtomicBool,
    speed_x1000: AtomicU32,
    channel_mode: AtomicU32,
    eq_preset: AtomicU32,
    clock_us: AtomicI64,
    has_clock: AtomicBool,
    peak_x1000: AtomicU32,
}

pub struct AudioOut {
    shared: Arc<AudioShared>,
    worker: Option<JoinHandle<()>>,
}

#[derive(Clone, Copy)]
enum OutFmt {
    F32,
    I16,
}

pub fn soft_limit(x: f32) -> f32 {
    let a = x.abs();
    if a <= 0.88 {
        x
    } else {
        let excess = a - 0.88;
        let compressed = 0.88 + (excess / (1.0 + excess * 4.5)) * 0.115;
        compressed.copysign(x)
    }
}

pub fn apply_channel_mode(l: f32, r: f32, mode: ChannelMode) -> (f32, f32) {
    match mode {
        ChannelMode::Stereo => (l, r),
        ChannelMode::LeftOnly => (l, l),
        ChannelMode::RightOnly => (r, r),
        ChannelMode::MonoMix => {
            let m = (l + r) * 0.5;
            (m, m)
        }
    }
}

impl AudioOut {
    pub fn start() -> Self {
        let shared = Arc::new(AudioShared {
            queue: Mutex::new(VecDeque::new()),
            queued_frames: AtomicI64::new(0),
            playing: AtomicBool::new(false),
            stop: AtomicBool::new(false),
            flush_gen: AtomicU32::new(0),
            volume_pct: AtomicI32::new(100),
            muted: AtomicBool::new(false),
            speed_x1000: AtomicU32::new(1000),
            channel_mode: AtomicU32::new(0),
            eq_preset: AtomicU32::new(0),
            clock_us: AtomicI64::new(0),
            has_clock: AtomicBool::new(false),
            peak_x1000: AtomicU32::new(0),
        });
        let sh = Arc::clone(&shared);
        let worker = thread::Builder::new()
            .name("fb-wasapi".into())
            .spawn(move || wasapi_loop(sh))
            .ok();
        Self { shared, worker }
    }

    pub fn push(&self, chunk: AudioChunk) {
        let frames = (chunk.samples.len() / 2) as i64;
        if frames <= 0 {
            return;
        }
        if let Ok(mut q) = self.shared.queue.lock() {
            q.push_back(chunk);
            self.shared.queued_frames.fetch_add(frames, Ordering::Relaxed);
        }
    }

    pub fn queued_ms(&self) -> i64 {
        let f = self.shared.queued_frames.load(Ordering::Relaxed);
        (f * 1000) / 48_000
    }

    pub fn flush(&self) {
        if let Ok(mut q) = self.shared.queue.lock() {
            q.clear();
        }
        self.shared.queued_frames.store(0, Ordering::Relaxed);
        self.shared.has_clock.store(false, Ordering::Relaxed);
        self.shared.flush_gen.fetch_add(1, Ordering::Release);
    }

    pub fn set_playing(&self, playing: bool) {
        self.shared.playing.store(playing, Ordering::Release);
        if !playing {
            self.shared.has_clock.store(false, Ordering::Release);
        }
    }

    pub fn set_volume(&self, pct: i32) {
        self.shared.volume_pct.store(pct.clamp(0, 300), Ordering::Relaxed);
    }

    pub fn set_muted(&self, muted: bool) {
        self.shared.muted.store(muted, Ordering::Relaxed);
    }

    pub fn set_speed(&self, speed: f64) {
        let v = (speed.clamp(0.25, 4.0) * 1000.0).round() as u32;
        self.shared.speed_x1000.store(v, Ordering::Relaxed);
    }

    pub fn set_channel_mode(&self, m: ChannelMode) {
        let v = match m {
            ChannelMode::Stereo => 0,
            ChannelMode::LeftOnly => 1,
            ChannelMode::RightOnly => 2,
            ChannelMode::MonoMix => 3,
        };
        self.shared.channel_mode.store(v, Ordering::Relaxed);
    }

    pub fn set_eq(&self, eq: EqPreset) {
        let v = match eq {
            EqPreset::Flat => 0,
            EqPreset::ClearVoice => 1,
            EqPreset::BassBoost => 2,
        };
        self.shared.eq_preset.store(v, Ordering::Relaxed);
    }

    pub fn clock_us(&self) -> Option<i64> {
        if self.shared.has_clock.load(Ordering::Acquire) {
            Some(self.shared.clock_us.load(Ordering::Relaxed))
        } else {
            None
        }
    }

    pub fn peak(&self) -> f32 {
        self.shared.peak_x1000.load(Ordering::Relaxed) as f32 / 1000.0
    }
}

impl Drop for AudioOut {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::Release);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

unsafe fn open_wasapi() -> windows::core::Result<(IAudioClient, IAudioRenderClient, u32, usize, OutFmt, u32)> {
    let enumerator: IMMDeviceEnumerator =
        CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
    let device = enumerator.GetDefaultAudioEndpoint(eRender, eConsole)?;
    let client: IAudioClient = device.Activate(CLSCTX_ALL, None)?;
    let wf_ptr = client.GetMixFormat()?;
    let wf = *wf_ptr;
    let out_fmt = match wf.wFormatTag {
        WAVE_FORMAT_IEEE_FLOAT => OutFmt::F32,
        WAVE_FORMAT_PCM if wf.wBitsPerSample == 16 => OutFmt::I16,
        WAVE_FORMAT_EXTENSIBLE => {
            let ext = &*(wf_ptr as *const WAVEFORMATEXTENSIBLE);
            match ext.SubFormat.data1 as u16 {
                WAVE_FORMAT_IEEE_FLOAT => OutFmt::F32,
                _ => OutFmt::I16,
            }
        }
        _ => OutFmt::F32,
    };
    let rate = wf.nSamplesPerSec.max(8000);
    let channels = wf.nChannels.max(1) as usize;
    let init_res = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, BUFFER_100NS, 0, wf_ptr, None);
    CoTaskMemFree(Some(wf_ptr as *const _));
    init_res?;
    let buf_frames = client.GetBufferSize()?;
    let render: IAudioRenderClient = client.GetService()?;
    client.Start()?;
    Ok((client, render, rate, channels, out_fmt, buf_frames))
}

fn wasapi_loop(sh: Arc<AudioShared>) {
    unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let Ok((client, render, dev_rate, dev_ch, out_fmt, buf_frames)) = open_wasapi() else {
            if co.is_ok() {
                CoUninitialize();
            }
            return;
        };

        let mut cur: Option<AudioChunk> = None;
        let mut cur_pos: f64 = 0.0;
        let mut last_flush = sh.flush_gen.load(Ordering::Acquire);
        // Simple 1-pole low-pass state for lightweight EQ presets
        let mut lp_l = 0.0f32;
        let mut lp_r = 0.0f32;
        let alpha_low = (2.0 * std::f32::consts::PI * 220.0 / dev_rate as f32).clamp(0.005, 0.25);

        while !sh.stop.load(Ordering::Acquire) {
            let fg = sh.flush_gen.load(Ordering::Acquire);
            if fg != last_flush {
                last_flush = fg;
                cur = None;
                cur_pos = 0.0;
                lp_l = 0.0;
                lp_r = 0.0;
            }

            let padding = client.GetCurrentPadding().unwrap_or(0);
            let avail = buf_frames.saturating_sub(padding);
            if avail < 64 {
                thread::sleep(Duration::from_millis(5));
                continue;
            }

            let to_write = avail.min(dev_rate / 40).max(64);
            let Ok(ptr) = render.GetBuffer(to_write) else {
                thread::sleep(Duration::from_millis(8));
                continue;
            };

            let playing = sh.playing.load(Ordering::Acquire);
            let muted = sh.muted.load(Ordering::Relaxed);
            let gain = if muted {
                0.0
            } else {
                sh.volume_pct.load(Ordering::Relaxed) as f32 / 100.0
            };
            let speed = (sh.speed_x1000.load(Ordering::Relaxed) as f64 / 1000.0).clamp(0.25, 4.0);
            let ch_mode = match sh.channel_mode.load(Ordering::Relaxed) {
                1 => ChannelMode::LeftOnly,
                2 => ChannelMode::RightOnly,
                3 => ChannelMode::MonoMix,
                _ => ChannelMode::Stereo,
            };
            let eq = match sh.eq_preset.load(Ordering::Relaxed) {
                1 => EqPreset::ClearVoice,
                2 => EqPreset::BassBoost,
                _ => EqPreset::Flat,
            };

            let mut peak = 0.0f32;
            let mut last_pts: Option<i64> = None;
            let mut queue_empty = false;
            let total_samples = to_write as usize * dev_ch;
            let mut out_f32 = if matches!(out_fmt, OutFmt::F32) {
                Some(std::slice::from_raw_parts_mut(ptr as *mut f32, total_samples))
            } else {
                None
            };
            let mut out_i16 = if matches!(out_fmt, OutFmt::I16) {
                Some(std::slice::from_raw_parts_mut(ptr as *mut i16, total_samples))
            } else {
                None
            };

            for i in 0..to_write as usize {
                let (mut l, mut r) = (0.0f32, 0.0f32);
                if playing && !queue_empty {
                    loop {
                        if cur.is_none() {
                            if let Ok(mut q) = sh.queue.lock() {
                                cur = q.pop_front();
                                cur_pos = 0.0;
                            }
                            if cur.is_none() {
                                queue_empty = true;
                                break;
                            }
                        }
                        let Some(ref chunk) = cur else {
                            break;
                        };
                        let frames = chunk.samples.len() / 2;
                        let idx = cur_pos as usize;
                        if idx >= frames {
                            sh.queued_frames.fetch_sub(frames as i64, Ordering::Relaxed);
                            cur = None;
                            cur_pos = 0.0;
                            continue;
                        }
                        let next_idx = (idx + 1).min(frames - 1);
                        let frac = (cur_pos - idx as f64) as f32;
                        l = chunk.samples[idx * 2] * (1.0 - frac) + chunk.samples[next_idx * 2] * frac;
                        r = chunk.samples[idx * 2 + 1] * (1.0 - frac) + chunk.samples[next_idx * 2 + 1] * frac;
                        let step = (chunk.sample_rate.max(8000) as f64 / dev_rate as f64) * speed;
                        last_pts = Some(
                            chunk.pts_us
                                + ((cur_pos / chunk.sample_rate.max(8000) as f64) * 1_000_000.0) as i64,
                        );
                        cur_pos += step;
                        break;
                    }
                }

                let (cl, cr) = apply_channel_mode(l, r, ch_mode);
                lp_l += alpha_low * (cl - lp_l);
                lp_r += alpha_low * (cr - lp_r);
                let (el, er) = match eq {
                    EqPreset::Flat => (cl, cr),
                    EqPreset::ClearVoice => ((cl - lp_l * 0.42) * 1.18, (cr - lp_r * 0.42) * 1.18),
                    EqPreset::BassBoost => (cl + lp_l * 0.55, cr + lp_r * 0.55),
                };
                let fl = soft_limit(el * gain);
                let fr = soft_limit(er * gain);
                peak = peak.max(fl.abs()).max(fr.abs());

                let base = i * dev_ch;
                if let Some(ref mut out) = out_f32 {
                    out[base] = fl;
                    if dev_ch >= 2 {
                        out[base + 1] = fr;
                    }
                    for extra in 2..dev_ch {
                        out[base + extra] = 0.0;
                    }
                } else if let Some(ref mut out) = out_i16 {
                    out[base] = (fl.clamp(-1.0, 1.0) * 32767.0) as i16;
                    if dev_ch >= 2 {
                        out[base + 1] = (fr.clamp(-1.0, 1.0) * 32767.0) as i16;
                    }
                    for extra in 2..dev_ch {
                        out[base + extra] = 0;
                    }
                }
            }

            let _ = render.ReleaseBuffer(to_write, 0);
            if let Some(pts) = last_pts {
                let pad_us = (padding as i64 * 1_000_000) / dev_rate as i64;
                let adj = (pts - (pad_us as f64 * speed) as i64).max(0);
                sh.clock_us.store(adj, Ordering::Relaxed);
                sh.has_clock.store(true, Ordering::Release);
            } else {
                sh.has_clock.store(false, Ordering::Release);
            }
            sh.peak_x1000
                .store((peak.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
        }

        let _ = client.Stop();
        if co.is_ok() {
            CoUninitialize();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn soft_limiter_protects_300_pct_boost() {
        assert!((soft_limit(0.5) - 0.5).abs() < 1e-5);
        assert!(soft_limit(3.0) < 1.0 && soft_limit(3.0) > 0.9);
        assert!(soft_limit(-3.0) > -1.0 && soft_limit(-3.0) < -0.9);
    }

    #[test]
    fn channel_routing_works() {
        assert_eq!(apply_channel_mode(0.8, 0.2, ChannelMode::LeftOnly), (0.8, 0.8));
        assert_eq!(apply_channel_mode(0.8, 0.2, ChannelMode::RightOnly), (0.2, 0.2));
        assert_eq!(apply_channel_mode(0.8, 0.2, ChannelMode::MonoMix), (0.5, 0.5));
    }
}
