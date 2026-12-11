//! Pause-to-Annotate teaching overlay & Cadre-compatible screenshot compositor.
//! Supports 12 tools (Pen, Highlighter, Arrow, Line, Rect, 1:1 Square, 1:1 Circle,
//! Text, Real-Pixel Mosaic, Step Badge, Spotlight, 8-Handle Crop), 6 colors, 3 sizes,
//! diagonal watermark, 9 Cadre gradient backdrops, Undo/Redo, WIC PNG & CF_DIB Clipboard.

use std::path::Path;

use windows::Win32::Foundation::HWND;

use crate::config::Backdrop;
use crate::ui::paint::{self, argb, with_alpha, Align, Canvas};

pub type RectTuple = (f32, f32, f32, f32);
pub type DockLayout = (RectTuple, Vec<(RectTuple, DockBtn)>);

pub const COLORS: [u32; 6] = [
    argb(255, 0xE5, 0x48, 0x4D), // Coral Red
    argb(255, 0xE8, 0xA3, 0x3D), // Amber
    argb(255, 0x5D, 0xCA, 0xA5), // Emerald
    argb(255, 0x4C, 0x8D, 0xFF), // Blue
    argb(255, 0xFF, 0xFF, 0xFF), // White
    argb(255, 0x14, 0x16, 0x1C), // Graphite
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tool {
    None,
    Pen,
    Highlighter,
    Arrow,
    Line,
    Rect,
    Square,
    Circle,
    Text,
    Mosaic,
    Step,
    Spotlight,
    Crop,
}

pub const DOCK_TOOLS: [Tool; 12] = [
    Tool::Pen,
    Tool::Highlighter,
    Tool::Arrow,
    Tool::Line,
    Tool::Rect,
    Tool::Square,
    Tool::Circle,
    Tool::Text,
    Tool::Mosaic,
    Tool::Step,
    Tool::Spotlight,
    Tool::Crop,
];

#[derive(Clone, Debug)]
pub struct Shape {
    pub tool: Tool,
    pub color: u32,
    pub size: usize, // 0, 1, 2
    /// Normalized [0..1] coordinates inside the active video content box.
    pub pts: Vec<(f32, f32)>,
    pub text: String,
    pub num: u32,
}

#[derive(Clone, Copy, Debug)]
pub struct CropRect {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub h: f32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum DockBtn {
    Tool(Tool),
    Color(usize),
    Size(usize),
    Watermark,
    Backdrop,
    Undo,
    Redo,
    Clear,
    Pin,
    Save,
    Copy,
    Close,
}

#[derive(Clone, Copy)]
pub enum DragMode {
    None,
    Draw { anchor: (f32, f32) },
    NewCrop { anchor: (f32, f32) },
    MoveCrop { dx: f32, dy: f32 },
    ResizeCrop { handle: usize, start: CropRect },
}

pub struct Annotator {
    pub open: bool,
    pub pinned: bool,
    pub tool: Tool,
    pub color_idx: usize,
    pub size_idx: usize,
    pub watermark: bool,
    pub backdrop: Backdrop,
    pub shapes: Vec<Shape>,
    pub redo: Vec<Shape>,
    pub draft: Option<Shape>,
    pub crop: Option<CropRect>,
    pub drag: DragMode,
    pub hover: Option<DockBtn>,
}

impl Default for Annotator {
    fn default() -> Self {
        Self {
            open: false,
            pinned: false,
            tool: Tool::None,
            color_idx: 0,
            size_idx: 1,
            watermark: false,
            backdrop: Backdrop::Ocean,
            shapes: Vec::new(),
            redo: Vec::new(),
            draft: None,
            crop: None,
            drag: DragMode::None,
            hover: None,
        }
    }
}

fn is_light(c: u32) -> bool {
    let r = ((c >> 16) & 0xFF) as f32;
    let g = ((c >> 8) & 0xFF) as f32;
    let b = (c & 0xFF) as f32;
    0.299 * r + 0.587 * g + 0.114 * b > 190.0
}

impl Annotator {
    pub fn next_step_num(&self) -> u32 {
        self.shapes
            .iter()
            .filter(|s| s.tool == Tool::Step)
            .map(|s| s.num)
            .max()
            .unwrap_or(0)
            + 1
    }

    pub fn undo(&mut self) {
        if let Some(s) = self.shapes.pop() {
            self.redo.push(s);
        }
    }

    pub fn redo_last(&mut self) {
        if let Some(s) = self.redo.pop() {
            self.shapes.push(s);
        }
    }

    pub fn clear(&mut self) {
        self.shapes.clear();
        self.redo.clear();
        self.crop = None;
        self.draft = None;
    }

    pub fn on_play(&mut self) {
        if self.open {
            self.open = false;
            self.draft = None;
            self.drag = DragMode::None;
            if !self.pinned {
                self.shapes.clear();
                self.redo.clear();
                self.crop = None;
            }
        }
    }

    pub fn add_text(&mut self, nx: f32, ny: f32, text: String) {
        if !text.trim().is_empty() {
            self.shapes.push(Shape {
                tool: Tool::Text,
                color: COLORS[self.color_idx],
                size: self.size_idx,
                pts: vec![(nx.clamp(0.0, 1.0), ny.clamp(0.0, 1.0))],
                text,
                num: 0,
            });
            self.redo.clear();
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn render_overlay(
        &self,
        canvas: &Canvas,
        vx: f32,
        vy: f32,
        vw: f32,
        vh: f32,
        src_bgra: Option<(&[u8], i32, i32)>,
        k: f32,
    ) {
        if !self.open && !(self.pinned && (!self.shapes.is_empty() || self.watermark)) {
            return;
        }
        canvas.set_clip_rect(vx, vy, vw, vh);
        render_shapes(canvas, vx, vy, vw, vh, &self.shapes, self.draft.as_ref(), src_bgra);
        if self.watermark {
            render_watermark(canvas, vx, vy, vw, vh);
        }
        canvas.reset_clip();

        if self.open {
            if let Some(c) = self.crop {
                draw_crop_box(canvas, vx, vy, vw, vh, c, src_bgra.map(|(_, w, h)| (w, h)).unwrap_or((1280, 720)), k);
            }
        }
    }

    /// Compute dock geometry: `(plate_rect, buttons)` anchored above bottom transport bar.
    pub fn dock_layout(&self, win_w: i32, win_h: i32, k: f32) -> DockLayout {
        let bw = 28.0 * k;
        let bh = 28.0 * k;
        let gap = 2.5 * k;
        let pad = 6.0 * k;
        let sep = 8.0 * k;

        let row1_w = DOCK_TOOLS.len() as f32 * (bw + gap) - gap;
        let sw = 18.0 * k;
        let bg_w = 72.0 * k;
        let row2_w = COLORS.len() as f32 * (sw + gap)
            + sep
            + 3.0 * (22.0 * k + gap)
            + sep
            + (bw + gap) // watermark
            + (bg_w + gap) // backdrop pill
            + sep
            + 7.0 * (bw + gap) // undo redo clear pin save copy close
            - gap;
        let plate_w = row1_w.max(row2_w) + pad * 2.0;
        let plate_h = bh * 2.0 + 5.0 * k + pad * 2.0;
        let px = ((win_w as f32 - plate_w) * 0.5).max(8.0 * k);
        let py = (win_h as f32 - plate_h - 68.0 * k).max(48.0 * k);

        let mut btns = Vec::with_capacity(32);
        let mut cx = px + (plate_w - row1_w) * 0.5;
        let y1 = py + pad;
        for t in DOCK_TOOLS {
            btns.push(((cx, y1, bw, bh), DockBtn::Tool(t)));
            cx += bw + gap;
        }

        let mut cx2 = px + (plate_w - row2_w) * 0.5;
        let y2 = y1 + bh + 5.0 * k;
        for i in 0..COLORS.len() {
            btns.push(((cx2, y2, sw, bh), DockBtn::Color(i)));
            cx2 += sw + gap;
        }
        cx2 += sep - gap;
        for i in 0..3 {
            btns.push(((cx2, y2, 22.0 * k, bh), DockBtn::Size(i)));
            cx2 += 22.0 * k + gap;
        }
        cx2 += sep - gap;
        btns.push(((cx2, y2, bw, bh), DockBtn::Watermark));
        cx2 += bw + gap;
        btns.push(((cx2, y2, bg_w, bh), DockBtn::Backdrop));
        cx2 += bg_w + gap;
        cx2 += sep - gap;
        for b in [
            DockBtn::Undo,
            DockBtn::Redo,
            DockBtn::Clear,
            DockBtn::Pin,
            DockBtn::Save,
            DockBtn::Copy,
            DockBtn::Close,
        ] {
            btns.push(((cx2, y2, bw, bh), b));
            cx2 += bw + gap;
        }

        ((px, py, plate_w, plate_h), btns)
    }

    pub fn hit_dock(&self, px: i32, py: i32, win_w: i32, win_h: i32, k: f32) -> (bool, Option<DockBtn>) {
        if !self.open {
            return (false, None);
        }
        let ((rx, ry, rw, rh), btns) = self.dock_layout(win_w, win_h, k);
        let (fx, fy) = (px as f32, py as f32);
        let inside = fx >= rx && fx <= rx + rw && fy >= ry && fy <= ry + rh;
        if !inside {
            return (false, None);
        }
        let hit = btns
            .into_iter()
            .find(|((bx, by, bw, bh), _)| fx >= *bx && fx <= bx + bw && fy >= *by && fy <= by + bh)
            .map(|(_, b)| b);
        (true, hit)
    }

    pub fn draw_dock(&self, canvas: &Canvas, win_w: i32, win_h: i32, k: f32) {
        if !self.open {
            return;
        }
        let ((px, py, pw, ph), btns) = self.dock_layout(win_w, win_h, k);
        canvas.fill_rounded(px, py, pw, ph, 11.0 * k, argb(242, 0x19, 0x19, 0x1D));
        canvas.stroke_rounded(px, py, pw, ph, 11.0 * k, 1.0, argb(42, 255, 255, 255));

        for ((bx, by, bw, bh), btn) in btns {
            let active = match btn {
                DockBtn::Tool(t) => self.tool == t,
                DockBtn::Color(i) => self.color_idx == i,
                DockBtn::Size(i) => self.size_idx == i,
                DockBtn::Watermark => self.watermark,
                DockBtn::Pin => self.pinned,
                _ => false,
            };
            let hovered = self.hover == Some(btn);
            if active && !matches!(btn, DockBtn::Color(_)) {
                canvas.fill_rounded(bx, by, bw, bh, 6.0 * k, argb(68, 0x4C, 0x8D, 0xFF));
                canvas.stroke_rounded(bx, by, bw, bh, 6.0 * k, 1.0, argb(120, 0x4C, 0x8D, 0xFF));
            } else if hovered && !matches!(btn, DockBtn::Color(_)) {
                canvas.fill_rounded(bx, by, bw, bh, 6.0 * k, argb(34, 255, 255, 255));
            }
            let (cx, cy) = (bx + bw * 0.5, by + bh * 0.5);
            let tint = if active {
                argb(255, 0x8A, 0xB8, 0xFF)
            } else if hovered {
                argb(255, 0xF2, 0xF2, 0xF5)
            } else {
                argb(255, 0xAC, 0xAC, 0xB6)
            };
            let r = 6.2 * k;
            let lw = 1.65 * k;
            match btn {
                DockBtn::Tool(Tool::Pen) => {
                    canvas.line(cx - r, cy + r, cx + r * 0.6, cy - r * 0.8, lw, tint);
                    canvas.polygon(&[(cx - r, cy + r), (cx - r * 0.4, cy + r * 0.5), (cx - r * 0.85, cy + r * 0.2)], tint);
                }
                DockBtn::Tool(Tool::Highlighter) => {
                    canvas.line(cx - r * 0.8, cy + r * 0.7, cx + r * 0.7, cy - r * 0.7, lw * 2.2, with_alpha(tint, 175));
                }
                DockBtn::Tool(Tool::Arrow) => {
                    canvas.line(cx - r, cy + r, cx + r * 0.4, cy - r * 0.4, lw, tint);
                    canvas.polygon(&[(cx + r, cy - r), (cx + r * 0.1, cy - r * 0.75), (cx + r * 0.75, cy - r * 0.1)], tint);
                }
                DockBtn::Tool(Tool::Line) => canvas.line(cx - r, cy + r, cx + r, cy - r, lw, tint),
                DockBtn::Tool(Tool::Rect) => canvas.stroke_rounded(cx - r, cy - r * 0.72, r * 2.0, r * 1.44, 1.8 * k, lw, tint),
                DockBtn::Tool(Tool::Square) => canvas.stroke_rounded(cx - r * 0.82, cy - r * 0.82, r * 1.64, r * 1.64, 1.5 * k, lw, tint),
                DockBtn::Tool(Tool::Circle) => canvas.stroke_ellipse(cx - r * 0.88, cy - r * 0.88, r * 1.76, r * 1.76, lw, tint),
                DockBtn::Tool(Tool::Text) => canvas.text("T", bx, by, bw, bh, 13.0 * k, tint, true, Align::Center),
                DockBtn::Tool(Tool::Mosaic) => {
                    let c = r * 0.65;
                    for (i, j) in [(0, 0), (1, 1), (2, 0), (0, 2), (2, 2)] {
                        canvas.fill_rect(cx - r + i as f32 * c, cy - r + j as f32 * c, c - 1.0, c - 1.0, tint);
                    }
                }
                DockBtn::Tool(Tool::Step) => {
                    canvas.stroke_ellipse(cx - r, cy - r, r * 2.0, r * 2.0, 1.3 * k, tint);
                    canvas.text("1", bx, by, bw, bh, 10.5 * k, tint, true, Align::Center);
                }
                DockBtn::Tool(Tool::Spotlight) => {
                    canvas.stroke_rounded(cx - r, cy - r * 0.8, r * 2.0, r * 1.6, 2.0 * k, 1.2 * k, with_alpha(tint, 130));
                    canvas.fill_circle(cx, cy, r * 0.42, tint);
                }
                DockBtn::Tool(Tool::Crop) => {
                    canvas.line(cx - r * 0.5, cy - r, cx - r * 0.5, cy + r * 0.55, lw, tint);
                    canvas.line(cx - r * 0.5, cy + r * 0.55, cx + r, cy + r * 0.55, lw, tint);
                    canvas.line(cx - r, cy - r * 0.55, cx + r * 0.5, cy - r * 0.55, lw, tint);
                    canvas.line(cx + r * 0.5, cy - r * 0.55, cx + r * 0.5, cy + r, lw, tint);
                }
                DockBtn::Color(i) => {
                    let col = COLORS[i];
                    canvas.fill_circle(cx, cy, 5.5 * k, col);
                    if active {
                        canvas.stroke_ellipse(cx - 7.5 * k, cy - 7.5 * k, 15.0 * k, 15.0 * k, 1.5 * k, argb(255, 240, 240, 244));
                    } else if i == 5 {
                        canvas.stroke_ellipse(cx - 5.5 * k, cy - 5.5 * k, 11.0 * k, 11.0 * k, 1.0, argb(100, 255, 255, 255));
                    }
                }
                DockBtn::Size(i) => {
                    let rad = (2.2 + i as f32 * 1.5) * k;
                    canvas.fill_circle(cx, cy, rad, tint);
                }
                DockBtn::Watermark => canvas.text("///", bx, by, bw, bh, 11.0 * k, tint, true, Align::Center),
                DockBtn::Backdrop => {
                    canvas.fill_rounded(bx, by + 2.0 * k, bw, bh - 4.0 * k, 5.0 * k, argb(255, 0x26, 0x26, 0x2C));
                    canvas.stroke_rounded(bx, by + 2.0 * k, bw, bh - 4.0 * k, 5.0 * k, 1.0, argb(40, 255, 255, 255));
                    canvas.text(&format!("底·{}", self.backdrop.label()), bx, by, bw, bh, 10.5 * k, argb(255, 0xDC, 0xDC, 0xE2), false, Align::Center);
                }
                DockBtn::Undo => canvas.text("↶", bx, by, bw, bh, 14.0 * k, tint, false, Align::Center),
                DockBtn::Redo => canvas.text("↷", bx, by, bw, bh, 14.0 * k, tint, false, Align::Center),
                DockBtn::Clear => canvas.text("清", bx, by, bw, bh, 11.0 * k, tint, false, Align::Center),
                DockBtn::Pin => canvas.text("固", bx, by, bw, bh, 11.0 * k, tint, false, Align::Center),
                DockBtn::Save => canvas.text("存", bx, by, bw, bh, 11.0 * k, argb(255, 0xE8, 0xA3, 0x3D), true, Align::Center),
                DockBtn::Copy => canvas.text("✓", bx, by, bw, bh, 14.0 * k, argb(255, 0x5D, 0xCA, 0xA5), true, Align::Center),
                DockBtn::Close => canvas.text("×", bx, by, bw, bh, 15.0 * k, argb(255, 0xE5, 0x6B, 0x6B), true, Align::Center),
                DockBtn::Tool(Tool::None) => {}
            }
        }
    }

    /// Composite the frozen video frame + all annotations + active subtitle + watermark
    /// + optional crop + optional Cadre gradient backdrop into a finished top-down BGRA buffer.
    pub fn compose_export(
        &self,
        src_bgra: &[u8],
        src_w: i32,
        src_h: i32,
        subtitle: Option<&str>,
    ) -> Option<(Vec<u8>, i32, i32)> {
        let full = Canvas::new(src_w, src_h)?;
        full.draw_image_crop(
            src_bgra,
            src_w,
            src_h,
            0.0,
            0.0,
            src_w as f32,
            src_h as f32,
            0.0,
            0.0,
            src_w as f32,
            src_h as f32,
            0.0,
        );
        render_shapes(
            &full,
            0.0,
            0.0,
            src_w as f32,
            src_h as f32,
            &self.shapes,
            None,
            Some((src_bgra, src_w, src_h)),
        );
        if let Some(sub) = subtitle {
            if !sub.trim().is_empty() {
                let k = (src_w as f32 / 1280.0).max(0.6);
                let fs = 24.0 * k;
                let tw = full.text_width(sub, fs, false) + 28.0 * k;
                let th = fs * 1.7;
                let bx = (src_w as f32 - tw) * 0.5;
                let by = src_h as f32 - th - 26.0 * k;
                full.fill_rounded(bx, by, tw, th, 8.0 * k, argb(200, 14, 15, 20));
                full.text(sub, bx, by, tw, th, fs, argb(255, 255, 255, 255), false, Align::Center);
            }
        }
        let (cw, ch, region) = match self.crop {
            Some(c) if c.w > 0.02 && c.h > 0.02 => {
                let full_px = full.read_bgra();
                let sx = (c.x * src_w as f32).round().clamp(0.0, (src_w - 2) as f32) as i32;
                let sy = (c.y * src_h as f32).round().clamp(0.0, (src_h - 2) as f32) as i32;
                let cw = (c.w * src_w as f32).round().clamp(2.0, (src_w - sx) as f32) as i32;
                let ch = (c.h * src_h as f32).round().clamp(2.0, (src_h - sy) as f32) as i32;
                let cropped = Canvas::new(cw, ch)?;
                cropped.draw_image_crop(
                    &full_px,
                    src_w,
                    src_h,
                    sx as f32,
                    sy as f32,
                    cw as f32,
                    ch as f32,
                    0.0,
                    0.0,
                    cw as f32,
                    ch as f32,
                    0.0,
                );
                if self.watermark {
                    render_watermark(&cropped, 0.0, 0.0, cw as f32, ch as f32);
                }
                (cw, ch, cropped.read_bgra())
            }
            _ => {
                if self.watermark {
                    render_watermark(&full, 0.0, 0.0, src_w as f32, src_h as f32);
                }
                (src_w, src_h, full.read_bgra())
            }
        };

        let Some((top, bot)) = self.backdrop.colors() else {
            return Some((region, cw, ch));
        };

        // Cadre compose.rs decorative backdrop with padding, rounded corners, and 7-layer shadow
        let pad = ((cw.max(ch) as f32) * 0.055).round().max(28.0) as i32;
        let radius = ((cw.min(ch) as f32) * 0.02).clamp(6.0, 28.0);
        let ow = (cw + pad * 2) & !1;
        let oh = (ch + pad * 2) & !1;
        let adorned = Canvas::new(ow, oh)?;
        adorned.fill_gradient(0.0, 0.0, ow as f32, oh as f32, top, bot);
        let px = pad as f32;
        let py = pad as f32;
        for i in 0..7 {
            let e = i as f32 * 2.2;
            let a = (16 - i * 2).max(0) as u8;
            adorned.fill_rounded(
                px - e,
                py - e + 7.0,
                cw as f32 + e * 2.0,
                ch as f32 + e * 2.0,
                radius + e,
                argb(a, 0, 0, 0),
            );
        }
        adorned.draw_image_crop(
            &region,
            cw,
            ch,
            0.0,
            0.0,
            cw as f32,
            ch as f32,
            px,
            py,
            cw as f32,
            ch as f32,
            radius,
        );
        Some((adorned.read_bgra(), ow, oh))
    }

    pub fn export_to_clipboard(
        &self,
        hwnd: HWND,
        src_bgra: &[u8],
        src_w: i32,
        src_h: i32,
        subtitle: Option<&str>,
    ) -> bool {
        let Some((buf, w, h)) = self.compose_export(src_bgra, src_w, src_h, subtitle) else {
            return false;
        };
        paint::copy_bgra_to_clipboard(hwnd, &buf, w, h)
    }

    pub fn export_to_png(
        &self,
        path: &Path,
        src_bgra: &[u8],
        src_w: i32,
        src_h: i32,
        subtitle: Option<&str>,
    ) -> Result<(i32, i32), String> {
        let (buf, w, h) = self
            .compose_export(src_bgra, src_w, src_h, subtitle)
            .ok_or_else(|| "合成标注画面失败".to_owned())?;
        paint::save_png(path, w as u32, h as u32, &buf)?;
        Ok((w, h))
    }
}

#[allow(clippy::too_many_arguments)]
fn render_shapes(
    canvas: &Canvas,
    vx: f32,
    vy: f32,
    vw: f32,
    vh: f32,
    shapes: &[Shape],
    draft: Option<&Shape>,
    src_bgra: Option<(&[u8], i32, i32)>,
) {
    let k = (vw / 1280.0).max(0.55);
    let to_px = |(nx, ny): (f32, f32)| (vx + nx * vw, vy + ny * vh);
    let widths = [2.2, 3.8, 6.4];
    let fonts = [20.0, 28.0, 38.0];
    let cells = [10.0, 15.0, 22.0];

    // 1. Spotlights (dim outside areas)
    for sh in shapes.iter().chain(draft) {
        if sh.tool != Tool::Spotlight || sh.pts.len() < 2 {
            continue;
        }
        let (x1, y1) = to_px(sh.pts[0]);
        let (x2, y2) = to_px(sh.pts[1]);
        let (lx, rx) = (x1.min(x2), x1.max(x2));
        let (ty, by) = (y1.min(y2), y1.max(y2));
        let dim = argb(158, 0, 0, 0);
        canvas.fill_rect(vx, vy, vw, (ty - vy).max(0.0), dim);
        canvas.fill_rect(vx, by, vw, (vy + vh - by).max(0.0), dim);
        canvas.fill_rect(vx, ty, (lx - vx).max(0.0), (by - ty).max(0.0), dim);
        canvas.fill_rect(rx, ty, (vx + vw - rx).max(0.0), (by - ty).max(0.0), dim);
        canvas.stroke_rounded(lx, ty, (rx - lx).max(1.0), (by - ty).max(1.0), 6.0 * k, 1.5 * k, argb(160, 255, 255, 255));
    }

    // 2. Real-pixel mosaics (direct-DIB u32 fills: 300x faster, zero per-cell GDI+ calls)
    let mut flushed_for_mosaic = false;
    for sh in shapes.iter().chain(draft) {
        if sh.tool != Tool::Mosaic || sh.pts.len() < 2 {
            continue;
        }
        let (x1, y1) = to_px(sh.pts[0]);
        let (x2, y2) = to_px(sh.pts[1]);
        let (lx, rx) = (x1.min(x2), x1.max(x2));
        let (ty, by) = (y1.min(y2), y1.max(y2));
        let cell = (cells[sh.size.min(2)] * k).max(6.0);
        if let Some((buf, iw, ih)) = src_bgra {
            if !flushed_for_mosaic {
                canvas.flush_gdiplus();
                flushed_for_mosaic = true;
            }
            let mut y = ty;
            while y < by {
                let ch = cell.min(by - y);
                let ny = ((y + ch * 0.5) - vy) / vh.max(1.0);
                let sy = ((ny * ih as f32) as i32).clamp(0, ih - 1);
                let py0 = y.floor() as i32;
                let py1 = (y + ch).ceil() as i32;
                let mut x = lx;
                while x < rx {
                    let cw = cell.min(rx - x);
                    let nx = ((x + cw * 0.5) - vx) / vw.max(1.0);
                    let sx = ((nx * iw as f32) as i32).clamp(0, iw - 1);
                    let off = ((sy * iw + sx) * 4) as usize;
                    if off + 2 < buf.len() {
                        let col = argb(255, buf[off + 2], buf[off + 1], buf[off]);
                        canvas.fill_u32_rect(x.floor() as i32, py0, (x + cw).ceil() as i32, py1, col);
                    }
                    x += cell;
                }
                y += cell;
            }
        } else {
            canvas.fill_rect(lx, ty, rx - lx, by - ty, argb(230, 32, 34, 40));
        }
    }

    // 3. Vector strokes, shapes, steps, and text
    for sh in shapes.iter().chain(draft) {
        let sw = (widths[sh.size.min(2)] * k).max(1.6);
        match sh.tool {
            Tool::Pen | Tool::Highlighter => {
                let col = if sh.tool == Tool::Highlighter { with_alpha(sh.color, 96) } else { sh.color };
                let w = if sh.tool == Tool::Highlighter { sw * 4.0 } else { sw };
                if sh.pts.len() >= 2 {
                    let px_pts: Vec<(f32, f32)> = sh.pts.iter().map(|&p| to_px(p)).collect();
                    canvas.polyline(&px_pts, w, col);
                }
            }
            Tool::Line if sh.pts.len() >= 2 => {
                let (x1, y1) = to_px(sh.pts[0]);
                let (x2, y2) = to_px(sh.pts[1]);
                canvas.line(x1, y1, x2, y2, sw, sh.color);
            }
            Tool::Arrow if sh.pts.len() >= 2 => {
                let (x1, y1) = to_px(sh.pts[0]);
                let (x2, y2) = to_px(sh.pts[1]);
                let (dx, dy) = (x2 - x1, y2 - y1);
                let len = dx.hypot(dy).max(1.0);
                let head = (sw * 5.0).max(14.0 * k).min(len * 0.45);
                let (ux, uy) = (dx / len, dy / len);
                canvas.line(x1, y1, x2 - ux * head * 0.78, y2 - uy * head * 0.78, sw, sh.color);
                let (bx, by) = (x2 - ux * head, y2 - uy * head);
                let (px, py) = (-uy * head * 0.42, ux * head * 0.42);
                canvas.polygon(&[(x2, y2), (bx + px, by + py), (bx - px, by - py)], sh.color);
            }
            Tool::Rect | Tool::Square if sh.pts.len() >= 2 => {
                let (x1, y1) = to_px(sh.pts[0]);
                let (x2, y2) = to_px(sh.pts[1]);
                canvas.stroke_rounded(
                    x1.min(x2),
                    y1.min(y2),
                    (x2 - x1).abs().max(1.0),
                    (y2 - y1).abs().max(1.0),
                    4.0 * k,
                    sw,
                    sh.color,
                );
            }
            Tool::Circle if sh.pts.len() >= 2 => {
                let (x1, y1) = to_px(sh.pts[0]);
                let (x2, y2) = to_px(sh.pts[1]);
                canvas.stroke_ellipse(
                    x1.min(x2),
                    y1.min(y2),
                    (x2 - x1).abs().max(1.0),
                    (y2 - y1).abs().max(1.0),
                    sw,
                    sh.color,
                );
            }
            Tool::Step if !sh.pts.is_empty() => {
                let (x1, y1) = to_px(sh.pts[0]);
                let r = ((13.0 + sh.size as f32 * 3.0) * k).max(11.0 * k);
                if sh.pts.len() >= 2 {
                    let (x2, y2) = to_px(sh.pts[1]);
                    if (x2 - x1).hypot(y2 - y1) > r * 1.15 {
                        canvas.line(x1, y1, x2, y2, sw, sh.color);
                        canvas.fill_circle(x2, y2, (3.2 * k).max(sw), sh.color);
                    }
                }
                canvas.fill_circle(x1, y1, r, sh.color);
                let rim = if is_light(sh.color) { argb(120, 0, 0, 0) } else { argb(215, 255, 255, 255) };
                canvas.stroke_ellipse(x1 - r, y1 - r, r * 2.0, r * 2.0, 1.5 * k, rim);
                let fg = if is_light(sh.color) { argb(255, 20, 22, 28) } else { argb(255, 255, 255, 255) };
                canvas.text(&sh.num.to_string(), x1 - r, y1 - r, r * 2.0, r * 2.0, r * 1.15, fg, true, Align::Center);
            }
            Tool::Text if !sh.pts.is_empty() && !sh.text.is_empty() => {
                let (x, y) = to_px(sh.pts[0]);
                let fs = (fonts[sh.size.min(2)] * k).max(14.0);
                let lh = fs * 1.35;
                let lines: Vec<&str> = sh.text.lines().collect();
                let mut max_w = 40.0f32;
                for l in &lines {
                    max_w = max_w.max(canvas.text_width(l, fs, false));
                }
                let pad_x = 9.0 * k;
                let pad_y = 5.0 * k;
                let bh = lines.len() as f32 * lh + pad_y * 2.0;
                let bw = max_w + pad_x * 2.0;
                let bg = if is_light(sh.color) {
                    argb(190, 16, 17, 22)
                } else {
                    argb(225, 244, 245, 248)
                };
                canvas.fill_rounded(x - pad_x, y - pad_y, bw, bh, 6.0 * k, bg);
                canvas.stroke_rounded(x - pad_x, y - pad_y, bw, bh, 6.0 * k, 1.0, argb(42, 255, 255, 255));
                for (i, line) in lines.iter().enumerate() {
                    canvas.text(line, x, y + i as f32 * lh, max_w + 16.0, lh, fs, sh.color, false, Align::Left);
                }
            }
            _ => {}
        }
    }
}

fn render_watermark(canvas: &Canvas, vx: f32, vy: f32, vw: f32, vh: f32) {
    let text = "帧光播放器 · FrameBeam 教学标注";
    let k = (vw / 1280.0).max(0.6);
    let size = (15.0 * k).max(12.0);
    let tw = canvas.text_width(text, size, false);
    let step_x = tw + 80.0 * k;
    let step_y = 72.0 * k;
    let mut row = 0;
    let mut ty = vy;
    while ty < vy + vh {
        let shift = if row % 2 == 0 { 0.0 } else { step_x * 0.5 };
        let mut tx = vx - step_x + shift;
        while tx < vx + vw {
            canvas.text(text, tx, ty, tw + 12.0, 28.0 * k, size, argb(62, 255, 255, 255), false, Align::Left);
            tx += step_x;
        }
        ty += step_y;
        row += 1;
    }
}

pub fn crop_handles(x: f32, y: f32, w: f32, h: f32) -> [(f32, f32); 8] {
    [
        (x, y),
        (x + w * 0.5, y),
        (x + w, y),
        (x + w, y + h * 0.5),
        (x + w, y + h),
        (x + w * 0.5, y + h),
        (x, y + h),
        (x, y + h * 0.5),
    ]
}

#[allow(clippy::too_many_arguments)]
fn draw_crop_box(
    canvas: &Canvas,
    vx: f32,
    vy: f32,
    vw: f32,
    vh: f32,
    c: CropRect,
    native: (i32, i32),
    k: f32,
) {
    let cx = vx + c.x * vw;
    let cy = vy + c.y * vh;
    let cw = c.w * vw;
    let ch = c.h * vh;
    let dim = argb(128, 0, 0, 0);
    canvas.fill_rect(vx, vy, vw, (cy - vy).max(0.0), dim);
    canvas.fill_rect(vx, cy + ch, vw, (vy + vh - (cy + ch)).max(0.0), dim);
    canvas.fill_rect(vx, cy, (cx - vx).max(0.0), ch, dim);
    canvas.fill_rect(cx + cw, cy, (vx + vw - (cx + cw)).max(0.0), ch, dim);

    let blue = argb(255, 0x4C, 0x8D, 0xFF);
    canvas.stroke_rounded(cx, cy, cw.max(1.0), ch.max(1.0), 1.0, 1.6, blue);
    let hs = 3.8 * k;
    for (hx, hy) in crop_handles(cx, cy, cw, ch) {
        canvas.fill_rect(hx - hs, hy - hs, hs * 2.0, hs * 2.0, blue);
        canvas.fill_rect(hx - hs + 1.0, hy - hs + 1.0, hs * 2.0 - 2.0, hs * 2.0 - 2.0, argb(255, 240, 242, 246));
    }
    let label = format!("{} × {}", (c.w * native.0 as f32).round() as i32, (c.h * native.1 as f32).round() as i32);
    let tw = canvas.text_width(&label, 11.5 * k, true) + 14.0 * k;
    let th = 22.0 * k;
    let ly = if cy - th - 6.0 * k >= vy { cy - th - 6.0 * k } else { cy + 6.0 * k };
    canvas.fill_rounded(cx, ly, tw, th, 5.0 * k, argb(236, 20, 22, 28));
    canvas.text(&label, cx, ly, tw, th, 11.5 * k, argb(255, 232, 234, 238), true, Align::Center);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn composes_annotated_export_with_cadre_backdrop() {
        let mut a = Annotator { backdrop: Backdrop::Ocean, ..Default::default() };
        a.shapes.push(Shape {
            tool: Tool::Square,
            color: COLORS[0],
            size: 1,
            pts: vec![(0.1, 0.1), (0.3, 0.45)],
            text: String::new(),
            num: 0,
        });
        a.shapes.push(Shape {
            tool: Tool::Circle,
            color: COLORS[2],
            size: 1,
            pts: vec![(0.4, 0.2), (0.6, 0.55)],
            text: String::new(),
            num: 0,
        });
        a.add_text(0.5, 0.7, "重点标注".into());
        let src = vec![0x30u8; 320 * 180 * 4];
        let (buf, ow, oh) = a.compose_export(&src, 320, 180, Some("测试字幕")).unwrap();
        assert!(ow > 320 && oh > 180);
        assert_eq!(buf.len(), (ow * oh * 4) as usize);
    }
}
