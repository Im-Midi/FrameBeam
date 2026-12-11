//! Tier-1 Native GPU Media Foundation Decoder (`IMFSourceReader`).
//! Zero external binary cost, DXVA2/D3D11 hardware transforms enabled,
//! full `IMF2DBuffer::Lock2D` surface pitch + `CURRENTMEDIATYPECHANGED` + aperture crop handling.

use windows::core::{Interface, GUID, PCWSTR, PROPVARIANT};
use windows::Win32::Media::MediaFoundation::{
    IMF2DBuffer, IMF2DBuffer2, IMFAttributes, IMFMediaBuffer, IMFMediaType, IMFSample,
    IMFSourceReader, MF2DBuffer_LockFlags_Read, MFAudioFormat_Float, MFAudioFormat_PCM,
    MFCreateAttributes, MFCreateMediaType, MFCreateSourceReaderFromURL,
    MFGetStrideForBitmapInfoHeader, MFMediaType_Audio, MFMediaType_Video, MFShutdown, MFStartup,
    MFVideoArea, MFVideoFormat_NV12, MFVideoFormat_RGB32, MFSTARTUP_NOSOCKET, MF_API_VERSION,
    MF_MT_AUDIO_BITS_PER_SAMPLE, MF_MT_AUDIO_NUM_CHANNELS, MF_MT_AUDIO_SAMPLES_PER_SECOND,
    MF_MT_DEFAULT_STRIDE, MF_MT_FRAME_RATE, MF_MT_FRAME_SIZE, MF_MT_GEOMETRIC_APERTURE,
    MF_MT_INTERLACE_MODE, MF_MT_MAJOR_TYPE, MF_MT_MINIMUM_DISPLAY_APERTURE, MF_MT_SUBTYPE,
    MF_PD_DURATION, MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, MF_SDK_VERSION,
    MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED, MF_SOURCE_READERF_ENDOFSTREAM,
    MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED, MF_SOURCE_READER_ALL_STREAMS,
    MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, MF_SOURCE_READER_MEDIASOURCE,
};
use windows::Win32::System::Com::StructuredStorage::PropVariantToInt64;

use crate::engine::{DecodedAudio, DecodedVideo, FrameBuf, FramePool, MediaInfo};
use crate::util;

const MF_VERSION: u32 = (MF_SDK_VERSION << 16) | MF_API_VERSION;
const MFVIDEO_INTERLACE_PROGRESSIVE: u32 = 2;

#[derive(Clone, Copy)]
enum AudioSampleFmt {
    F32,
    I16,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum VideoPixFmt {
    Nv12,
    Rgb32,
}

pub struct MfDecoder {
    reader: IMFSourceReader,
    pub info: MediaInfo,
    video_stream: Option<u32>,
    audio_streams: Vec<u32>,
    active_audio_idx: usize,
    native_w: u32,
    native_h: u32,
    coded_w: u32,
    coded_h: u32,
    crop_x: u32,
    crop_y: u32,
    video_w: u32,
    video_h: u32,
    video_stride: i32,
    video_pix_fmt: VideoPixFmt,
    media_type_changed: bool,
    audio_rate: u32,
    audio_ch: u32,
    audio_fmt: AudioSampleFmt,
}

fn unpack_u64(v: u64) -> (u32, u32) {
    ((v >> 32) as u32, v as u32)
}

fn pack_u64(hi: u32, lo: u32) -> u64 {
    ((hi as u64) << 32) | (lo as u64)
}

unsafe fn read_aperture(mt: &IMFMediaType) -> Option<(u32, u32, u32, u32)> {
    for key in [&MF_MT_MINIMUM_DISPLAY_APERTURE, &MF_MT_GEOMETRIC_APERTURE] {
        let mut area = MFVideoArea::default();
        let bytes = std::slice::from_raw_parts_mut(
            &mut area as *mut MFVideoArea as *mut u8,
            std::mem::size_of::<MFVideoArea>(),
        );
        if mt.GetBlob(key, bytes, None).is_ok() && area.Area.cx > 0 && area.Area.cy > 0 {
            return Some((
                area.OffsetX.value.max(0) as u32,
                area.OffsetY.value.max(0) as u32,
                area.Area.cx as u32,
                area.Area.cy as u32,
            ));
        }
    }
    None
}

impl MfDecoder {
    pub fn open(target: &str, audio_track_idx: usize) -> Result<Self, String> {
        unsafe {
            MFStartup(MF_VERSION, MFSTARTUP_NOSOCKET).map_err(|e| format!("MFStartup: {e}"))?;
            match Self::open_inner(target, audio_track_idx) {
                Ok(d) => Ok(d),
                Err(e) => {
                    let _ = MFShutdown();
                    Err(e)
                }
            }
        }
    }

    pub fn has_video(&self) -> bool {
        self.video_stream.is_some()
    }

    pub fn has_audio(&self) -> bool {
        !self.audio_streams.is_empty()
    }

    pub fn take_media_type_changed(&mut self) -> bool {
        let was = self.media_type_changed;
        self.media_type_changed = false;
        was
    }

    unsafe fn open_inner(target: &str, audio_track_idx: usize) -> Result<Self, String> {
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 2).map_err(|e| format!("MFCreateAttributes: {e}"))?;
        let attrs = attrs.unwrap();
        let _ = attrs.SetUINT32(&MF_SOURCE_READER_ENABLE_VIDEO_PROCESSING, 1);
        let _ = attrs.SetUINT32(&MF_READWRITE_ENABLE_HARDWARE_TRANSFORMS, 1);

        let url = util::wide(target);
        let reader = MFCreateSourceReaderFromURL(PCWSTR(url.as_ptr()), Some(&attrs))
            .map_err(|e| format!("MF open failed: {e}"))?;

        let duration_100ns = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .ok()
            .and_then(|pv| PropVariantToInt64(&pv).ok())
            .unwrap_or(0)
            .max(0);
        let duration_us = duration_100ns / 10;

        // Enumerate streams
        let mut video_stream = None;
        let mut audio_streams = Vec::new();
        for idx in 0..32u32 {
            let Ok(mt) = reader.GetNativeMediaType(idx, 0) else {
                break;
            };
            let Ok(major) = mt.GetGUID(&MF_MT_MAJOR_TYPE) else {
                continue;
            };
            if major == MFMediaType_Video && video_stream.is_none() {
                video_stream = Some(idx);
            } else if major == MFMediaType_Audio {
                audio_streams.push(idx);
            }
        }
        if video_stream.is_none() && audio_streams.is_empty() {
            return Err("未找到可解码的音视频流".into());
        }

        let _ = reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false);

        let mut native_w = 0u32;
        let mut native_h = 0u32;
        let mut fps = 30.0f64;
        let mut video_pix_fmt = VideoPixFmt::Rgb32;

        if let Some(vs) = video_stream {
            let native = reader
                .GetNativeMediaType(vs, 0)
                .map_err(|e| format!("video native type: {e}"))?;
            let (nw, nh) = unpack_u64(native.GetUINT64(&MF_MT_FRAME_SIZE).unwrap_or(pack_u64(1280, 720)));
            if let Some((_, _, aw, ah)) = read_aperture(&native) {
                if aw >= 2 && ah >= 2 && aw <= nw && ah <= nh {
                    native_w = aw;
                    native_h = ah;
                } else {
                    native_w = nw;
                    native_h = nh;
                }
            } else {
                native_w = nw;
                native_h = nh;
            }
            if let Ok(fr) = native.GetUINT64(&MF_MT_FRAME_RATE) {
                let (num, den) = unpack_u64(fr);
                if den > 0 && num > 0 {
                    fps = (num as f64 / den as f64).clamp(1.0, 120.0);
                }
            }
            reader
                .SetStreamSelection(vs, true)
                .map_err(|e| format!("select video: {e}"))?;

            // Negotiate native NV12 first to bypass Media Foundation's slow CPU Video Processor
            // RGB32 color converter (8x faster long-GOP seeking + zero wasted conversion on skipped frames),
            // falling back to RGB32 only when the codec does not support NV12.
            let mut negotiated = false;
            if nw > 3840 {
                let tw = 3840u32;
                let th = (((nh as u64 * 3840) / nw as u64) as u32 & !1).max(2);
                for (subtype, fmt) in [
                    (MFVideoFormat_NV12, VideoPixFmt::Nv12),
                    (MFVideoFormat_RGB32, VideoPixFmt::Rgb32),
                ] {
                    let out = MFCreateMediaType().map_err(|e| e.to_string())?;
                    out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
                    out.SetGUID(&MF_MT_SUBTYPE, &subtype).map_err(|e| e.to_string())?;
                    let _ = out.SetUINT32(&MF_MT_INTERLACE_MODE, MFVIDEO_INTERLACE_PROGRESSIVE);
                    let _ = out.SetUINT64(&MF_MT_FRAME_SIZE, pack_u64(tw, th));
                    if reader.SetCurrentMediaType(vs, None, &out).is_ok() {
                        native_w = tw;
                        native_h = th;
                        video_pix_fmt = fmt;
                        negotiated = true;
                        break;
                    }
                }
            }
            if !negotiated {
                let nv12 = MFCreateMediaType().map_err(|e| e.to_string())?;
                nv12.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
                nv12.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_NV12).map_err(|e| e.to_string())?;
                if reader.SetCurrentMediaType(vs, None, &nv12).is_ok() {
                    video_pix_fmt = VideoPixFmt::Nv12;
                } else {
                    let rgb = MFCreateMediaType().map_err(|e| e.to_string())?;
                    rgb.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Video).map_err(|e| e.to_string())?;
                    rgb.SetGUID(&MF_MT_SUBTYPE, &MFVideoFormat_RGB32).map_err(|e| e.to_string())?;
                    reader
                        .SetCurrentMediaType(vs, None, &rgb)
                        .map_err(|e| format!("MF RGB32 negotiate failed: {e}"))?;
                    video_pix_fmt = VideoPixFmt::Rgb32;
                }
            }
        }

        let mut active_audio_idx = 0usize;
        let mut audio_rate = 48_000u32;
        let mut audio_ch = 2u32;
        let mut audio_fmt = AudioSampleFmt::F32;

        if !audio_streams.is_empty() {
            active_audio_idx = audio_track_idx % audio_streams.len();
            let a_stream = audio_streams[active_audio_idx];
            if reader.SetStreamSelection(a_stream, true).is_ok() {
                let float_mt = MFCreateMediaType().map_err(|e| e.to_string())?;
                float_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| e.to_string())?;
                float_mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_Float).map_err(|e| e.to_string())?;
                let ok_float = reader.SetCurrentMediaType(a_stream, None, &float_mt).is_ok();
                if ok_float {
                    audio_fmt = AudioSampleFmt::F32;
                } else {
                    let pcm_mt = MFCreateMediaType().map_err(|e| e.to_string())?;
                    pcm_mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio).map_err(|e| e.to_string())?;
                    pcm_mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM).map_err(|e| e.to_string())?;
                    let _ = pcm_mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16);
                    if reader.SetCurrentMediaType(a_stream, None, &pcm_mt).is_ok() {
                        audio_fmt = AudioSampleFmt::I16;
                    } else {
                        let _ = reader.SetStreamSelection(a_stream, false);
                        audio_streams.clear();
                    }
                }
                if !audio_streams.is_empty() {
                    if let Ok(cur) = reader.GetCurrentMediaType(a_stream) {
                        audio_rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND).unwrap_or(48_000).max(8000);
                        audio_ch = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS).unwrap_or(2).max(1);
                    }
                }
            }
        }

        let info = MediaInfo {
            width: native_w,
            height: native_h,
            fps,
            duration_us,
            has_video: video_stream.is_some(),
            has_audio: !audio_streams.is_empty(),
            audio_tracks: audio_streams.len(),
            active_audio_track: active_audio_idx,
            backend: "GPU 硬件直解 (Media Foundation)",
            codec_summary: if video_stream.is_some() { "GPU Direct".into() } else { "Audio Direct".into() },
        };

        let mut dec = Self {
            reader,
            info,
            video_stream,
            audio_streams,
            active_audio_idx,
            native_w,
            native_h,
            coded_w: native_w,
            coded_h: native_h,
            crop_x: 0,
            crop_y: 0,
            video_w: native_w,
            video_h: native_h,
            video_stride: if video_pix_fmt == VideoPixFmt::Nv12 { native_w as i32 } else { (native_w * 4) as i32 },
            video_pix_fmt,
            media_type_changed: false,
            audio_rate,
            audio_ch,
            audio_fmt,
        };
        if let Some(vs) = video_stream {
            dec.refresh_video_format(vs);
        }
        Ok(dec)
    }

    unsafe fn refresh_video_format(&mut self, vs: u32) {
        let Ok(cur) = self.reader.GetCurrentMediaType(vs) else {
            return;
        };
        if let Ok(st) = cur.GetGUID(&MF_MT_SUBTYPE) {
            if st == MFVideoFormat_NV12 {
                self.video_pix_fmt = VideoPixFmt::Nv12;
            } else if st == MFVideoFormat_RGB32 {
                self.video_pix_fmt = VideoPixFmt::Rgb32;
            }
        }
        let (cw, ch) = unpack_u64(
            cur.GetUINT64(&MF_MT_FRAME_SIZE)
                .unwrap_or(pack_u64(self.native_w.max(2), self.native_h.max(2))),
        );
        let cw = cw.max(2);
        let ch = ch.max(2);

        let (fourcc, default_row) = match self.video_pix_fmt {
            VideoPixFmt::Nv12 => (MFVideoFormat_NV12.data1, cw as i32),
            VideoPixFmt::Rgb32 => (MFVideoFormat_RGB32.data1, (cw * 4) as i32),
        };
        let mut stride = cur
            .GetUINT32(&MF_MT_DEFAULT_STRIDE)
            .map(|v| v as i32)
            .or_else(|_| MFGetStrideForBitmapInfoHeader(fourcc, cw))
            .unwrap_or(default_row);
        if stride == 0 {
            stride = default_row;
        }

        let (cx, cy, vw, vh) = if let Some((ax, ay, aw, ah)) = read_aperture(&cur) {
            if aw >= 2 && ah >= 2 && ax + aw <= cw && ay + ah <= ch {
                (ax, ay, aw, ah)
            } else {
                (0, 0, cw, ch)
            }
        } else if self.native_w >= 2
            && self.native_h >= 2
            && self.native_w <= cw
            && self.native_h <= ch
            && (cw - self.native_w) <= 64
            && (ch - self.native_h) <= 64
        {
            // H.264/HEVC 16x16 or 32x32 macroblock padding (e.g. 1430x860 padded to 1440x864)
            (0, 0, self.native_w, self.native_h)
        } else {
            (0, 0, cw, ch)
        };

        self.coded_w = cw;
        self.coded_h = ch;
        self.crop_x = cx;
        self.crop_y = cy;
        self.video_w = vw;
        self.video_h = vh;
        self.video_stride = stride;
        self.info.width = vw;
        self.info.height = vh;
        self.media_type_changed = true;
    }

    pub fn seek_us(&mut self, pos_us: i64) -> Result<(), String> {
        unsafe {
            let pv = PROPVARIANT::from(pos_us.max(0) * 10);
            self.reader
                .SetCurrentPosition(&GUID::zeroed(), &pv)
                .map_err(|e| format!("MF seek: {e}"))
        }
    }

    /// Pull the next decoded video frame specifically from the selected video stream.
    /// `IMFSourceReader` queues compressed packets for other selected streams internally,
    /// avoiding multi-hundred-MB RGB32 buffering or A/V interleave deadlocks.
    pub fn read_video(&mut self) -> Result<Option<DecodedVideo>, String> {
        let Some(vs) = self.video_stream else {
            return Ok(None);
        };
        unsafe {
            loop {
                let mut flags = 0u32;
                let mut ts_100ns = 0i64;
                let mut sample: Option<IMFSample> = None;
                self.reader
                    .ReadSample(
                        vs,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts_100ns),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("MF ReadSample(video): {e}"))?;

                let mt_changed = (flags
                    & (MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32
                        | MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED.0 as u32))
                    != 0;
                if mt_changed {
                    self.refresh_video_format(vs);
                }

                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                let Some(sample) = sample else {
                    continue;
                };
                let pts_us = (ts_100ns / 10).max(0);
                if let Some(bgra) = self.extract_video_bgra(&sample)? {
                    return Ok(Some(DecodedVideo::new(pts_us, self.video_w, self.video_h, bgra)));
                }
            }
        }
    }

    /// Pull the next decoded stereo audio packet specifically from the active audio stream.
    pub fn read_audio(&mut self) -> Result<Option<DecodedAudio>, String> {
        if self.audio_streams.is_empty() {
            return Ok(None);
        }
        let a_stream = self.audio_streams[self.active_audio_idx];
        unsafe {
            loop {
                let mut flags = 0u32;
                let mut ts_100ns = 0i64;
                let mut sample: Option<IMFSample> = None;
                self.reader
                    .ReadSample(
                        a_stream,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts_100ns),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("MF ReadSample(audio): {e}"))?;

                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    return Ok(None);
                }
                let Some(sample) = sample else {
                    continue;
                };
                let pts_us = (ts_100ns / 10).max(0);
                let buffer: IMFMediaBuffer = sample
                    .ConvertToContiguousBuffer()
                    .map_err(|e| format!("MF audio buffer: {e}"))?;
                let mut ptr: *mut u8 = std::ptr::null_mut();
                let mut len = 0u32;
                buffer
                    .Lock(&mut ptr, None, Some(&mut len))
                    .map_err(|e| format!("MF audio lock: {e}"))?;
                let stereo = self.copy_audio_stereo(ptr, len as usize);
                let _ = buffer.Unlock();
                if !stereo.is_empty() {
                    return Ok(Some(DecodedAudio {
                        pts_us,
                        sample_rate: self.audio_rate,
                        stereo,
                    }));
                }
            }
        }
    }

    /// Fast keyframe-to-target seek: walks intermediate GOP frames on NV12 without
    /// color-converting or allocating 8 MB BGRA buffers until the target timestamp is reached,
    /// and aborts early if a newer scrub/stop request arrives.
    /// `fast_preview = true` caps the walk at 18 frames (~20 ms) for fluid live scrub dragging.
    pub fn seek_to_video_frame(
        &mut self,
        target_us: i64,
        fast_preview: bool,
        abort: impl Fn() -> bool,
    ) -> Result<Option<DecodedVideo>, String> {
        self.seek_us(target_us)?;
        let Some(vs) = self.video_stream else {
            return Ok(None);
        };
        let max_walk = if fast_preview { 18 } else { 360 };
        unsafe {
            let mut last: Option<(i64, IMFSample)> = None;
            for _ in 0..max_walk {
                if abort() {
                    return Ok(None);
                }
                let mut flags = 0u32;
                let mut ts_100ns = 0i64;
                let mut sample: Option<IMFSample> = None;
                self.reader
                    .ReadSample(
                        vs,
                        0,
                        None,
                        Some(&mut flags),
                        Some(&mut ts_100ns),
                        Some(&mut sample),
                    )
                    .map_err(|e| format!("MF ReadSample(seek): {e}"))?;

                let mt_changed = (flags
                    & (MF_SOURCE_READERF_CURRENTMEDIATYPECHANGED.0 as u32
                        | MF_SOURCE_READERF_NATIVEMEDIATYPECHANGED.0 as u32))
                    != 0;
                if mt_changed {
                    self.refresh_video_format(vs);
                }

                if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
                    break;
                }
                let Some(sample) = sample else {
                    continue;
                };
                let pts_us = (ts_100ns / 10).max(0);
                if pts_us + 40_000 >= target_us || target_us == 0 {
                    if let Some(bgra) = self.extract_video_bgra(&sample)? {
                        return Ok(Some(DecodedVideo::new(pts_us, self.video_w, self.video_h, bgra)));
                    }
                } else {
                    last = Some((pts_us, sample));
                }
            }
            if let Some((pts_us, sample)) = last {
                if let Some(bgra) = self.extract_video_bgra(&sample)? {
                    return Ok(Some(DecodedVideo::new(pts_us, self.video_w, self.video_h, bgra)));
                }
            }
            Ok(None)
        }
    }

    unsafe fn extract_video_bgra(&self, sample: &IMFSample) -> Result<Option<FrameBuf>, String> {
        let count = sample.GetBufferCount().unwrap_or(0);
        let buffer: IMFMediaBuffer = if count == 1 {
            sample
                .GetBufferByIndex(0)
                .map_err(|e| format!("MF GetBufferByIndex: {e}"))?
        } else {
            sample
                .ConvertToContiguousBuffer()
                .map_err(|e| format!("MF ConvertToContiguousBuffer: {e}"))?
        };

        // Fast read-only 2D lock avoids dirtying hardware staging surfaces.
        if let Ok(buf2d2) = buffer.cast::<IMF2DBuffer2>() {
            let mut scanline0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            let mut buf_start: *mut u8 = std::ptr::null_mut();
            let mut buf_len: u32 = 0;
            if buf2d2
                .Lock2DSize(
                    MF2DBuffer_LockFlags_Read,
                    &mut scanline0,
                    &mut pitch,
                    &mut buf_start,
                    &mut buf_len,
                )
                .is_ok()
            {
                let out = match self.video_pix_fmt {
                    VideoPixFmt::Nv12 => self.copy_nv12_2d(scanline0, pitch),
                    VideoPixFmt::Rgb32 => self.copy_from_2d(scanline0, pitch),
                };
                let _ = buf2d2.Unlock2D();
                return Ok(out);
            }
        }

        // Primary fallback: IMF2DBuffer::Lock2D
        if let Ok(buf2d) = buffer.cast::<IMF2DBuffer>() {
            let mut scanline0: *mut u8 = std::ptr::null_mut();
            let mut pitch: i32 = 0;
            if buf2d.Lock2D(&mut scanline0, &mut pitch).is_ok() {
                let out = match self.video_pix_fmt {
                    VideoPixFmt::Nv12 => self.copy_nv12_2d(scanline0, pitch),
                    VideoPixFmt::Rgb32 => self.copy_from_2d(scanline0, pitch),
                };
                let _ = buf2d.Unlock2D();
                return Ok(out);
            }
        }

        // Fallback 1D path when buffer does not expose IMF2DBuffer
        let mut ptr: *mut u8 = std::ptr::null_mut();
        let mut len = 0u32;
        buffer
            .Lock(&mut ptr, None, Some(&mut len))
            .map_err(|e| format!("MF video lock: {e}"))?;
        let out = match self.video_pix_fmt {
            VideoPixFmt::Nv12 => self.copy_nv12_1d(ptr, len as usize),
            VideoPixFmt::Rgb32 => self.copy_from_1d(ptr, len as usize),
        };
        let _ = buffer.Unlock();
        Ok(out)
    }

    unsafe fn copy_nv12_2d(&self, scanline0: *const u8, pitch: i32) -> Option<FrameBuf> {
        if scanline0.is_null() || pitch <= 0 || self.video_w == 0 || self.video_h == 0 {
            return None;
        }
        let w = self.video_w as usize;
        let h = self.video_h as usize;
        let cx = self.crop_x as usize;
        let cy = self.crop_y as usize;
        let stride = pitch as usize;
        let coded_h = self.coded_h.max(self.crop_y + self.video_h) as usize;
        if stride < cx + w {
            return None;
        }
        let uv_base = scanline0.add(coded_h * stride);
        Some(convert_nv12_planes(scanline0, uv_base, stride, cx, cy, w, h))
    }

    unsafe fn copy_nv12_1d(&self, ptr: *const u8, len: usize) -> Option<FrameBuf> {
        if ptr.is_null() || self.video_w == 0 || self.video_h == 0 {
            return None;
        }
        let w = self.video_w as usize;
        let h = self.video_h as usize;
        let cx = self.crop_x as usize;
        let cy = self.crop_y as usize;
        let coded_w = self.coded_w.max(self.crop_x + self.video_w) as usize;
        let coded_h = self.coded_h.max(self.crop_y + self.video_h) as usize;
        let mut stride = self.video_stride.unsigned_abs().max(coded_w as u32) as usize;
        if coded_h > 0 && (len * 2) % (3 * coded_h) == 0 {
            let inferred = (len * 2) / (3 * coded_h);
            if inferred >= coded_w {
                stride = inferred;
            }
        }
        let min_bytes = stride * coded_h + stride * coded_h.div_ceil(2);
        if stride < cx + w || len < min_bytes {
            return None;
        }
        let uv_base = ptr.add(coded_h * stride);
        Some(convert_nv12_planes(ptr, uv_base, stride, cx, cy, w, h))
    }

    unsafe fn copy_from_2d(&self, scanline0: *const u8, pitch: i32) -> Option<FrameBuf> {
        if scanline0.is_null() || self.video_w == 0 || self.video_h == 0 || pitch == 0 {
            return None;
        }
        let w = self.video_w as usize;
        let h = self.video_h as usize;
        let cx = self.crop_x as usize;
        let cy = self.crop_y as usize;
        let row_bytes = w * 4;
        if (pitch.unsigned_abs() as usize) < (cx + w) * 4 {
            return None;
        }
        let mut bgra = FramePool::global().checkout(row_bytes * h);
        let x_off = cx * 4;
        for y in 0..h {
            let src_ptr = scanline0
                .offset(((cy + y) as isize) * (pitch as isize))
                .add(x_off);
            let s_row = std::slice::from_raw_parts(src_ptr as *const u32, w);
            let d_row = std::slice::from_raw_parts_mut(bgra.as_mut_ptr().add(y * row_bytes) as *mut u32, w);
            for x in 0..w {
                d_row[x] = s_row[x] | 0xFF00_0000;
            }
        }
        Some(bgra)
    }

    unsafe fn copy_from_1d(&self, ptr: *const u8, len: usize) -> Option<FrameBuf> {
        if ptr.is_null() || self.video_w == 0 || self.video_h == 0 {
            return None;
        }
        let w = self.video_w as usize;
        let cx = self.crop_x as usize;
        let coded_w = self.coded_w.max(self.crop_x + self.video_w) as usize;
        let coded_h = self.coded_h.max(self.crop_y + self.video_h) as usize;

        let mut stride = self.video_stride.unsigned_abs() as usize;
        if coded_h > 0 && len >= coded_w * 4 * coded_h && len % coded_h == 0 {
            let inferred = len / coded_h;
            if inferred >= coded_w * 4 && inferred % 4 == 0 && (stride < coded_w * 4 || len != stride * coded_h) {
                stride = inferred;
            }
        }
        stride = stride.max((cx + w) * 4);
        if len < stride * coded_h {
            return None;
        }
        let (scan0, signed_pitch) = if self.video_stride < 0 {
            (ptr.add((coded_h - 1) * stride), -(stride as i32))
        } else {
            (ptr, stride as i32)
        };
        self.copy_from_2d(scan0, signed_pitch)
    }

    unsafe fn copy_audio_stereo(&self, ptr: *const u8, len: usize) -> Vec<f32> {
        if ptr.is_null() || len == 0 {
            return Vec::new();
        }
        let ch = self.audio_ch.max(1) as usize;
        match self.audio_fmt {
            AudioSampleFmt::F32 => {
                let count = len / 4;
                let frames = count / ch;
                let s = std::slice::from_raw_parts(ptr as *const f32, frames * ch);
                let mut out = Vec::with_capacity(frames * 2);
                for f in 0..frames {
                    out.push(s[f * ch]);
                    out.push(s[f * ch + 1.min(ch - 1)]);
                }
                out
            }
            AudioSampleFmt::I16 => {
                let count = len / 2;
                let frames = count / ch;
                let s = std::slice::from_raw_parts(ptr as *const i16, frames * ch);
                let mut out = Vec::with_capacity(frames * 2);
                for f in 0..frames {
                    out.push(s[f * ch] as f32 / 32768.0);
                    out.push(s[f * ch + 1.min(ch - 1)] as f32 / 32768.0);
                }
                out
            }
        }
    }
}

impl Drop for MfDecoder {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
        }
    }
}

#[inline(always)]
fn convert_nv12_row_scalar(y_row: &[u8], uv_row: &[u8], d_row: &mut [u8], start_px: usize, w: usize) {
    let mut x = start_px;
    while x + 1 < w {
        let pair = x / 2;
        let u = uv_row[pair * 2] as i32 - 128;
        let v = uv_row[pair * 2 + 1] as i32 - 128;
        let r_uv = 459 * v + 128;
        let g_uv = -55 * u - 136 * v + 128;
        let b_uv = 541 * u + 128;

        let c0 = (y_row[x] as i32 - 16).max(0) * 298;
        let o0 = x * 4;
        d_row[o0] = ((c0 + b_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 1] = ((c0 + g_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 2] = ((c0 + r_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 3] = 0xFF;

        let c1 = (y_row[x + 1] as i32 - 16).max(0) * 298;
        d_row[o0 + 4] = ((c1 + b_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 5] = ((c1 + g_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 6] = ((c1 + r_uv) >> 8).clamp(0, 255) as u8;
        d_row[o0 + 7] = 0xFF;
        x += 2;
    }
    if x < w {
        let pair = x / 2;
        let u = uv_row[pair * 2] as i32 - 128;
        let v = uv_row[pair * 2 + 1] as i32 - 128;
        let c = (y_row[x] as i32 - 16).max(0) * 298;
        let o = x * 4;
        d_row[o] = ((c + 541 * u + 128) >> 8).clamp(0, 255) as u8;
        d_row[o + 1] = ((c - 55 * u - 136 * v + 128) >> 8).clamp(0, 255) as u8;
        d_row[o + 2] = ((c + 459 * v + 128) >> 8).clamp(0, 255) as u8;
        d_row[o + 3] = 0xFF;
    }
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "avx2")]
unsafe fn convert_nv12_2rows_avx2(
    y0_ptr: *const u8,
    y1_ptr: *const u8,
    uv_ptr: *const u8,
    d0_ptr: *mut u8,
    d1_ptr: *mut u8,
    w: usize,
) -> usize {
    use std::arch::x86_64::*;

    let v_zero = _mm256_setzero_si256();
    let v_16 = _mm256_set1_epi32(16);
    let v_128 = _mm256_set1_epi32(128);
    let v_255 = _mm256_set1_epi32(255);
    let v_298 = _mm256_set1_epi32(298);
    let v_459 = _mm256_set1_epi32(459);
    let v_m55 = _mm256_set1_epi32(-55);
    let v_m136 = _mm256_set1_epi32(-136);
    let v_541 = _mm256_set1_epi32(541);
    let v_alpha = _mm256_set1_epi32(0xFF00_0000u32 as i32);
    // Extract U (bytes 0,2,4,6 duplicated for pairs -> lanes 0..7) and V (bytes 1,3,5,7 duplicated)
    let shuf_u = _mm256_setr_epi32(0, 0, 2, 2, 4, 4, 6, 6);
    let shuf_v = _mm256_setr_epi32(1, 1, 3, 3, 5, 5, 7, 7);

    let mut x = 0usize;
    while x + 8 <= w {
        // Load 8 UV bytes (4 chroma pairs covering 8 luma pixels on BOTH rows y0 and y1)
        let uv64 = _mm_loadl_epi64(uv_ptr.add(x) as *const __m128i);
        let uv32 = _mm256_cvtepu8_epi32(uv64);
        let u = _mm256_sub_epi32(_mm256_permutevar8x32_epi32(uv32, shuf_u), v_128);
        let v = _mm256_sub_epi32(_mm256_permutevar8x32_epi32(uv32, shuf_v), v_128);

        let r_uv = _mm256_add_epi32(_mm256_mullo_epi32(v, v_459), v_128);
        let g_uv = _mm256_add_epi32(
            _mm256_add_epi32(_mm256_mullo_epi32(u, v_m55), _mm256_mullo_epi32(v, v_m136)),
            v_128,
        );
        let b_uv = _mm256_add_epi32(_mm256_mullo_epi32(u, v_541), v_128);

        // Row 0 (8 pixels -> 32 BGRA bytes)
        let y0 = _mm256_cvtepu8_epi32(_mm_loadl_epi64(y0_ptr.add(x) as *const __m128i));
        let c0 = _mm256_mullo_epi32(_mm256_max_epi32(_mm256_sub_epi32(y0, v_16), v_zero), v_298);
        let b0 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c0, b_uv), 8), v_zero), v_255);
        let g0 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c0, g_uv), 8), v_zero), v_255);
        let r0 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c0, r_uv), 8), v_zero), v_255);
        let px0 = _mm256_or_si256(
            _mm256_or_si256(b0, _mm256_slli_epi32(g0, 8)),
            _mm256_or_si256(_mm256_slli_epi32(r0, 16), v_alpha),
        );
        _mm256_storeu_si256(d0_ptr.add(x * 4) as *mut __m256i, px0);

        // Row 1 (8 pixels reusing r_uv/g_uv/b_uv -> 32 BGRA bytes)
        let y1 = _mm256_cvtepu8_epi32(_mm_loadl_epi64(y1_ptr.add(x) as *const __m128i));
        let c1 = _mm256_mullo_epi32(_mm256_max_epi32(_mm256_sub_epi32(y1, v_16), v_zero), v_298);
        let b1 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c1, b_uv), 8), v_zero), v_255);
        let g1 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c1, g_uv), 8), v_zero), v_255);
        let r1 = _mm256_min_epi32(_mm256_max_epi32(_mm256_srai_epi32(_mm256_add_epi32(c1, r_uv), 8), v_zero), v_255);
        let px1 = _mm256_or_si256(
            _mm256_or_si256(b1, _mm256_slli_epi32(g1, 8)),
            _mm256_or_si256(_mm256_slli_epi32(r1, 16), v_alpha),
        );
        _mm256_storeu_si256(d1_ptr.add(x * 4) as *mut __m256i, px1);

        x += 8;
    }
    x
}

#[cfg(target_arch = "x86_64")]
#[target_feature(enable = "sse2")]
unsafe fn convert_nv12_2rows_sse2(
    y0_ptr: *const u8,
    y1_ptr: *const u8,
    uv_ptr: *const u8,
    d0_ptr: *mut u8,
    d1_ptr: *mut u8,
    w: usize,
) -> usize {
    use std::arch::x86_64::*;

    #[inline(always)]
    unsafe fn clamp_pack_4(c: __m128i, b_uv: __m128i, g_uv: __m128i, r_uv: __m128i) -> __m128i {
        let zero = _mm_setzero_si128();
        let b = _mm_srai_epi32(_mm_add_epi32(c, b_uv), 8);
        let g = _mm_srai_epi32(_mm_add_epi32(c, g_uv), 8);
        let r = _mm_srai_epi32(_mm_add_epi32(c, r_uv), 8);
        // Pack i32 -> i16 saturated -> u8 saturated (automatically clamps [0, 255] in SSE2!)
        let b8 = _mm_packus_epi16(_mm_packs_epi32(b, zero), zero);
        let g8 = _mm_packus_epi16(_mm_packs_epi32(g, zero), zero);
        let r8 = _mm_packus_epi16(_mm_packs_epi32(r, zero), zero);
        let a8 = _mm_set1_epi8(-1i8);
        let bg = _mm_unpacklo_epi8(b8, g8);
        let ra = _mm_unpacklo_epi8(r8, a8);
        _mm_unpacklo_epi16(bg, ra)
    }

    let v_zero = _mm_setzero_si128();
    let v_16 = _mm_set1_epi16(16);
    let v_298 = _mm_set1_epi16(298);

    let mut x = 0usize;
    while x + 4 <= w {
        let u0 = *uv_ptr.add(x) as i32 - 128;
        let v0 = *uv_ptr.add(x + 1) as i32 - 128;
        let u1 = *uv_ptr.add(x + 2) as i32 - 128;
        let v1 = *uv_ptr.add(x + 3) as i32 - 128;
        let r_uv = _mm_setr_epi32(459 * v0 + 128, 459 * v0 + 128, 459 * v1 + 128, 459 * v1 + 128);
        let g_uv = _mm_setr_epi32(
            -55 * u0 - 136 * v0 + 128,
            -55 * u0 - 136 * v0 + 128,
            -55 * u1 - 136 * v1 + 128,
            -55 * u1 - 136 * v1 + 128,
        );
        let b_uv = _mm_setr_epi32(541 * u0 + 128, 541 * u0 + 128, 541 * u1 + 128, 541 * u1 + 128);

        // Row 0: exact u16x298 -> i32 via mullo + mulhi_epu16
        let y0_raw = _mm_cvtsi32_si128((y0_ptr.add(x) as *const i32).read_unaligned());
        let y0_16 = _mm_subs_epu16(_mm_unpacklo_epi8(y0_raw, v_zero), v_16);
        let c0 = _mm_unpacklo_epi16(_mm_mullo_epi16(y0_16, v_298), _mm_mulhi_epu16(y0_16, v_298));
        _mm_storeu_si128(d0_ptr.add(x * 4) as *mut __m128i, clamp_pack_4(c0, b_uv, g_uv, r_uv));

        // Row 1
        let y1_raw = _mm_cvtsi32_si128((y1_ptr.add(x) as *const i32).read_unaligned());
        let y1_16 = _mm_subs_epu16(_mm_unpacklo_epi8(y1_raw, v_zero), v_16);
        let c1 = _mm_unpacklo_epi16(_mm_mullo_epi16(y1_16, v_298), _mm_mulhi_epu16(y1_16, v_298));
        _mm_storeu_si128(d1_ptr.add(x * 4) as *mut __m128i, clamp_pack_4(c1, b_uv, g_uv, r_uv));

        x += 4;
    }
    x
}

/// Ultra-fast 2-row-at-a-time AVX2/SSE2 BT.709 limited-range NV12 -> BGRA converter
/// backed by `FramePool` (zero steady-state heap allocation, 0-bit-diff exact math).
unsafe fn convert_nv12_planes(
    y_base: *const u8,
    uv_base: *const u8,
    stride: usize,
    cx: usize,
    cy: usize,
    w: usize,
    h: usize,
) -> FrameBuf {
    let mut bgra = FramePool::global().checkout(w * h * 4);
    let uv_x_off = cx & !1;
    let uv_row_bytes = w.div_ceil(2) * 2;
    #[cfg(target_arch = "x86_64")]
    let use_avx2 = (cx & 1) == 0 && std::is_x86_feature_detected!("avx2");
    #[cfg(target_arch = "x86_64")]
    let use_sse2 = (cx & 1) == 0;

    let mut y = 0usize;
    while y < h {
        let sy = cy + y;
        let uv_ptr = uv_base.add((sy / 2) * stride + uv_x_off);
        let uv_row = std::slice::from_raw_parts(uv_ptr, uv_row_bytes);

        // Process two rows sharing the exact same UV row whenever aligned
        if y + 1 < h && (sy & 1) == 0 {
            let y0_ptr = y_base.add(sy * stride + cx);
            let y1_ptr = y_base.add((sy + 1) * stride + cx);
            let d0_ptr = bgra.as_mut_ptr().add(y * w * 4);
            let d1_ptr = bgra.as_mut_ptr().add((y + 1) * w * 4);
            #[cfg(target_arch = "x86_64")]
            let done = if use_avx2 {
                convert_nv12_2rows_avx2(y0_ptr, y1_ptr, uv_ptr, d0_ptr, d1_ptr, w)
            } else if use_sse2 {
                convert_nv12_2rows_sse2(y0_ptr, y1_ptr, uv_ptr, d0_ptr, d1_ptr, w)
            } else {
                0
            };
            #[cfg(not(target_arch = "x86_64"))]
            let done = 0usize;

            if done < w {
                let y0_row = std::slice::from_raw_parts(y0_ptr, w);
                let y1_row = std::slice::from_raw_parts(y1_ptr, w);
                let d0_row = std::slice::from_raw_parts_mut(d0_ptr, w * 4);
                let d1_row = std::slice::from_raw_parts_mut(d1_ptr, w * 4);
                convert_nv12_row_scalar(y0_row, uv_row, d0_row, done, w);
                convert_nv12_row_scalar(y1_row, uv_row, d1_row, done, w);
            }
            y += 2;
        } else {
            let y_row = std::slice::from_raw_parts(y_base.add(sy * stride + cx), w);
            let d_row = &mut bgra[y * w * 4..(y + 1) * w * 4];
            convert_nv12_row_scalar(y_row, uv_row, d_row, 0, w);
            y += 1;
        }
    }
    bgra
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nv12_non_aligned_conversion_preserves_rows_and_colors() {
        // Non-16-aligned active frame (14x6) inside a 16-byte padded stride, coded_h = 8
        let (w, h, stride, coded_h) = (14usize, 6usize, 16usize, 8usize);
        let mut buf = vec![0u8; stride * coded_h + stride * (coded_h / 2)];
        // Top half Y=235 (white), bottom half Y=16 (black); UV=128 (neutral)
        for y in 0..coded_h {
            let luma = if y < 3 { 235u8 } else { 16u8 };
            for x in 0..w {
                buf[y * stride + x] = luma;
            }
        }
        let uv_off = stride * coded_h;
        for b in &mut buf[uv_off..] {
            *b = 128;
        }
        // Make row 0 pixels 0..2 reddish (U=90, V=240)
        buf[uv_off] = 90;
        buf[uv_off + 1] = 240;

        let out = unsafe { convert_nv12_planes(buf.as_ptr(), buf.as_ptr().add(uv_off), stride, 0, 0, w, h) };
        assert_eq!(out.len(), w * h * 4);
        // Pixel (0, 0): reddish with opaque alpha
        assert!(out[2] > 230 && out[0] < 190 && out[3] == 0xFF);
        // Pixel (4, 1): pure neutral white
        let p_white = (w + 4) * 4;
        assert!(out[p_white] >= 250 && out[p_white + 1] >= 250 && out[p_white + 2] >= 250 && out[p_white + 3] == 0xFF);
        // Pixel (13, 5): pure black (last active pixel of last row)
        let p_black = (5 * w + 13) * 4;
        assert_eq!(&out[p_black..p_black + 4], &[0, 0, 0, 0xFF]);
    }

    #[test]
    fn nv12_simd_bit_exact_vs_scalar() {
        for (w, h, stride, cx, cy) in [
            (67usize, 35usize, 80usize, 0usize, 0usize),
            (854, 480, 864, 0, 0),
            (1920, 4, 1920, 0, 0),
            (62, 18, 96, 4, 2),
            (31, 15, 64, 3, 1),
        ] {
            let coded_h = (cy + h + 1) & !1;
            let mut buf = vec![0u8; stride * coded_h + stride * (coded_h / 2)];
            for y in 0..coded_h {
                for x in 0..stride {
                    buf[y * stride + x] = ((x * 37 + y * 53) & 0xFF) as u8;
                }
            }
            let uv_off = stride * coded_h;
            for i in 0..(stride * (coded_h / 2)) {
                buf[uv_off + i] = ((i * 29 + 17) & 0xFF) as u8;
            }
            let simd = unsafe { convert_nv12_planes(buf.as_ptr(), buf.as_ptr().add(uv_off), stride, cx, cy, w, h) };
            let mut scalar = vec![0u8; w * h * 4];
            let uv_x_off = cx & !1;
            let uv_row_bytes = w.div_ceil(2) * 2;
            for y in 0..h {
                let sy = cy + y;
                let y_row = &buf[sy * stride + cx..sy * stride + cx + w];
                let uv_start = uv_off + (sy / 2) * stride + uv_x_off;
                let uv_row = &buf[uv_start..uv_start + uv_row_bytes];
                convert_nv12_row_scalar(y_row, uv_row, &mut scalar[y * w * 4..(y + 1) * w * 4], 0, w);
            }
            assert_eq!(&*simd, scalar.as_slice(), "SIMD/scalar mismatch at {w}x{h} crop=({cx},{cy})");
        }
    }
}
