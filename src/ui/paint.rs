//! Immediate-mode antialiased GDI+ canvas over a 32-bpp top-down PARGB DIB,
//! plus lossless Windows WIC PNG saving and CF_DIB clipboard export.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GENERIC_WRITE, HANDLE, HWND};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, SelectObject,
    SetStretchBltMode, StretchDIBits, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, COLORONCOLOR,
    DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Graphics::GdiPlus::{
    CombineModeReplace, FillModeAlternate, FlushIntentionSync, GdipAddPathArc,
    GdipClosePathFigure, GdipCreateBitmapFromScan0, GdipCreateFont, GdipCreateFontFamilyFromName,
    GdipCreateLineBrushFromRect, GdipCreatePath, GdipCreatePen1, GdipCreateSolidFill,
    GdipCreateStringFormat, GdipDeleteBrush, GdipDeleteFont, GdipDeleteFontFamily,
    GdipDeleteGraphics, GdipDeletePath, GdipDeletePen, GdipDeleteStringFormat, GdipDisposeImage,
    GdipDrawEllipse, GdipDrawImageRectRect, GdipDrawLine, GdipDrawLines, GdipDrawPath,
    GdipDrawString, GdipFillEllipse, GdipFillPath, GdipFillPolygon, GdipFillRectangle, GdipFlush,
    GdipGetGenericFontFamilySansSerif, GdipGetImageGraphicsContext, GdipMeasureString,
    GdipResetClip, GdipSetClipPath, GdipSetClipRect, GdipSetInterpolationMode, GdipSetPenColor,
    GdipSetPenEndCap, GdipSetPenLineJoin, GdipSetPenStartCap, GdipSetPenWidth,
    GdipSetPixelOffsetMode, GdipSetSmoothingMode, GdipSetSolidFillColor, GdipSetStringFormatAlign,
    GdipSetStringFormatLineAlign, GdipSetTextRenderingHint, GdiplusShutdown, GdiplusStartup,
    GdiplusStartupInput, GpBitmap, GpBrush, GpFont, GpFontFamily, GpGraphics, GpImage,
    GpLineGradient, GpPath, GpPen, GpSolidFill, GpStringFormat, InterpolationModeHighQualityBicubic,
    LineCapFlat, LineCapRound, LineJoinMiter, LineJoinRound, LinearGradientModeHorizontal,
    LinearGradientModeVertical, PixelOffsetModeHalf, PointF, RectF, SmoothingModeAntiAlias,
    StringAlignmentCenter, StringAlignmentFar, StringAlignmentNear, TextRenderingHintAntiAlias,
    UnitPixel, WrapModeTileFlipXY,
};
use windows::Win32::Graphics::Imaging::{
    CLSID_WICImagingFactory, GUID_ContainerFormatPng, GUID_WICPixelFormat32bppBGRA,
    IWICImagingFactory, WICBitmapEncoderNoCache,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};

use crate::util;

const PIXEL_FORMAT_32BPP_PARGB: i32 = 0xE200B;
const PIXEL_FORMAT_32BPP_RGB: i32 = 0x22009;
const CF_DIB: u32 = 8;
const ICON_ASSET_DIM: i32 = 160;

const BRAND_160_LZMS: &[u8] = include_bytes!("../../assets/brand_160.lzms");
const SETUP_160_LZMS: &[u8] = include_bytes!("../../assets/setup_160.lzms");

#[link(name = "cabinet")]
extern "system" {
    fn CreateDecompressor(
        algorithm: u32,
        allocation_routines: *const std::ffi::c_void,
        decompressor_handle: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn Decompress(
        decompressor_handle: *mut std::ffi::c_void,
        compressed_data: *const u8,
        compressed_data_size: usize,
        uncompressed_buffer: *mut u8,
        uncompressed_buffer_size: usize,
        uncompressed_data_size: *mut usize,
    ) -> i32;
    fn CloseDecompressor(decompressor_handle: *mut std::ffi::c_void) -> i32;
}

fn decode_lzms_pargb(blob: &[u8]) -> Vec<u8> {
    if blob.len() <= 4 {
        return Vec::new();
    }
    let raw_len = u32::from_le_bytes([blob[0], blob[1], blob[2], blob[3]]) as usize;
    let expect = (ICON_ASSET_DIM * ICON_ASSET_DIM * 4) as usize;
    if raw_len != expect {
        return Vec::new();
    }
    const COMPRESS_ALGORITHM_LZMS: u32 = 5;
    unsafe {
        let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut h) == 0 || h.is_null() {
            return Vec::new();
        }
        let mut out = vec![0u8; raw_len];
        let mut out_len: usize = 0;
        let src = &blob[4..];
        let ok = Decompress(h, src.as_ptr(), src.len(), out.as_mut_ptr(), out.len(), &mut out_len);
        CloseDecompressor(h);
        if ok != 0 && out_len == raw_len {
            out
        } else {
            Vec::new()
        }
    }
}

fn brand_pargb() -> &'static [u8] {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    CACHE.get_or_init(|| decode_lzms_pargb(BRAND_160_LZMS)).as_slice()
}

fn setup_pargb() -> &'static [u8] {
    static CACHE: OnceLock<Vec<u8>> = OnceLock::new();
    CACHE.get_or_init(|| decode_lzms_pargb(SETUP_160_LZMS)).as_slice()
}

static TOKEN: AtomicUsize = AtomicUsize::new(0);
static FONT_FAMILY: AtomicUsize = AtomicUsize::new(0);
static INIT_LOCK: Mutex<()> = Mutex::new(());

unsafe fn create_default_font_family() -> *mut GpFontFamily {
    let mut fam: *mut GpFontFamily = std::ptr::null_mut();
    for name in ["Microsoft YaHei UI", "Segoe UI"] {
        let w = util::wide(name);
        if GdipCreateFontFamilyFromName(PCWSTR(w.as_ptr()), std::ptr::null_mut(), &mut fam).0 == 0
            && !fam.is_null()
        {
            return fam;
        }
    }
    GdipGetGenericFontFamilySansSerif(&mut fam);
    fam
}

pub fn init() {
    if TOKEN.load(Ordering::Acquire) != 0 {
        return;
    }
    let _guard = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if TOKEN.load(Ordering::Acquire) != 0 {
        return;
    }
    let input = GdiplusStartupInput { GdiplusVersion: 1, ..Default::default() };
    let mut token = 0usize;
    let mut out = Default::default();
    if unsafe { GdiplusStartup(&mut token, &input, &mut out) }.0 == 0 {
        let fam = unsafe { create_default_font_family() };
        FONT_FAMILY.store(fam as usize, Ordering::Release);
        TOKEN.store(token, Ordering::Release);
    }
}

pub fn shutdown() {
    let _guard = INIT_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let fam = FONT_FAMILY.swap(0, Ordering::AcqRel);
    if fam != 0 {
        unsafe {
            GdipDeleteFontFamily(fam as *mut GpFontFamily);
        }
    }
    let token = TOKEN.swap(0, Ordering::AcqRel);
    if token != 0 {
        unsafe { GdiplusShutdown(token) };
    }
}

pub const fn argb(a: u8, r: u8, g: u8, b: u8) -> u32 {
    ((a as u32) << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

pub const fn with_alpha(c: u32, a: u8) -> u32 {
    (c & 0x00FF_FFFF) | ((a as u32) << 24)
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Align {
    Left,
    Center,
    Right,
}

fn with_wide_stack<R>(s: &str, f: impl FnOnce(&[u16]) -> R) -> R {
    let mut buf = [0u16; 256];
    let mut n = 0usize;
    for u in s.encode_utf16() {
        if n < buf.len() {
            buf[n] = u;
            n += 1;
        } else {
            let heap: Vec<u16> = s.encode_utf16().collect();
            return f(&heap);
        }
    }
    f(&buf[..n])
}

pub struct Canvas {
    pub w: i32,
    pub h: i32,
    dc: HDC,
    bitmap: HBITMAP,
    old: HGDIOBJ,
    gfx: *mut GpGraphics,
    img: *mut GpBitmap,
    bits: *mut u8,
    solid_brush: *mut GpSolidFill,
    pen: *mut GpPen,
    fmt_left: *mut GpStringFormat,
    fmt_center: *mut GpStringFormat,
    fmt_right: *mut GpStringFormat,
    fonts: RefCell<[(u16, bool, *mut GpFont); 12]>,
    font_next: Cell<usize>,
}

impl Canvas {
    pub fn new(w: i32, h: i32) -> Option<Self> {
        let w = w.max(1);
        let h = h.max(1);
        init();
        unsafe {
            let dc = CreateCompatibleDC(HDC::default());
            SetStretchBltMode(dc, COLORONCOLOR);
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits = std::ptr::null_mut();
            let bitmap = CreateDIBSection(HDC::default(), &bi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
            let old = SelectObject(dc, bitmap);
            std::ptr::write_bytes(bits as *mut u8, 0, (w * h * 4) as usize);

            let mut img: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(
                w,
                h,
                w * 4,
                PIXEL_FORMAT_32BPP_PARGB,
                Some(bits as *const u8),
                &mut img,
            )
            .0 != 0
            {
                SelectObject(dc, old);
                let _ = DeleteObject(bitmap);
                let _ = DeleteDC(dc);
                return None;
            }
            let mut gfx: *mut GpGraphics = std::ptr::null_mut();
            GdipGetImageGraphicsContext(img as *mut GpImage, &mut gfx);
            GdipSetSmoothingMode(gfx, SmoothingModeAntiAlias);
            GdipSetTextRenderingHint(gfx, TextRenderingHintAntiAlias);
            GdipSetInterpolationMode(gfx, InterpolationModeHighQualityBicubic);
            GdipSetPixelOffsetMode(gfx, PixelOffsetModeHalf);

            let mut solid_brush: *mut GpSolidFill = std::ptr::null_mut();
            GdipCreateSolidFill(0xFF00_0000, &mut solid_brush);
            let mut pen: *mut GpPen = std::ptr::null_mut();
            GdipCreatePen1(0xFFFF_FFFF, 1.0, UnitPixel, &mut pen);

            let make_fmt = |align| {
                let mut f: *mut GpStringFormat = std::ptr::null_mut();
                GdipCreateStringFormat(0, 0, &mut f);
                GdipSetStringFormatAlign(f, align);
                GdipSetStringFormatLineAlign(f, StringAlignmentCenter);
                f
            };
            let fmt_left = make_fmt(StringAlignmentNear);
            let fmt_center = make_fmt(StringAlignmentCenter);
            let fmt_right = make_fmt(StringAlignmentFar);

            Some(Self {
                w,
                h,
                dc,
                bitmap,
                old,
                gfx,
                img,
                bits: bits as *mut u8,
                solid_brush,
                pen,
                fmt_left,
                fmt_center,
                fmt_right,
                fonts: RefCell::new([(0, false, std::ptr::null_mut()); 12]),
                font_next: Cell::new(0),
            })
        }
    }

    pub fn flush_gdiplus(&self) {
        unsafe {
            GdipFlush(self.gfx, FlushIntentionSync);
        }
    }

    pub fn clear(&self, color: u32) {
        unsafe {
            GdipFlush(self.gfx, FlushIntentionSync);
            std::slice::from_raw_parts_mut(self.bits as *mut u32, (self.w * self.h) as usize)
                .fill(color);
        }
    }

    /// Direct-DIB solid rectangle fill (zero GDI+ overhead; caller calls `flush_gdiplus()` once before a batch).
    pub fn fill_u32_rect(&self, x0: i32, y0: i32, x1: i32, y1: i32, color: u32) {
        let x0 = x0.clamp(0, self.w) as usize;
        let x1 = x1.clamp(0, self.w) as usize;
        let y0 = y0.clamp(0, self.h) as usize;
        let y1 = y1.clamp(0, self.h) as usize;
        if x0 >= x1 || y0 >= y1 {
            return;
        }
        let stride = self.w as usize;
        unsafe {
            let buf = std::slice::from_raw_parts_mut(self.bits as *mut u32, stride * self.h as usize);
            for y in y0..y1 {
                let row = y * stride;
                buf[row + x0..row + x1].fill(color);
            }
        }
    }

    /// Clear only the 0–4 letterbox/pillarbox margin strips outside the opaque video rect.
    pub fn fill_margins(&self, vx: i32, vy: i32, vw: i32, vh: i32, color: u32) {
        let rx0 = vx.clamp(0, self.w);
        let ry0 = vy.clamp(0, self.h);
        let rx1 = (vx + vw).clamp(0, self.w);
        let ry1 = (vy + vh).clamp(0, self.h);
        if rx0 >= rx1 || ry0 >= ry1 {
            self.clear(color);
            return;
        }
        self.flush_gdiplus();
        if ry0 > 0 {
            self.fill_u32_rect(0, 0, self.w, ry0, color);
        }
        if ry1 < self.h {
            self.fill_u32_rect(0, ry1, self.w, self.h, color);
        }
        if rx0 > 0 {
            self.fill_u32_rect(0, ry0, rx0, ry1, color);
        }
        if rx1 < self.w {
            self.fill_u32_rect(rx1, ry0, self.w, ry1, color);
        }
    }

    /// Ultra-fast GDI StretchDIBits path (<1 ms per 1080p frame) for real-time video playback.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_video_fast(
        &self,
        bgra: &[u8],
        iw: i32,
        ih: i32,
        dx: f32,
        dy: f32,
        dw: f32,
        dh: f32,
    ) {
        if iw <= 0 || ih <= 0 || bgra.len() < (iw as usize) * (ih as usize) * 4 || dw <= 0.5 || dh <= 0.5 {
            return;
        }
        unsafe {
            let bi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: iw,
                    biHeight: -ih,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let _ = StretchDIBits(
                self.dc,
                dx.round() as i32,
                dy.round() as i32,
                (dw.round() as i32).max(1),
                (dh.round() as i32).max(1),
                0,
                0,
                iw,
                ih,
                Some(bgra.as_ptr() as *const _),
                &bi,
                DIB_RGB_COLORS,
                SRCCOPY,
            );
            let _ = GdiFlush();
        }
    }

    pub fn blit_to(&self, dst: HDC) {
        unsafe {
            GdipFlush(self.gfx, FlushIntentionSync);
            let _ = BitBlt(dst, 0, 0, self.w, self.h, self.dc, 0, 0, SRCCOPY);
        }
    }

    pub fn read_bgra(&self) -> Vec<u8> {
        let pixels = (self.w * self.h) as usize;
        let mut out = unsafe {
            GdipFlush(self.gfx, FlushIntentionSync);
            std::slice::from_raw_parts(self.bits, pixels * 4).to_vec()
        };
        let u32s = unsafe { std::slice::from_raw_parts_mut(out.as_mut_ptr() as *mut u32, pixels) };
        for px in u32s {
            *px |= 0xFF00_0000;
        }
        out
    }

    #[inline(always)]
    unsafe fn set_brush(&self, color: u32) -> *mut GpBrush {
        GdipSetSolidFillColor(self.solid_brush, color);
        self.solid_brush as *mut GpBrush
    }

    #[inline(always)]
    unsafe fn set_pen(&self, color: u32, width: f32) -> *mut GpPen {
        GdipSetPenColor(self.pen, color);
        GdipSetPenWidth(self.pen, width);
        self.pen
    }

    unsafe fn rounded_path(&self, x: f32, y: f32, w: f32, h: f32, r: f32) -> *mut GpPath {
        let mut p: *mut GpPath = std::ptr::null_mut();
        GdipCreatePath(FillModeAlternate, &mut p);
        let d = (r * 2.0).min(w).min(h).max(0.5);
        GdipAddPathArc(p, x, y, d, d, 180.0, 90.0);
        GdipAddPathArc(p, x + w - d, y, d, d, 270.0, 90.0);
        GdipAddPathArc(p, x + w - d, y + h - d, d, d, 0.0, 90.0);
        GdipAddPathArc(p, x, y + h - d, d, d, 90.0, 90.0);
        GdipClosePathFigure(p);
        p
    }

    pub fn set_clip_rect(&self, x: f32, y: f32, w: f32, h: f32) {
        unsafe {
            GdipSetClipRect(self.gfx, x, y, w, h, CombineModeReplace);
        }
    }

    pub fn reset_clip(&self) {
        unsafe {
            GdipResetClip(self.gfx);
        }
    }

    pub fn fill_rect(&self, x: f32, y: f32, w: f32, h: f32, color: u32) {
        unsafe {
            let b = self.set_brush(color);
            GdipFillRectangle(self.gfx, b, x, y, w, h);
        }
    }

    pub fn fill_rounded(&self, x: f32, y: f32, w: f32, h: f32, r: f32, color: u32) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        unsafe {
            let p = self.rounded_path(x, y, w, h, r);
            let b = self.set_brush(color);
            GdipFillPath(self.gfx, b, p);
            GdipDeletePath(p);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn stroke_rounded(&self, x: f32, y: f32, w: f32, h: f32, r: f32, width: f32, color: u32) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        unsafe {
            let p = self.rounded_path(x, y, w, h, r);
            let pen = self.set_pen(color, width);
            GdipDrawPath(self.gfx, pen, p);
            GdipDeletePath(p);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn fill_rounded_gradient_h(&self, x: f32, y: f32, w: f32, h: f32, r: f32, left: u32, right: u32) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        unsafe {
            let rect = RectF { X: x, Y: y, Width: w.max(1.0), Height: h.max(1.0) };
            let mut brush: *mut GpLineGradient = std::ptr::null_mut();
            if GdipCreateLineBrushFromRect(
                &rect,
                left,
                right,
                LinearGradientModeHorizontal,
                WrapModeTileFlipXY,
                &mut brush,
            )
            .0 == 0
                && !brush.is_null()
            {
                let p = self.rounded_path(x, y, w, h, r);
                GdipFillPath(self.gfx, brush as *mut GpBrush, p);
                GdipDeletePath(p);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    pub fn fill_gradient(&self, x: f32, y: f32, w: f32, h: f32, top: u32, bottom: u32) {
        unsafe {
            let rect = RectF { X: x, Y: y, Width: w.max(1.0), Height: h.max(1.0) };
            let mut brush: *mut GpLineGradient = std::ptr::null_mut();
            if GdipCreateLineBrushFromRect(
                &rect,
                top,
                bottom,
                LinearGradientModeVertical,
                WrapModeTileFlipXY,
                &mut brush,
            )
            .0 == 0
            {
                GdipFillRectangle(self.gfx, brush as *mut GpBrush, x, y, w, h);
                GdipDeleteBrush(brush as *mut GpBrush);
            }
        }
    }

    pub fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32, width: f32, color: u32) {
        unsafe {
            let pen = self.set_pen(color, width);
            GdipDrawLine(self.gfx, pen, x1, y1, x2, y2);
        }
    }

    /// Single-call smooth polyline with round caps & joins (20x faster than segment loop
    /// and eliminates double-alpha dark dots at vertices for translucent highlighters).
    pub fn polyline(&self, pts: &[(f32, f32)], width: f32, color: u32) {
        if pts.len() < 2 {
            return;
        }
        let gpts: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
        unsafe {
            let pen = self.set_pen(color, width);
            GdipSetPenStartCap(pen, LineCapRound);
            GdipSetPenEndCap(pen, LineCapRound);
            GdipSetPenLineJoin(pen, LineJoinRound);
            GdipDrawLines(self.gfx, pen, gpts.as_ptr(), gpts.len() as i32);
            GdipSetPenStartCap(pen, LineCapFlat);
            GdipSetPenEndCap(pen, LineCapFlat);
            GdipSetPenLineJoin(pen, LineJoinMiter);
        }
    }

    pub fn fill_circle(&self, cx: f32, cy: f32, r: f32, color: u32) {
        unsafe {
            let b = self.set_brush(color);
            GdipFillEllipse(self.gfx, b, cx - r, cy - r, r * 2.0, r * 2.0);
        }
    }

    pub fn stroke_ellipse(&self, x: f32, y: f32, w: f32, h: f32, width: f32, color: u32) {
        if w <= 0.5 || h <= 0.5 {
            return;
        }
        unsafe {
            let pen = self.set_pen(color, width);
            GdipDrawEllipse(self.gfx, pen, x, y, w, h);
        }
    }

    pub fn polygon(&self, pts: &[(f32, f32)], color: u32) {
        if pts.len() < 3 {
            return;
        }
        let gpts: Vec<PointF> = pts.iter().map(|&(x, y)| PointF { X: x, Y: y }).collect();
        unsafe {
            let b = self.set_brush(color);
            GdipFillPolygon(self.gfx, b, gpts.as_ptr(), gpts.len() as i32, FillModeAlternate);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn draw_image_crop(
        &self,
        bgra: &[u8],
        iw: i32,
        ih: i32,
        sx: f32,
        sy: f32,
        sw: f32,
        sh: f32,
        dx: f32,
        dy: f32,
        dw: f32,
        dh: f32,
        radius: f32,
    ) {
        if iw <= 0 || ih <= 0 || bgra.len() < (iw * ih * 4) as usize || dw <= 0.5 || dh <= 0.5 {
            return;
        }
        unsafe {
            let mut bmp: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(iw, ih, iw * 4, PIXEL_FORMAT_32BPP_RGB, Some(bgra.as_ptr()), &mut bmp).0 != 0 {
                return;
            }
            if radius > 0.5 {
                let path = self.rounded_path(dx, dy, dw, dh, radius);
                GdipSetClipPath(self.gfx, path, CombineModeReplace);
                GdipDeletePath(path);
            }
            GdipDrawImageRectRect(
                self.gfx,
                bmp as *mut GpImage,
                dx,
                dy,
                dw,
                dh,
                sx,
                sy,
                sw,
                sh,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            if radius > 0.5 {
                GdipResetClip(self.gfx);
            }
            GdipDisposeImage(bmp as *mut GpImage);
        }
    }

    unsafe fn cached_font(&self, size: f32, bold: bool) -> *mut GpFont {
        let clamped = size.max(8.0);
        let key = (clamped * 10.0).round() as u16;
        let mut cache = self.fonts.borrow_mut();
        for &(k, b, f) in cache.iter() {
            if k == key && b == bold && !f.is_null() {
                return f;
            }
        }
        let mut fam = FONT_FAMILY.load(Ordering::Acquire) as *mut GpFontFamily;
        if fam.is_null() {
            fam = create_default_font_family();
            let prev = FONT_FAMILY.compare_exchange(
                0,
                fam as usize,
                Ordering::AcqRel,
                Ordering::Acquire,
            );
            if prev.is_err() {
                GdipDeleteFontFamily(fam);
                fam = FONT_FAMILY.load(Ordering::Acquire) as *mut GpFontFamily;
            }
        }
        let style = if bold { 1 } else { 0 };
        let mut font: *mut GpFont = std::ptr::null_mut();
        GdipCreateFont(fam, clamped, style, UnitPixel, &mut font);
        let slot = self.font_next.get() % cache.len();
        self.font_next.set(slot + 1);
        if !cache[slot].2.is_null() {
            GdipDeleteFont(cache[slot].2);
        }
        cache[slot] = (key, bold, font);
        font
    }

    pub fn text_width(&self, s: &str, size: f32, bold: bool) -> f32 {
        if s.is_empty() {
            return 0.0;
        }
        with_wide_stack(s, |w| unsafe {
            let font = self.cached_font(size, bold);
            let layout = RectF { X: 0.0, Y: 0.0, Width: 4000.0, Height: size * 4.0 };
            let mut bounds = RectF::default();
            GdipMeasureString(
                self.gfx,
                PCWSTR(w.as_ptr()),
                w.len() as i32,
                font,
                &layout,
                self.fmt_left,
                &mut bounds,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            bounds.Width
        })
    }

    #[allow(clippy::too_many_arguments)]
    pub fn text(&self, s: &str, x: f32, y: f32, w: f32, h: f32, size: f32, color: u32, bold: bool, align: Align) {
        if s.is_empty() {
            return;
        }
        with_wide_stack(s, |ws| unsafe {
            let font = self.cached_font(size, bold);
            let fmt = match align {
                Align::Left => self.fmt_left,
                Align::Center => self.fmt_center,
                Align::Right => self.fmt_right,
            };
            let rect = RectF { X: x, Y: y, Width: w.max(1.0), Height: h.max(1.0) };
            let b = self.set_brush(color);
            GdipDrawString(self.gfx, PCWSTR(ws.as_ptr()), ws.len() as i32, font, &rect, fmt, b);
        })
    }

    fn draw_pargb_icon(&self, pargb: &[u8], iw: i32, ih: i32, x: f32, y: f32, size: f32) {
        if iw <= 0 || ih <= 0 || pargb.len() < (iw * ih * 4) as usize || size <= 0.5 {
            return;
        }
        unsafe {
            let mut bmp: *mut GpBitmap = std::ptr::null_mut();
            if GdipCreateBitmapFromScan0(iw, ih, iw * 4, PIXEL_FORMAT_32BPP_PARGB, Some(pargb.as_ptr()), &mut bmp).0 != 0 {
                return;
            }
            GdipDrawImageRectRect(
                self.gfx,
                bmp as *mut GpImage,
                x,
                y,
                size,
                size,
                0.0,
                0.0,
                iw as f32,
                ih as f32,
                UnitPixel,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
            );
            GdipDisposeImage(bmp as *mut GpImage);
        }
    }

    /// Official Aurora-Möbius FrameBeam brand squircle icon.
    pub fn draw_brand_mark(&self, x: f32, y: f32, size: f32) {
        let data = brand_pargb();
        if data.len() == (ICON_ASSET_DIM * ICON_ASSET_DIM * 4) as usize {
            self.draw_pargb_icon(data, ICON_ASSET_DIM, ICON_ASSET_DIM, x, y, size);
            return;
        }
        let r = size * 0.24;
        self.fill_rounded_gradient_h(x, y, size, size, r, argb(255, 0xFD, 0x9C, 0x52), argb(255, 0xE6, 0x52, 0x98));
        self.fill_circle(x + size * 0.5, y + size * 0.5, size * 0.30, argb(245, 0xF8, 0xF2, 0xFA));
        self.fill_circle(x + size * 0.5, y + size * 0.5, size * 0.14, argb(255, 0xED, 0x58, 0x75));
    }

    /// Matching Aurora-Pearl Setup Wizard icon with 3D pearlescent download badge.
    pub fn draw_installer_mark(&self, x: f32, y: f32, size: f32) {
        let data = setup_pargb();
        if data.len() == (ICON_ASSET_DIM * ICON_ASSET_DIM * 4) as usize {
            self.draw_pargb_icon(data, ICON_ASSET_DIM, ICON_ASSET_DIM, x, y, size);
            return;
        }
        self.draw_brand_mark(x, y, size);
    }
}

impl Drop for Canvas {
    fn drop(&mut self) {
        unsafe {
            for &(_, _, f) in self.fonts.borrow().iter() {
                if !f.is_null() {
                    GdipDeleteFont(f);
                }
            }
            if !self.fmt_left.is_null() {
                GdipDeleteStringFormat(self.fmt_left);
            }
            if !self.fmt_center.is_null() {
                GdipDeleteStringFormat(self.fmt_center);
            }
            if !self.fmt_right.is_null() {
                GdipDeleteStringFormat(self.fmt_right);
            }
            if !self.pen.is_null() {
                GdipDeletePen(self.pen);
            }
            if !self.solid_brush.is_null() {
                GdipDeleteBrush(self.solid_brush as *mut GpBrush);
            }
            GdipDeleteGraphics(self.gfx);
            GdipDisposeImage(self.img as *mut GpImage);
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bitmap);
            let _ = DeleteDC(self.dc);
        }
    }
}

pub fn save_png(path: &Path, w: u32, h: u32, bgra: &[u8]) -> Result<(), String> {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let path_w = util::wide(&path.to_string_lossy());
    unsafe {
        let co = CoInitializeEx(None, COINIT_MULTITHREADED);
        let result = (|| -> windows::core::Result<()> {
            let factory: IWICImagingFactory =
                CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;
            let stream = factory.CreateStream()?;
            stream.InitializeFromFilename(PCWSTR(path_w.as_ptr()), GENERIC_WRITE.0)?;
            let encoder = factory.CreateEncoder(&GUID_ContainerFormatPng, std::ptr::null())?;
            encoder.Initialize(&stream, WICBitmapEncoderNoCache)?;

            let mut frame = None;
            let mut props = None;
            encoder.CreateNewFrame(&mut frame, &mut props)?;
            let frame = frame.unwrap();
            frame.Initialize(props.as_ref())?;
            frame.SetSize(w, h)?;
            let mut format = GUID_WICPixelFormat32bppBGRA;
            frame.SetPixelFormat(&mut format)?;
            frame.WritePixels(h, w * 4, bgra)?;
            frame.Commit()?;
            encoder.Commit()?;
            Ok(())
        })();
        if co.is_ok() {
            CoUninitialize();
        }
        result.map_err(|e| format!("保存 PNG 失败: {e}"))
    }
}

pub fn copy_bgra_to_clipboard(hwnd: HWND, bgra: &[u8], w: i32, h: i32) -> bool {
    if w <= 0 || h <= 0 || bgra.len() < (w * h * 4) as usize {
        return false;
    }
    let stride = (w * 4) as usize;
    let hdr_size = std::mem::size_of::<BITMAPINFOHEADER>();
    unsafe {
        if OpenClipboard(hwnd).is_err() {
            return false;
        }
        let mut ok = false;
        let _ = EmptyClipboard();
        if let Ok(hg) = GlobalAlloc(GMEM_MOVEABLE, hdr_size + stride * h as usize) {
            let base = GlobalLock(hg) as *mut u8;
            if !base.is_null() {
                let mut info: BITMAPINFOHEADER = std::mem::zeroed();
                info.biSize = hdr_size as u32;
                info.biWidth = w;
                info.biHeight = h; // bottom-up DIB
                info.biPlanes = 1;
                info.biBitCount = 32;
                info.biSizeImage = (stride * h as usize) as u32;
                std::ptr::write(base as *mut BITMAPINFOHEADER, info);
                let pixels = base.add(hdr_size);
                for row in 0..h as usize {
                    let sy = h as usize - 1 - row;
                    std::ptr::copy_nonoverlapping(
                        bgra.as_ptr().add(sy * stride),
                        pixels.add(row * stride),
                        stride,
                    );
                }
                let _ = GlobalUnlock(hg);
                ok = SetClipboardData(CF_DIB, HANDLE(hg.0)).is_ok();
            }
        }
        let _ = CloseClipboard();
        ok
    }
}
