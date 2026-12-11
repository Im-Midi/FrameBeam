#![cfg_attr(not(test), windows_subsystem = "windows")]

//! FrameBeam Player (帧光播放器) — Self-contained native Win32 + GDI+ setup wizard.
//! Zero runtime dependencies, < 1.5 MB single-file installer, per-user HKCU registration (no UAC).

use std::cell::RefCell;
use std::io::Write;
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};

use framebeam::assoc;
use framebeam::config::{APP_NAME_ZH, VERSION};
use framebeam::playlist::ASSOC_EXTS;
use framebeam::ui::paint::{self, argb, Align, Canvas};
use framebeam::util;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{BOOL, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{BeginPaint, EndPaint, InvalidateRect, PAINTSTRUCT};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture};
use windows::Win32::UI::Shell::SetCurrentProcessExplicitAppUserModelID;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetClientRect, GetMessageW,
    GetSystemMetrics, GetWindowLongPtrW, LoadCursorW, LoadImageW, MessageBoxW, PostMessageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetWindowLongPtrW, ShowWindow,
    TranslateMessage, CS_HREDRAW, CS_VREDRAW, GWLP_USERDATA, HICON, HTCAPTION, ICON_BIG,
    ICON_SMALL, IDC_ARROW, IMAGE_ICON, LR_SHARED, MB_ICONINFORMATION, MB_OK, MSG, SM_CXICON,
    SM_CXSCREEN, SM_CXSMICON, SM_CYICON, SM_CYSCREEN, SM_CYSMICON, SW_SHOW, WM_APP, WM_DESTROY,
    WM_ERASEBKGND, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE, WM_NCLBUTTONDOWN, WM_PAINT,
    WM_SETICON, WNDCLASSEXW, WS_CLIPCHILDREN, WS_POPUP, WS_SYSMENU,
};

#[cfg(feature = "embed-payload")]
const EMBEDDED_PAYLOAD_LZMS: &[u8] = include_bytes!(env!("FRAMEBEAM_LZMS_PATH"));
#[cfg(not(feature = "embed-payload"))]
const EMBEDDED_PAYLOAD_LZMS: &[u8] = &[];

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

fn embedded_raw_len() -> usize {
    if EMBEDDED_PAYLOAD_LZMS.len() > 4 {
        u32::from_le_bytes([
            EMBEDDED_PAYLOAD_LZMS[0],
            EMBEDDED_PAYLOAD_LZMS[1],
            EMBEDDED_PAYLOAD_LZMS[2],
            EMBEDDED_PAYLOAD_LZMS[3],
        ]) as usize
    } else {
        0
    }
}

fn decompress_embedded_payload() -> Result<Vec<u8>, String> {
    let raw_len = embedded_raw_len();
    if raw_len == 0 || EMBEDDED_PAYLOAD_LZMS.len() <= 4 {
        return Err("安装包未内嵌压缩载荷".into());
    }
    const COMPRESS_ALGORITHM_LZMS: u32 = 5;
    unsafe {
        let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
        if CreateDecompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut h) == 0 || h.is_null() {
            return Err("初始化 Windows LZMS 解压引擎失败".into());
        }
        let mut out = vec![0u8; raw_len];
        let mut out_len: usize = 0;
        let src = &EMBEDDED_PAYLOAD_LZMS[4..];
        let ok = Decompress(h, src.as_ptr(), src.len(), out.as_mut_ptr(), out.len(), &mut out_len);
        CloseDecompressor(h);
        if ok == 0 || out_len != raw_len {
            return Err("解压内嵌 帧光播放器.exe 载荷失败".into());
        }
        Ok(out)
    }
}

const WM_INSTALL_UPDATE: u32 = WM_APP + 1;
const DETACHED_PROCESS: u32 = 0x0000_0008;

const WIN_BASE_W: i32 = 640;
const WIN_BASE_H: i32 = 492;

// Aurora-Pearl design tokens sampled directly from the FrameBeam Möbius Ring logo
const BG_PAGE: u32 = argb(255, 0xFC, 0xF8, 0xFB);
const BG_WASH_TOP: u32 = argb(255, 0xFF, 0xF1, 0xEA);
const BG_CARD: u32 = argb(255, 0xFF, 0xFF, 0xFF);
const BG_SUNKEN: u32 = argb(255, 0xF5, 0xEF, 0xF7);
const BG_CHIP_WARM: u32 = argb(255, 0xFF, 0xF4, 0xEC);
const BG_CHIP_ROSE: u32 = argb(255, 0xFF, 0xF0, 0xF5);
const BG_CHIP_PERI: u32 = argb(255, 0xF1, 0xF3, 0xFF);
const SHADOW_CARD: u32 = argb(18, 0x6E, 0x26, 0x56);
const BORDER_SUBTLE: u32 = argb(46, 0xD4, 0x7A, 0xA0);
const BORDER_STRONG: u32 = argb(82, 0xD2, 0x68, 0x98);
const TEXT_PRIMARY: u32 = argb(255, 0x1D, 0x1E, 0x32);
const TEXT_SECONDARY: u32 = argb(255, 0x5B, 0x55, 0x70);
const TEXT_MUTED: u32 = argb(255, 0x8C, 0x84, 0x9F);
const AURORA_LEFT: u32 = argb(255, 0xFF, 0x92, 0x4E);
const AURORA_RIGHT: u32 = argb(255, 0xDE, 0x4C, 0x94);
const AURORA_LEFT_HOVER: u32 = argb(255, 0xFF, 0x9F, 0x60);
const AURORA_RIGHT_HOVER: u32 = argb(255, 0xEB, 0x5B, 0xA3);
const ACCENT_ROSE: u32 = argb(255, 0xDF, 0x45, 0x78);
const ACCENT_APRICOT: u32 = argb(255, 0xC8, 0x5D, 0x24);
const ACCENT_PERI: u32 = argb(255, 0x52, 0x62, 0xC4);
const ACCENT_GREEN: u32 = argb(255, 0x18, 0xA9, 0x67);
const ACCENT_RED: u32 = argb(255, 0xDC, 0x36, 0x52);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Main,
    Choice,
    Installing,
    Done,
    Error,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum HitId {
    None,
    TitleBar,
    Close,
    BrowseDir,
    CheckDefault,
    CheckShortcuts,
    InstallNow,
    ChoiceYesDefault,
    ChoiceNoDefault,
    ChoiceBack,
    LaunchPlayer,
    OpenSystemDefaultApps,
    FinishClose,
    RetryBack,
}

#[derive(Clone)]
struct HitRect {
    id: HitId,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
}

impl HitRect {
    fn contains(&self, px: f32, py: f32) -> bool {
        px >= self.x && px <= self.x + self.w && py >= self.y && py <= self.y + self.h
    }
}

struct SharedProgress {
    pct: f32,
    step: String,
    done: bool,
    err: Option<String>,
    installed_exe: Option<PathBuf>,
    registered_default: bool,
}

struct InstallerState {
    hwnd: HWND,
    dpi: f32,
    page: Page,
    install_dir: PathBuf,
    set_default: bool,
    create_shortcuts: bool,
    hover: HitId,
    hits: Vec<HitRect>,
    progress: Arc<Mutex<SharedProgress>>,
    pct: f32,
    step_text: String,
    error_text: String,
    installed_exe: Option<PathBuf>,
    registered_default: bool,
    payload_kb: u64,
}

fn default_install_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        if !local.trim().is_empty() {
            return PathBuf::from(local).join("Programs").join("FrameBeam");
        }
    }
    PathBuf::from(r"C:\FrameBeam")
}

fn payload_size_kb() -> u64 {
    let raw_len = embedded_raw_len();
    if raw_len > 0 {
        return (raw_len as u64).div_ceil(1024);
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in ["帧光播放器.exe", "framebeam.exe"] {
                if let Ok(meta) = std::fs::metadata(dir.join(name)) {
                    return meta.len().div_ceil(1024);
                }
            }
        }
    }
    760
}

impl InstallerState {
    fn new(hwnd: HWND, dpi: f32) -> Self {
        Self {
            hwnd,
            dpi,
            page: Page::Main,
            install_dir: default_install_dir(),
            set_default: true,
            create_shortcuts: true,
            hover: HitId::None,
            hits: Vec::new(),
            progress: Arc::new(Mutex::new(SharedProgress {
                pct: 0.0,
                step: String::new(),
                done: false,
                err: None,
                installed_exe: None,
                registered_default: false,
            })),
            pct: 0.0,
            step_text: String::new(),
            error_text: String::new(),
            installed_exe: None,
            registered_default: false,
            payload_kb: payload_size_kb(),
        }
    }

    fn s(&self, v: f32) -> f32 {
        v * self.dpi
    }

    fn hit_test(&self, x: f32, y: f32) -> HitId {
        for h in self.hits.iter().rev() {
            if h.contains(x, y) {
                return h.id;
            }
        }
        HitId::None
    }

    fn draw_sculpted_card(&self, canvas: &Canvas, x: f32, y: f32, w: f32, h: f32, r: f32) {
        canvas.fill_rounded(x, y + self.s(3.0), w, h, r, SHADOW_CARD);
        canvas.fill_rounded(x, y, w, h, r, BG_CARD);
        canvas.stroke_rounded(x, y, w, h, r, 1.0, BORDER_SUBTLE);
    }

    fn render(&mut self, canvas: &Canvas) {
        self.hits.clear();
        let w = canvas.w as f32;
        let h = canvas.h as f32;

        // Luminous Aurora-Pearl shell with gentle ambient apricot/coral/periwinkle glows
        canvas.fill_rect(0.0, 0.0, w, h, BG_PAGE);
        canvas.fill_gradient(0.0, 0.0, w, self.s(158.0), BG_WASH_TOP, BG_PAGE);
        canvas.fill_circle(self.s(64.0), self.s(46.0), self.s(135.0), argb(28, 0xFD, 0xA1, 0x54));
        canvas.fill_circle(w - self.s(54.0), self.s(76.0), self.s(140.0), argb(24, 0xFF, 0x6A, 0x82));
        canvas.fill_circle(self.s(76.0), h - self.s(42.0), self.s(135.0), argb(22, 0x79, 0x8F, 0xF5));
        canvas.fill_circle(w - self.s(68.0), h - self.s(36.0), self.s(145.0), argb(20, 0xC2, 0x58, 0xB4));

        // Frosted pearl titlebar
        let hdr_h = self.s(40.0);
        canvas.fill_rect(0.0, 0.0, w, hdr_h, argb(220, 0xFF, 0xFC, 0xFE));
        canvas.fill_rect(0.0, hdr_h - 1.0, w, 1.0, argb(38, 0xD6, 0x7C, 0xA2));
        self.hits.push(HitRect { id: HitId::TitleBar, x: 0.0, y: 0.0, w: w - self.s(48.0), h: hdr_h });

        canvas.draw_brand_mark(self.s(16.0), self.s(10.0), self.s(20.0));
        let tb_title = "帧光播放器 · 安装向导";
        let tb_tw = canvas.text_width(tb_title, self.s(12.0), true);
        canvas.text(
            tb_title,
            self.s(43.0),
            0.0,
            tb_tw + self.s(8.0),
            hdr_h,
            self.s(12.0),
            TEXT_PRIMARY,
            true,
            Align::Left,
        );
        // Version pill
        let ver_txt = format!("v{VERSION}");
        let ver_w = canvas.text_width(&ver_txt, self.s(10.0), true) + self.s(14.0);
        let ver_x = self.s(50.0) + tb_tw;
        let ver_y = (hdr_h - self.s(19.0)) * 0.5;
        canvas.fill_rounded(ver_x, ver_y, ver_w, self.s(19.0), self.s(9.5), BG_CHIP_ROSE);
        canvas.stroke_rounded(ver_x, ver_y, ver_w, self.s(19.0), self.s(9.5), 1.0, BORDER_SUBTLE);
        canvas.text(&ver_txt, ver_x, ver_y, ver_w, self.s(19.0), self.s(10.0), ACCENT_ROSE, true, Align::Center);

        // Soft rounded close button
        let cx = w - self.s(38.0);
        let cy = self.s(7.0);
        let cs = self.s(26.0);
        let close_hov = self.hover == HitId::Close;
        let close_bg = if close_hov { argb(245, 0xEE, 0x48, 0x65) } else { argb(180, 0xF3, 0xE8, 0xF1) };
        let close_fg = if close_hov { argb(255, 0xFF, 0xFF, 0xFF) } else { TEXT_SECONDARY };
        canvas.fill_rounded(cx, cy, cs, cs, self.s(8.0), close_bg);
        canvas.text("✕", cx, cy - self.s(0.5), cs, cs, self.s(11.5), close_fg, false, Align::Center);
        self.hits.push(HitRect { id: HitId::Close, x: cx, y: cy, w: cs, h: cs });

        // Hero strip featuring the 3D Aurora-Pearl Installer Badge
        let hero_y = self.s(52.0);
        let mark_sz = self.s(58.0);
        let mark_x = self.s(24.0);
        canvas.fill_circle(mark_x + mark_sz * 0.5, hero_y + mark_sz * 0.54, mark_sz * 0.48, argb(34, 0xEA, 0x56, 0x86));
        canvas.draw_installer_mark(mark_x, hero_y, mark_sz);

        let tx = self.s(96.0);
        let title_str = format!("安装 {APP_NAME_ZH}");
        let title_w = canvas.text_width(&title_str, self.s(19.0), true);
        canvas.text(
            &title_str,
            tx,
            hero_y + self.s(3.0),
            title_w + self.s(12.0),
            self.s(28.0),
            self.s(19.0),
            TEXT_PRIMARY,
            true,
            Align::Left,
        );

        // Micro-size aurora pill next to title
        let badge_text = format!("微内核 {} KB · 零 UAC", self.payload_kb);
        let bw = canvas.text_width(&badge_text, self.s(10.5), true) + self.s(18.0);
        let bx = (tx + title_w + self.s(14.0)).min(w - self.s(24.0) - bw);
        let by = hero_y + self.s(6.5);
        canvas.fill_rounded(bx, by, bw, self.s(21.0), self.s(10.5), BG_CHIP_ROSE);
        canvas.stroke_rounded(bx, by, bw, self.s(21.0), self.s(10.5), 1.0, BORDER_STRONG);
        canvas.text(&badge_text, bx, by, bw, self.s(21.0), self.s(10.5), ACCENT_ROSE, true, Align::Center);

        canvas.text(
            "独立开源全能音视频播放器 · GPU 硬解 / 逐帧步进 / 暂停教学标注 · MIT 协议",
            tx,
            hero_y + self.s(34.0),
            w - tx - self.s(24.0),
            self.s(20.0),
            self.s(11.8),
            TEXT_SECONDARY,
            false,
            Align::Left,
        );

        // Content area bounds
        let content_x = self.s(24.0);
        let content_y = self.s(124.0);
        let content_w = w - self.s(48.0);
        let content_h = h - content_y - self.s(18.0);

        match self.page {
            Page::Main => self.render_main(canvas, content_x, content_y, content_w, content_h),
            Page::Choice => {
                self.render_main(canvas, content_x, content_y, content_w, content_h);
                self.hits.clear();
                self.hits.push(HitRect { id: HitId::TitleBar, x: 0.0, y: 0.0, w: w - self.s(48.0), h: hdr_h });
                self.hits.push(HitRect { id: HitId::Close, x: cx, y: cy, w: cs, h: cs });
                self.render_choice_overlay(canvas, w, h);
            }
            Page::Installing => self.render_installing(canvas, content_x, content_y, content_w, content_h),
            Page::Done => self.render_done(canvas, content_x, content_y, content_w, content_h),
            Page::Error => self.render_error(canvas, content_x, content_y, content_w, content_h),
        }

        // Crisp outer hairline frame
        canvas.stroke_rounded(0.5, 0.5, w - 1.0, h - 1.0, self.s(12.0), 1.0, argb(76, 0xD8, 0x86, 0xA8));
    }

    fn render_main(&mut self, canvas: &Canvas, x: f32, y: f32, w: f32, h: f32) {
        // 1. Pastel Aurora feature highlight strip (3 pill cards)
        let feat_h = self.s(36.0);
        let chip_gap = self.s(8.0);
        let chip_w = (w - chip_gap * 2.0) / 3.0;
        let chips = [
            ("✦ 45+ 全格式硬件直解", BG_CHIP_WARM, ACCENT_APRICOT, argb(56, 0xF5, 0x9C, 0x52)),
            ("✦ 暂停教学标注工具", BG_CHIP_ROSE, ACCENT_ROSE, argb(56, 0xEC, 0x5A, 0x88)),
            ("✦ 零广告无捆绑 · 开源", BG_CHIP_PERI, ACCENT_PERI, argb(56, 0x7A, 0x8E, 0xF2)),
        ];
        for (idx, (label, bg, fg, bd)) in chips.iter().enumerate() {
            let cx = x + idx as f32 * (chip_w + chip_gap);
            canvas.fill_rounded(cx, y, chip_w, feat_h, self.s(10.0), *bg);
            canvas.stroke_rounded(cx, y, chip_w, feat_h, self.s(10.0), 1.0, *bd);
            canvas.text(label, cx + self.s(4.0), y, chip_w - self.s(8.0), feat_h, self.s(11.3), *fg, true, Align::Center);
        }

        // 2. Sculpted Install Path Card
        let dir_card_y = y + feat_h + self.s(12.0);
        let dir_card_h = self.s(82.0);
        self.draw_sculpted_card(canvas, x, dir_card_y, w, dir_card_h, self.s(13.0));
        let pad = self.s(16.0);
        let ix = x + pad;
        let iw = w - pad * 2.0;

        canvas.text("安装路径", ix, dir_card_y + self.s(10.0), self.s(120.0), self.s(20.0), self.s(12.0), TEXT_SECONDARY, true, Align::Left);

        let dir_box_y = dir_card_y + self.s(34.0);
        let dir_box_h = self.s(36.0);
        let btn_w = self.s(96.0);
        let input_w = iw - btn_w - self.s(10.0);
        canvas.fill_rounded(ix, dir_box_y, input_w, dir_box_h, self.s(9.0), BG_SUNKEN);
        canvas.stroke_rounded(ix, dir_box_y, input_w, dir_box_h, self.s(9.0), 1.0, argb(46, 0xB8, 0x8E, 0xBA));
        let dir_str = self.install_dir.to_string_lossy();
        canvas.text(
            &dir_str,
            ix + self.s(12.0),
            dir_box_y,
            input_w - self.s(20.0),
            dir_box_h,
            self.s(11.8),
            TEXT_PRIMARY,
            false,
            Align::Left,
        );

        let bx = ix + input_w + self.s(10.0);
        let browse_bg = if self.hover == HitId::BrowseDir {
            argb(255, 0xFF, 0xE7, 0xF0)
        } else {
            argb(255, 0xFF, 0xF6, 0xFA)
        };
        canvas.fill_rounded(bx, dir_box_y, btn_w, dir_box_h, self.s(9.0), browse_bg);
        canvas.stroke_rounded(bx, dir_box_y, btn_w, dir_box_h, self.s(9.0), 1.0, BORDER_STRONG);
        canvas.text("更改目录…", bx, dir_box_y, btn_w, dir_box_h, self.s(12.0), TEXT_PRIMARY, true, Align::Center);
        self.hits.push(HitRect { id: HitId::BrowseDir, x: bx, y: dir_box_y, w: btn_w, h: dir_box_h });

        // 3. Sculpted Options Card
        let opt_y = dir_card_y + dir_card_h + self.s(12.0);
        let opt_h = self.s(132.0);
        self.draw_sculpted_card(canvas, x, opt_y, w, opt_h, self.s(13.0));

        self.draw_checkbox(
            canvas,
            x + self.s(10.0),
            opt_y + self.s(8.0),
            w - self.s(20.0),
            self.s(54.0),
            self.set_default,
            &format!("将「{APP_NAME_ZH}」设为系统默认音视频播放器"),
            &format!("关联 MP4 / MKV / MOV / AVI / FLV / MP3 / FLAC 等 {}+ 种常见格式", ASSOC_EXTS.len()),
            HitId::CheckDefault,
        );

        canvas.fill_rect(x + self.s(18.0), opt_y + self.s(66.0), w - self.s(36.0), 1.0, argb(30, 0xCE, 0x80, 0xA6));

        self.draw_checkbox(
            canvas,
            x + self.s(10.0),
            opt_y + self.s(71.0),
            w - self.s(20.0),
            self.s(54.0),
            self.create_shortcuts,
            "创建桌面与开始菜单快捷方式",
            "仅安装到当前用户目录，全程无需管理员 UAC 权限",
            HitId::CheckShortcuts,
        );

        // 4. Footer note + Aurora-Gradient Primary CTA button
        let foot_y = y + h - self.s(44.0);
        canvas.text(
            "开源免费 · 随时可在系统“应用和功能”一键完整卸载",
            x + self.s(2.0),
            foot_y,
            w - self.s(186.0),
            self.s(42.0),
            self.s(11.3),
            TEXT_MUTED,
            false,
            Align::Left,
        );

        let cta_w = self.s(170.0);
        let cta_h = self.s(42.0);
        let cta_x = x + w - cta_w;
        canvas.fill_rounded(cta_x, foot_y + self.s(3.0), cta_w, cta_h, self.s(11.0), argb(48, 0xE2, 0x4C, 0x8A));
        let (gl, gr) = if self.hover == HitId::InstallNow {
            (AURORA_LEFT_HOVER, AURORA_RIGHT_HOVER)
        } else {
            (AURORA_LEFT, AURORA_RIGHT)
        };
        canvas.fill_rounded_gradient_h(cta_x, foot_y, cta_w, cta_h, self.s(11.0), gl, gr);
        canvas.text("立即安装", cta_x, foot_y, cta_w, cta_h, self.s(14.0), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
        self.hits.push(HitRect { id: HitId::InstallNow, x: cta_x, y: foot_y, w: cta_w, h: cta_h });
    }

    #[allow(clippy::too_many_arguments)]
    fn draw_checkbox(
        &mut self,
        canvas: &Canvas,
        x: f32,
        y: f32,
        w: f32,
        h: f32,
        checked: bool,
        title: &str,
        sub: &str,
        id: HitId,
    ) {
        let hover = self.hover == id;
        if hover {
            canvas.fill_rounded(x, y, w, h, self.s(9.0), argb(255, 0xFC, 0xF3, 0xF8));
        }

        let box_sz = self.s(20.0);
        let bx = x + self.s(10.0);
        let by = y + (h - box_sz) * 0.5;
        if checked {
            canvas.fill_rounded_gradient_h(bx, by, box_sz, box_sz, self.s(6.0), AURORA_LEFT, AURORA_RIGHT);
            canvas.text("✓", bx, by - self.s(0.5), box_sz, box_sz, self.s(12.5), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
        } else {
            canvas.fill_rounded(bx, by, box_sz, box_sz, self.s(6.0), BG_SUNKEN);
            canvas.stroke_rounded(bx, by, box_sz, box_sz, self.s(6.0), 1.3, BORDER_STRONG);
        }

        let tx = bx + box_sz + self.s(12.0);
        let tw = w - box_sz - self.s(30.0);
        canvas.text(title, tx, y + self.s(7.0), tw, self.s(21.0), self.s(12.8), TEXT_PRIMARY, true, Align::Left);
        canvas.text(sub, tx, y + self.s(28.0), tw, self.s(19.0), self.s(11.0), TEXT_MUTED, false, Align::Left);
        self.hits.push(HitRect { id, x, y, w, h });
    }

    fn render_choice_overlay(&mut self, canvas: &Canvas, w: f32, h: f32) {
        // Soft plum-tinted translucent backdrop scrim
        canvas.fill_rounded(0.0, 0.0, w, h, self.s(12.0), argb(138, 0x24, 0x1A, 0x36));

        // Centered sculpted white modal
        let mw = self.s(524.0);
        let mh = self.s(304.0);
        let mx = (w - mw) * 0.5;
        let my = (h - mh) * 0.5 + self.s(10.0);

        canvas.fill_rounded(mx, my + self.s(6.0), mw, mh, self.s(16.0), argb(46, 0x38, 0x14, 0x38));
        canvas.fill_rounded(mx, my, mw, mh, self.s(16.0), BG_CARD);
        canvas.stroke_rounded(mx, my, mw, mh, self.s(16.0), 1.2, argb(110, 0xEA, 0x6C, 0x9C));

        let pad = self.s(22.0);
        let ix = mx + pad;
        let iw = mw - pad * 2.0;

        // Top badge row
        canvas.draw_brand_mark(ix, my + self.s(18.0), self.s(30.0));
        let tag_x = ix + self.s(38.0);
        let tag_y = my + self.s(22.5);
        canvas.fill_rounded(tag_x, tag_y, self.s(74.0), self.s(21.0), self.s(10.5), BG_CHIP_ROSE);
        canvas.stroke_rounded(tag_x, tag_y, self.s(74.0), self.s(21.0), self.s(10.5), 1.0, BORDER_STRONG);
        canvas.text("播放器设置", tag_x, tag_y, self.s(74.0), self.s(21.0), self.s(10.5), ACCENT_ROSE, true, Align::Center);

        canvas.text(
            &format!("是否将「{APP_NAME_ZH}」设为系统默认音视频播放器？"),
            ix,
            my + self.s(54.0),
            iw,
            self.s(26.0),
            self.s(15.2),
            TEXT_PRIMARY,
            true,
            Align::Left,
        );

        canvas.text(
            "设为默认后，双击 MP4 / MKV / MOV / AVI / FLV / RMVB / MP3 / FLAC 等 38+ 格式即可毫秒级起播，随时可恢复。",
            ix,
            my + self.s(82.0),
            iw,
            self.s(34.0),
            self.s(11.3),
            TEXT_SECONDARY,
            false,
            Align::Left,
        );

        // Card 1: Recommended Aurora Blush Choice Card
        let c1_y = my + self.s(124.0);
        let c1_h = self.s(62.0);
        let c1_hov = self.hover == HitId::ChoiceYesDefault;
        let c1_bg = if c1_hov { argb(255, 0xFF, 0xEA, 0xF0) } else { argb(255, 0xFF, 0xF5, 0xF7) };
        canvas.fill_rounded(ix, c1_y + self.s(2.0), iw, c1_h, self.s(12.0), argb(24, 0xE6, 0x4E, 0x86));
        canvas.fill_rounded(ix, c1_y, iw, c1_h, self.s(12.0), c1_bg);
        canvas.stroke_rounded(ix, c1_y, iw, c1_h, self.s(12.0), 1.4, if c1_hov { ACCENT_ROSE } else { argb(155, 0xEE, 0x62, 0x90) });
        canvas.text(
            "设为系统默认音视频播放器并安装",
            ix + self.s(16.0),
            c1_y + self.s(9.0),
            iw - self.s(86.0),
            self.s(22.0),
            self.s(13.2),
            TEXT_PRIMARY,
            true,
            Align::Left,
        );
        // Recommended gradient pill
        let rec_w = self.s(46.0);
        let rec_x = ix + iw - rec_w - self.s(14.0);
        let rec_y = c1_y + self.s(10.0);
        canvas.fill_rounded_gradient_h(rec_x, rec_y, rec_w, self.s(20.0), self.s(10.0), AURORA_LEFT, AURORA_RIGHT);
        canvas.text("推荐", rec_x, rec_y, rec_w, self.s(20.0), self.s(10.5), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
        canvas.text(
            "自动注册当前用户音视频关联与右键菜单，安装完成后可一键确认系统默认应用。",
            ix + self.s(16.0),
            c1_y + self.s(33.0),
            iw - self.s(32.0),
            self.s(20.0),
            self.s(11.0),
            TEXT_SECONDARY,
            false,
            Align::Left,
        );
        self.hits.push(HitRect { id: HitId::ChoiceYesDefault, x: ix, y: c1_y, w: iw, h: c1_h });

        // Card 2: Secondary White Choice Card
        let c2_y = c1_y + c1_h + self.s(10.0);
        let c2_h = self.s(56.0);
        let c2_hov = self.hover == HitId::ChoiceNoDefault;
        let c2_bg = if c2_hov { argb(255, 0xFA, 0xF3, 0xFB) } else { BG_CARD };
        canvas.fill_rounded(ix, c2_y, iw, c2_h, self.s(12.0), c2_bg);
        canvas.stroke_rounded(ix, c2_y, iw, c2_h, self.s(12.0), 1.0, if c2_hov { BORDER_STRONG } else { BORDER_SUBTLE });
        canvas.text(
            "仅安装帧光播放器，保持现有默认设置",
            ix + self.s(16.0),
            c2_y + self.s(8.0),
            iw - self.s(32.0),
            self.s(21.0),
            self.s(12.8),
            TEXT_PRIMARY,
            true,
            Align::Left,
        );
        canvas.text(
            "不修改当前系统默认播放器，后续仍可在播放器右键菜单中随时启用关联。",
            ix + self.s(16.0),
            c2_y + self.s(30.0),
            iw - self.s(32.0),
            self.s(19.0),
            self.s(11.0),
            TEXT_MUTED,
            false,
            Align::Left,
        );
        self.hits.push(HitRect { id: HitId::ChoiceNoDefault, x: ix, y: c2_y, w: iw, h: c2_h });

        // Back link pill
        let back_w = self.s(148.0);
        let back_h = self.s(28.0);
        let back_x = mx + (mw - back_w) * 0.5;
        let back_y = c2_y + c2_h + self.s(12.0);
        let back_hov = self.hover == HitId::ChoiceBack;
        if back_hov {
            canvas.fill_rounded(back_x, back_y, back_w, back_h, self.s(8.0), BG_SUNKEN);
        }
        canvas.text(
            "← 返回修改安装选项",
            back_x,
            back_y,
            back_w,
            back_h,
            self.s(11.8),
            if back_hov { TEXT_PRIMARY } else { TEXT_MUTED },
            false,
            Align::Center,
        );
        self.hits.push(HitRect { id: HitId::ChoiceBack, x: back_x, y: back_y, w: back_w, h: back_h });
    }

    fn render_installing(&mut self, canvas: &Canvas, x: f32, y: f32, w: f32, h: f32) {
        self.draw_sculpted_card(canvas, x, y, w, h, self.s(15.0));
        let pad = self.s(30.0);
        let ix = x + pad;
        let iw = w - pad * 2.0;

        // Centered Aurora Möbius hero emblem with concentric pastel aurora halos
        let cx = x + w * 0.5;
        let emblem_cy = y + self.s(74.0);
        canvas.fill_circle(cx, emblem_cy, self.s(54.0), argb(26, 0xFF, 0x8A, 0x62));
        canvas.fill_circle(cx, emblem_cy, self.s(42.0), argb(32, 0xEC, 0x5A, 0x98));
        let sz = self.s(64.0);
        canvas.draw_brand_mark(cx - sz * 0.5, emblem_cy - sz * 0.5, sz);

        canvas.text(
            "正在极速部署帧光播放器…",
            ix,
            y + self.s(134.0),
            iw,
            self.s(28.0),
            self.s(16.5),
            TEXT_PRIMARY,
            true,
            Align::Center,
        );
        canvas.text(
            &self.step_text,
            ix,
            y + self.s(166.0),
            iw,
            self.s(22.0),
            self.s(12.0),
            TEXT_SECONDARY,
            false,
            Align::Center,
        );

        // Smooth Aurora-Gradient capsule progress bar + percentage pill
        let bar_y = y + self.s(208.0);
        let bar_h = self.s(14.0);
        let pct_w = self.s(56.0);
        let track_w = iw - pct_w - self.s(12.0);
        canvas.fill_rounded(ix, bar_y, track_w, bar_h, self.s(7.0), BG_SUNKEN);
        canvas.stroke_rounded(ix, bar_y, track_w, bar_h, self.s(7.0), 1.0, BORDER_SUBTLE);
        let clamped = self.pct.clamp(0.0, 1.0);
        let fill_w = (track_w * clamped).max(self.s(14.0)).min(track_w);
        if clamped > 0.01 {
            canvas.fill_rounded_gradient_h(ix, bar_y, fill_w, bar_h, self.s(7.0), AURORA_LEFT, AURORA_RIGHT);
        }

        let pct_x = ix + track_w + self.s(12.0);
        let pct_y = bar_y - self.s(5.0);
        let pct_label = format!("{}%", (clamped * 100.0).round() as i32);
        canvas.fill_rounded(pct_x, pct_y, pct_w, self.s(24.0), self.s(12.0), BG_CHIP_ROSE);
        canvas.stroke_rounded(pct_x, pct_y, pct_w, self.s(24.0), self.s(12.0), 1.0, BORDER_STRONG);
        canvas.text(&pct_label, pct_x, pct_y, pct_w, self.s(24.0), self.s(11.5), ACCENT_ROSE, true, Align::Center);

        // 4 stage milestone chips
        let stages = [(0.15f32, "创建目录"), (0.40, "释放微内核"), (0.60, "卸载注册"), (0.85, "格式关联")];
        let sg = self.s(8.0);
        let sw = (iw - sg * 3.0) / 4.0;
        let sy = y + self.s(254.0);
        for (i, (at, label)) in stages.iter().enumerate() {
            let sx = ix + i as f32 * (sw + sg);
            let active = clamped >= *at;
            let (bg, fg, bd) = if active {
                (BG_CHIP_ROSE, ACCENT_ROSE, BORDER_STRONG)
            } else {
                (BG_SUNKEN, TEXT_MUTED, argb(32, 0xB8, 0x98, 0xBE))
            };
            canvas.fill_rounded(sx, sy, sw, self.s(28.0), self.s(14.0), bg);
            canvas.stroke_rounded(sx, sy, sw, self.s(28.0), self.s(14.0), 1.0, bd);
            canvas.text(label, sx, sy, sw, self.s(28.0), self.s(11.0), fg, active, Align::Center);
        }
    }

    fn render_done(&mut self, canvas: &Canvas, x: f32, y: f32, w: f32, h: f32) {
        self.draw_sculpted_card(canvas, x, y, w, h, self.s(15.0));
        let pad = self.s(24.0);
        let ix = x + pad;
        let iw = w - pad * 2.0;

        // Aurora emblem + emerald completion badge
        let cx = x + w * 0.5;
        let cy = y + self.s(62.0);
        canvas.fill_circle(cx, cy, self.s(44.0), argb(26, 0xFF, 0x88, 0x68));
        let sz = self.s(60.0);
        canvas.draw_brand_mark(cx - sz * 0.5, cy - sz * 0.5, sz);
        let bx = cx + self.s(22.0);
        let by = cy + self.s(20.0);
        canvas.fill_circle(bx, by, self.s(13.0), BG_CARD);
        canvas.fill_circle(bx, by, self.s(11.0), ACCENT_GREEN);
        canvas.text("✓", bx - self.s(11.0), by - self.s(11.0), self.s(22.0), self.s(22.0), self.s(13.0), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);

        canvas.text(
            &format!("{APP_NAME_ZH} 安装完成"),
            ix,
            y + self.s(108.0),
            iw,
            self.s(28.0),
            self.s(17.5),
            TEXT_PRIMARY,
            true,
            Align::Center,
        );

        let sub = if self.registered_default {
            format!(
                "已注册 {}+ 种音视频格式关联；如 Windows 11 保留了旧程序锁，可点击下方按钮在系统设置中一键确认。",
                ASSOC_EXTS.len()
            )
        } else {
            "主程序与快捷方式已就绪，未更改您现有的系统默认播放器设置。".into()
        };
        canvas.text(&sub, ix, y + self.s(140.0), iw, self.s(40.0), self.s(11.8), TEXT_SECONDARY, false, Align::Center);

        let path_txt = self
            .installed_exe
            .as_ref()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_else(|| self.install_dir.join("帧光播放器.exe").to_string_lossy().into_owned());
        canvas.fill_rounded(ix, y + self.s(190.0), iw, self.s(36.0), self.s(9.0), BG_SUNKEN);
        canvas.stroke_rounded(ix, y + self.s(190.0), iw, self.s(36.0), self.s(9.0), 1.0, BORDER_SUBTLE);
        canvas.text(&path_txt, ix + self.s(12.0), y + self.s(190.0), iw - self.s(24.0), self.s(36.0), self.s(11.3), TEXT_SECONDARY, false, Align::Center);

        // Action buttons
        let btn_y = y + h - self.s(62.0);
        let bh = self.s(40.0);
        if self.registered_default {
            let b1_w = self.s(182.0);
            let b2_w = self.s(208.0);
            let b3_w = iw - b1_w - b2_w - self.s(16.0);

            canvas.fill_rounded(ix, btn_y + self.s(2.5), b1_w, bh, self.s(10.0), argb(42, 0xE2, 0x4C, 0x8A));
            let (gl, gr) = if self.hover == HitId::LaunchPlayer {
                (AURORA_LEFT_HOVER, AURORA_RIGHT_HOVER)
            } else {
                (AURORA_LEFT, AURORA_RIGHT)
            };
            canvas.fill_rounded_gradient_h(ix, btn_y, b1_w, bh, self.s(10.0), gl, gr);
            canvas.text("立即启动帧光播放器", ix, btn_y, b1_w, bh, self.s(13.0), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
            self.hits.push(HitRect { id: HitId::LaunchPlayer, x: ix, y: btn_y, w: b1_w, h: bh });

            let b2_x = ix + b1_w + self.s(8.0);
            let b2_bg = if self.hover == HitId::OpenSystemDefaultApps { argb(255, 0xFF, 0xE9, 0xF1) } else { BG_CHIP_ROSE };
            canvas.fill_rounded(b2_x, btn_y, b2_w, bh, self.s(10.0), b2_bg);
            canvas.stroke_rounded(b2_x, btn_y, b2_w, bh, self.s(10.0), 1.0, BORDER_STRONG);
            canvas.text("打开系统默认应用设置确认", b2_x, btn_y, b2_w, bh, self.s(12.0), ACCENT_ROSE, true, Align::Center);
            self.hits.push(HitRect { id: HitId::OpenSystemDefaultApps, x: b2_x, y: btn_y, w: b2_w, h: bh });

            let b3_x = b2_x + b2_w + self.s(8.0);
            let b3_bg = if self.hover == HitId::FinishClose { argb(255, 0xEC, 0xE3, 0xF0) } else { BG_SUNKEN };
            canvas.fill_rounded(b3_x, btn_y, b3_w, bh, self.s(10.0), b3_bg);
            canvas.stroke_rounded(b3_x, btn_y, b3_w, bh, self.s(10.0), 1.0, BORDER_SUBTLE);
            canvas.text("完成", b3_x, btn_y, b3_w, bh, self.s(12.5), TEXT_SECONDARY, true, Align::Center);
            self.hits.push(HitRect { id: HitId::FinishClose, x: b3_x, y: btn_y, w: b3_w, h: bh });
        } else {
            let b1_w = self.s(220.0);
            let b2_w = self.s(124.0);
            let total = b1_w + b2_w + self.s(12.0);
            let sx = x + (w - total) * 0.5;
            canvas.fill_rounded(sx, btn_y + self.s(2.5), b1_w, bh, self.s(10.0), argb(42, 0xE2, 0x4C, 0x8A));
            let (gl, gr) = if self.hover == HitId::LaunchPlayer {
                (AURORA_LEFT_HOVER, AURORA_RIGHT_HOVER)
            } else {
                (AURORA_LEFT, AURORA_RIGHT)
            };
            canvas.fill_rounded_gradient_h(sx, btn_y, b1_w, bh, self.s(10.0), gl, gr);
            canvas.text("立即启动帧光播放器", sx, btn_y, b1_w, bh, self.s(13.0), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
            self.hits.push(HitRect { id: HitId::LaunchPlayer, x: sx, y: btn_y, w: b1_w, h: bh });

            let b2_x = sx + b1_w + self.s(12.0);
            let b2_bg = if self.hover == HitId::FinishClose { argb(255, 0xEC, 0xE3, 0xF0) } else { BG_SUNKEN };
            canvas.fill_rounded(b2_x, btn_y, b2_w, bh, self.s(10.0), b2_bg);
            canvas.stroke_rounded(b2_x, btn_y, b2_w, bh, self.s(10.0), 1.0, BORDER_STRONG);
            canvas.text("完成退出", b2_x, btn_y, b2_w, bh, self.s(12.5), TEXT_PRIMARY, true, Align::Center);
            self.hits.push(HitRect { id: HitId::FinishClose, x: b2_x, y: btn_y, w: b2_w, h: bh });
        }
    }

    fn render_error(&mut self, canvas: &Canvas, x: f32, y: f32, w: f32, h: f32) {
        self.draw_sculpted_card(canvas, x, y, w, h, self.s(15.0));
        let pad = self.s(26.0);
        let ix = x + pad;
        let iw = w - pad * 2.0;

        canvas.text("安装未完成", ix, y + self.s(54.0), iw, self.s(28.0), self.s(17.5), ACCENT_RED, true, Align::Center);
        canvas.text(&self.error_text, ix, y + self.s(96.0), iw, self.s(96.0), self.s(12.5), TEXT_SECONDARY, false, Align::Center);

        let by = y + h - self.s(64.0);
        let bw = self.s(148.0);
        let bh = self.s(40.0);
        let bx = x + (w - bw) * 0.5;
        let (gl, gr) = if self.hover == HitId::RetryBack {
            (AURORA_LEFT_HOVER, AURORA_RIGHT_HOVER)
        } else {
            (AURORA_LEFT, AURORA_RIGHT)
        };
        canvas.fill_rounded_gradient_h(bx, by, bw, bh, self.s(10.0), gl, gr);
        canvas.text("返回重试", bx, by, bw, bh, self.s(13.0), argb(255, 0xFF, 0xFF, 0xFF), true, Align::Center);
        self.hits.push(HitRect { id: HitId::RetryBack, x: bx, y: by, w: bw, h: bh });
    }

    fn start_install(&mut self, make_default: bool) {
        self.set_default = make_default;
        self.page = Page::Installing;
        self.pct = 0.08;
        self.step_text = "准备安装环境…".into();

        let dir = self.install_dir.clone();
        let shortcuts = self.create_shortcuts;
        let progress = Arc::clone(&self.progress);
        let hwnd_raw = self.hwnd.0 as usize;

        {
            let mut g = progress.lock().unwrap();
            g.pct = 0.08;
            g.step = "准备安装环境…".into();
            g.done = false;
            g.err = None;
            g.installed_exe = None;
            g.registered_default = false;
        }
        self.invalidate();

        std::thread::spawn(move || {
            let post = |pct: f32, msg: &str| {
                if let Ok(mut g) = progress.lock() {
                    g.pct = pct;
                    g.step = msg.to_owned();
                }
                unsafe {
                    let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_INSTALL_UPDATE, WPARAM(0), LPARAM(0));
                }
            };

            let res = perform_install(&dir, make_default, shortcuts, &post);
            if let Ok(mut g) = progress.lock() {
                match res {
                    Ok(exe) => {
                        g.pct = 1.0;
                        g.step = "安装完成".into();
                        g.done = true;
                        g.installed_exe = Some(exe);
                        g.registered_default = make_default;
                    }
                    Err(e) => {
                        g.done = true;
                        g.err = Some(e);
                    }
                }
            }
            unsafe {
                let _ = PostMessageW(HWND(hwnd_raw as *mut _), WM_INSTALL_UPDATE, WPARAM(1), LPARAM(0));
            }
        });
    }

    fn sync_progress(&mut self) {
        if let Ok(g) = self.progress.lock() {
            self.pct = g.pct;
            self.step_text = g.step.clone();
            if g.done {
                if let Some(ref e) = g.err {
                    self.error_text = e.clone();
                    self.page = Page::Error;
                } else {
                    self.installed_exe = g.installed_exe.clone();
                    self.registered_default = g.registered_default;
                    self.page = Page::Done;
                }
            }
        }
        self.invalidate();
    }

    fn invalidate(&self) {
        unsafe {
            let _ = InvalidateRect(self.hwnd, None, BOOL(0));
        }
    }

    /// Handles state-only clicks and returns optional post-borrow Win32 action
    /// (`Some(HitId::BrowseDir)` / `Some(HitId::Close)` / `Some(HitId::LaunchPlayer)`).
    fn on_click(&mut self, id: HitId) -> Option<HitId> {
        match id {
            HitId::Close | HitId::FinishClose => Some(HitId::Close),
            HitId::BrowseDir => Some(HitId::BrowseDir),
            HitId::CheckDefault => {
                self.set_default = !self.set_default;
                self.invalidate();
                None
            }
            HitId::CheckShortcuts => {
                self.create_shortcuts = !self.create_shortcuts;
                self.invalidate();
                None
            }
            HitId::InstallNow => {
                self.page = Page::Choice;
                self.hover = HitId::None;
                self.invalidate();
                None
            }
            HitId::ChoiceYesDefault => {
                self.start_install(true);
                None
            }
            HitId::ChoiceNoDefault => {
                self.start_install(false);
                None
            }
            HitId::ChoiceBack | HitId::RetryBack => {
                self.page = Page::Main;
                self.hover = HitId::None;
                self.invalidate();
                None
            }
            HitId::LaunchPlayer => Some(HitId::LaunchPlayer),
            HitId::OpenSystemDefaultApps => {
                assoc::open_default_apps_settings();
                None
            }
            _ => None,
        }
    }
}

fn perform_install(
    install_dir: &Path,
    make_default: bool,
    shortcuts: bool,
    post: &dyn Fn(f32, &str),
) -> Result<PathBuf, String> {
    post(0.18, "1/5 创建安装目录…");
    std::fs::create_dir_all(install_dir).map_err(|e| format!("无法创建安装目录：{} ({e})", install_dir.display()))?;

    post(0.42, "2/5 释放 帧光播放器.exe 微内核主程序…");
    let target_exe = install_dir.join("帧光播放器.exe");
    if embedded_raw_len() > 0 {
        let raw = decompress_embedded_payload()?;
        std::fs::write(&target_exe, &raw)
            .map_err(|e| format!("写入主程序失败（请确认播放器未在运行）：{e}"))?;
    } else {
        let self_exe = std::env::current_exe().map_err(|e| format!("获取当前路径失败：{e}"))?;
        let self_dir = self_exe.parent().ok_or_else(|| "无法定位安装包目录".to_owned())?;
        let src = [self_dir.join("帧光播放器.exe"), self_dir.join("framebeam.exe")]
            .into_iter()
            .find(|p| p.exists())
            .ok_or_else(|| "未找到同目录的 帧光播放器.exe，请使用内嵌版安装包或将主程序置于同目录。".to_owned())?;
        if src != target_exe {
            std::fs::copy(&src, &target_exe).map_err(|e| format!("复制主程序失败：{e}"))?;
        }
    }

    post(0.62, "3/5 注册独立卸载入口（Windows 应用与功能）…");
    let target_uninstaller = install_dir.join("帧光播放器安装程序.exe");
    if let Ok(self_exe) = std::env::current_exe() {
        if self_exe != target_uninstaller {
            let _ = std::fs::copy(&self_exe, &target_uninstaller);
        }
    }
    assoc::register_uninstall(install_dir, &target_exe, &target_uninstaller)?;

    if shortcuts {
        post(0.78, "4/5 创建桌面与开始菜单快捷方式…");
        let _ = assoc::create_shortcuts(&target_exe, true, true);
    } else {
        post(0.78, "4/5 已跳过快捷方式创建…");
    }

    if make_default {
        post(0.92, "5/5 注册 38+ 音视频格式为系统默认播放器…");
        assoc::register(&target_exe, None, None)?;
    } else {
        post(0.92, "5/5 保留您当前的系统默认播放器设置…");
    }

    Ok(target_exe)
}

fn run_uninstall(quiet: bool) {
    assoc::remove_shortcuts();
    assoc::unregister(None);
    assoc::unregister_uninstall();

    if let Ok(self_exe) = std::env::current_exe() {
        if let Some(dir) = self_exe.parent() {
            let _ = std::fs::remove_file(dir.join("帧光播放器.exe"));
            let dir_s = dir.to_string_lossy();
            if dir_s.to_ascii_lowercase().ends_with(r"\programs\framebeam") {
                let script = format!("ping 127.0.0.1 -n 2 > nul & rmdir /S /Q \"{}\"", dir_s);
                let _ = Command::new("cmd.exe")
                    .creation_flags(util::CREATE_NO_WINDOW)
                    .args(["/C", &script])
                    .spawn();
            }
        }
    }
    if !quiet {
        let title = util::wide("帧光播放器卸载完成");
        let body = util::wide("已卸载帧光播放器、移除快捷方式并清理所有当前用户文件关联。");
        unsafe {
            MessageBoxW(HWND::default(), PCWSTR(body.as_ptr()), PCWSTR(title.as_ptr()), MB_OK | MB_ICONINFORMATION);
        }
    }
}

fn dump_ui_screens(out_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(out_dir).map_err(|e| format!("create_dir_all failed: {e}"))?;
    paint::init();
    let scale = 1.5f32;
    let w = (WIN_BASE_W as f32 * scale) as i32;
    let h = (WIN_BASE_H as f32 * scale) as i32;
    let mut state = InstallerState::new(HWND::default(), scale);

    for (name, page) in [
        ("setup-main.png", Page::Main),
        ("setup-choice.png", Page::Choice),
        ("setup-installing.png", Page::Installing),
        ("setup-done.png", Page::Done),
    ] {
        state.page = page;
        state.pct = 0.68;
        state.step_text = "3/5 注册独立卸载入口与格式关联…".into();
        state.registered_default = true;
        state.installed_exe = Some(state.install_dir.join("帧光播放器.exe"));
        let canvas = Canvas::new(w, h).ok_or_else(|| "Canvas::new failed".to_owned())?;
        state.render(&canvas);
        let bgra = canvas.read_bgra();
        paint::save_png(&out_dir.join(name), w as u32, h as u32, &bgra)?;
    }
    paint::shutdown();
    Ok(())
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *const RefCell<InstallerState>;
    if msg == WM_ERASEBKGND {
        return LRESULT(1);
    }
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let cell = &*ptr;
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            if let Ok(mut st) = cell.try_borrow_mut() {
                if let Some(canvas) = Canvas::new(rc.right - rc.left, rc.bottom - rc.top) {
                    st.render(&canvas);
                    canvas.blit_to(hdc);
                }
            }
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let pt = POINT { x: util::loword_i(lp.0), y: util::hiword_i(lp.0) };
            if let Ok(mut st) = cell.try_borrow_mut() {
                let hit = st.hit_test(pt.x as f32, pt.y as f32);
                if hit != st.hover {
                    st.hover = hit;
                    st.invalidate();
                }
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let pt = POINT { x: util::loword_i(lp.0), y: util::hiword_i(lp.0) };
            let hit = cell
                .try_borrow()
                .map(|st| st.hit_test(pt.x as f32, pt.y as f32))
                .unwrap_or(HitId::None);
            if hit == HitId::TitleBar {
                let _ = ReleaseCapture();
                let _ = SendMessageW(hwnd, WM_NCLBUTTONDOWN, WPARAM(HTCAPTION as usize), LPARAM(0));
            } else if hit != HitId::None {
                let _ = SetCapture(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let _ = ReleaseCapture();
            let pt = POINT { x: util::loword_i(lp.0), y: util::hiword_i(lp.0) };
            let deferred = cell.try_borrow_mut().ok().and_then(|mut st| {
                let hit = st.hit_test(pt.x as f32, pt.y as f32);
                let act = st.on_click(hit);
                if act == Some(HitId::LaunchPlayer) {
                    let exe = st
                        .installed_exe
                        .clone()
                        .unwrap_or_else(|| st.install_dir.join("帧光播放器.exe"));
                    let _ = Command::new(&exe).creation_flags(DETACHED_PROCESS).spawn();
                    Some(HitId::Close)
                } else {
                    act
                }
            });
            match deferred {
                Some(HitId::BrowseDir) => {
                    if let Some(dir) = util::pick_folder_dialog(hwnd, "选择帧光播放器安装目录") {
                        if let Ok(mut st) = cell.try_borrow_mut() {
                            st.install_dir = dir;
                            st.invalidate();
                        }
                    }
                }
                Some(HitId::Close) => {
                    let _ = DestroyWindow(hwnd);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_INSTALL_UPDATE => {
            if let Ok(mut st) = cell.try_borrow_mut() {
                st.sync_progress();
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            drop(Box::from_raw(ptr as *mut RefCell<InstallerState>));
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn run_gui() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let app_id = util::wide("FrameBeam.Setup.1");
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(app_id.as_ptr()));
        let co = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        paint::init();
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class_name = util::wide("FrameBeamSetupWnd");
        let big_icon = LoadImageW(
            HINSTANCE(hinst.0),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXICON),
            GetSystemMetrics(SM_CYICON),
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or_default();
        let small_icon = LoadImageW(
            HINSTANCE(hinst.0),
            PCWSTR(1usize as *const u16),
            IMAGE_ICON,
            GetSystemMetrics(SM_CXSMICON),
            GetSystemMetrics(SM_CYSMICON),
            LR_SHARED,
        )
        .map(|h| HICON(h.0))
        .unwrap_or(big_icon);
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: hinst.into(),
            hIcon: big_icon,
            hIconSm: small_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let title = util::wide("帧光播放器 (FrameBeam) 安装向导");
        let sx = GetSystemMetrics(SM_CXSCREEN);
        let sy = GetSystemMetrics(SM_CYSCREEN);
        let x = ((sx - WIN_BASE_W) / 2).max(20);
        let y = ((sy - WIN_BASE_H) / 2).max(20);

        let hwnd = CreateWindowExW(
            Default::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_POPUP | WS_SYSMENU | WS_CLIPCHILDREN,
            x,
            y,
            WIN_BASE_W,
            WIN_BASE_H,
            None,
            None,
            hinst,
            None,
        )
        .expect("CreateWindowExW failed");

        if !big_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big_icon.0 as isize));
        }
        if !small_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(small_icon.0 as isize));
        }

        let dpi = (GetDpiForWindow(hwnd) as f32 / 96.0).clamp(1.0, 2.5);
        let sw = (WIN_BASE_W as f32 * dpi) as i32;
        let sh = (WIN_BASE_H as f32 * dpi) as i32;
        let nx = ((sx - sw) / 2).max(16);
        let ny = ((sy - sh) / 2).max(16);
        let _ = windows::Win32::UI::WindowsAndMessaging::SetWindowPos(
            hwnd,
            None,
            nx,
            ny,
            sw,
            sh,
            windows::Win32::UI::WindowsAndMessaging::SWP_NOZORDER,
        );

        // Light mode + rounded corners on Windows 11 matching the Aurora-Pearl aesthetic
        let dark: BOOL = BOOL(0);
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE,
            &dark as *const _ as *const _,
            std::mem::size_of::<BOOL>() as u32,
        );
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(
            hwnd,
            DWMWA_WINDOW_CORNER_PREFERENCE,
            &corner as *const _ as *const _,
            std::mem::size_of_val(&corner) as u32,
        );

        let state = Box::new(RefCell::new(InstallerState::new(hwnd, dpi)));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(state) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        paint::shutdown();
        if co.is_ok() {
            CoUninitialize();
        }
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--smoke") {
        let _ = writeln!(std::io::stdout(), "FrameBeam Setup OK (v{VERSION}, payload={}KB)", payload_size_kb());
        let _ = std::io::stdout().flush();
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--dump-ui") {
        let out = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("setup-ui-dump"));
        if let Err(e) = dump_ui_screens(&out) {
            let _ = writeln!(std::io::stderr(), "dump-ui failed: {e}");
            std::process::exit(1);
        }
        let _ = writeln!(std::io::stdout(), "Dumped setup UI to {}", out.display());
        return;
    }
    if let Some(pos) = args.iter().position(|a| a == "--extract-only") {
        let out_dir = args
            .get(pos + 1)
            .map(PathBuf::from)
            .unwrap_or_else(|| std::env::temp_dir().join("framebeam-extract"));
        let _ = std::fs::create_dir_all(&out_dir);
        let target_exe = out_dir.join("帧光播放器.exe");
        match decompress_embedded_payload().and_then(|raw| {
            std::fs::write(&target_exe, &raw).map_err(|e| e.to_string())?;
            Ok(raw.len())
        }) {
            Ok(n) => {
                let _ = writeln!(std::io::stdout(), "Extracted {n} bytes to {}", target_exe.display());
                let _ = std::io::stdout().flush();
            }
            Err(e) => {
                let _ = writeln!(std::io::stderr(), "extract failed: {e}");
                std::process::exit(1);
            }
        }
        return;
    }
    if args.iter().any(|a| a == "--uninstall") {
        let quiet = args.iter().any(|a| a == "--quiet");
        run_uninstall(quiet);
        return;
    }
    run_gui();
}
