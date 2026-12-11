//! Hand-painted native Win32 + GDI+ machined-graphite player window with full KMPlayer
//! shortcuts, right-click context menu, Tab Media Info OSD, F3 Playlist Drawer, and
//! Pause-to-Annotate teaching overlay.

use std::cell::{Cell, RefCell};
use std::path::Path;
use std::sync::Arc;
use std::time::Instant;

use windows::core::PCWSTR;
use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{
    DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE,
    DWMWCP_ROUND,
};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateFontW, DeleteObject, EndPaint, GetMonitorInfoW, InvalidateRect,
    MonitorFromWindow, HFONT, MONITORINFO, MONITOR_DEFAULTTONEAREST, PAINTSTRUCT,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::{
    GetDpiForWindow, SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetKeyState, ReleaseCapture, SetCapture, SetFocus, VK_CONTROL, VK_DELETE, VK_DOWN, VK_ESCAPE,
    VK_F1, VK_F2, VK_F3, VK_F4, VK_F5, VK_F6, VK_F7, VK_F8, VK_F9, VK_LEFT, VK_MENU, VK_NEXT,
    VK_OEM_4, VK_OEM_6, VK_OEM_COMMA, VK_OEM_MINUS, VK_OEM_PERIOD, VK_OEM_PLUS, VK_PRIOR,
    VK_RETURN, VK_RIGHT, VK_SHIFT, VK_SPACE, VK_TAB, VK_UP,
};
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, SetCurrentProcessExplicitAppUserModelID, HDROP,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    DispatchMessageW, GetClientRect, GetCursorPos, GetMessageW, GetSystemMetrics, GetWindowLongW,
    GetWindowRect, GetWindowTextLengthW, GetWindowTextW, KillTimer, LoadCursorW, LoadImageW,
    PostQuitMessage, RegisterClassExW, SendMessageW, SetTimer, SetWindowLongW, SetWindowPos,
    SetWindowTextW, ShowWindow, TrackPopupMenu, TranslateMessage, CS_DBLCLKS, CS_HREDRAW,
    CS_VREDRAW, ES_AUTOHSCROLL, ES_MULTILINE, GWL_STYLE, HICON, HTBOTTOM, HTBOTTOMLEFT,
    HTBOTTOMRIGHT, HTCAPTION, HTCLIENT, HTLEFT, HTRIGHT, HTTOP, HTTOPLEFT, HTTOPRIGHT,
    HWND_NOTOPMOST, HWND_TOP, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IDC_ARROW, IMAGE_ICON,
    LR_SHARED, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MSG, SM_CXICON, SM_CXSMICON,
    SM_CYICON, SM_CYSMICON, SWP_FRAMECHANGED, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    SWP_NOZORDER, SWP_SHOWWINDOW, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SW_SHOW, TPM_LEFTALIGN,
    TPM_RETURNCMD, TPM_TOPALIGN, WM_CLOSE, WM_CREATE, WM_DESTROY, WM_DPICHANGED, WM_DROPFILES,
    WM_ERASEBKGND, WM_KEYDOWN, WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEMOVE,
    WM_MOUSEWHEEL, WM_NCHITTEST, WM_PAINT, WM_RBUTTONUP, WM_SETFONT, WM_SETICON, WM_SIZE, WM_TIMER,
    WNDCLASSEXW, WS_BORDER, WS_CHILD, WS_EX_APPWINDOW, WS_MAXIMIZEBOX, WS_MINIMIZEBOX, WS_POPUP,
    WS_SYSMENU, WS_THICKFRAME, WS_VISIBLE,
};

use crate::annot::{self, Annotator, CropRect, DockBtn, DragMode, Shape, Tool, COLORS};
use crate::assoc;
use crate::config::{
    AspectMode, Backdrop, ChannelMode, Config, EqPreset, HistoryStore, APP_NAME_ZH, VERSION,
};
use crate::engine::{self, ColorParams, DecodedVideo, MediaInfo, PlayerEngine, Snapshot};
use crate::playlist::{self, Playlist};
use crate::subtitle::{self, SubtitleTrack};
use crate::ui::paint::{self, argb, Align, Canvas};
use crate::util;

const TIMER_TICK: usize = 1;
const ID_TEXT_EDIT: isize = 2001;

#[derive(Clone, Copy, PartialEq)]
enum EditPurpose {
    None,
    AnnotText { nx: f32, ny: f32 },
    OpenUrl,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum BarBtn {
    PinTop,
    Playlist,
    Annotate,
    Min,
    Max,
    Close,
    Play,
    PrevFrame,
    NextFrame,
    PrevFile,
    NextFile,
    Mute,
    AbLoop,
    Speed,
    Aspect,
    Sub,
    Fullscreen,
}

enum FrameView {
    Raw(Arc<DecodedVideo>),
    Transformed(Arc<Vec<u8>>, i32, i32),
}

impl FrameView {
    fn as_slice(&self) -> (&[u8], i32, i32) {
        match self {
            FrameView::Raw(f) => (&f.bgra, f.w as i32, f.h as i32),
            FrameView::Transformed(buf, w, h) => (buf.as_slice(), *w, *h),
        }
    }
}

type TransformKey = (u64, ColorParams, u8, bool, bool);

struct AppState {
    hwnd: HWND,
    w: i32,
    h: i32,
    k: f32,
    cfg: Config,
    history: HistoryStore,
    engine: PlayerEngine,
    playlist: Playlist,
    subtitle: Option<SubtitleTrack>,
    annot: Annotator,
    aspect: AspectMode,
    channel: ChannelMode,
    eq: EqPreset,
    color: ColorParams,
    rotate_quads: u8,
    flip_h: bool,
    flip_v: bool,
    zoom: f32,
    pan_x: f32,
    pan_y: f32,
    audio_delay_ms: i64,
    ab_a: Option<f64>,
    ab_b: Option<f64>,
    show_osd_info: bool,
    fullscreen: bool,
    mini_pip: bool,
    saved_rect: RECT,
    saved_style: i32,
    last_mouse: Instant,
    mouse_pt: (i32, i32),
    scrubbing: bool,
    scrub_preview_frac: Option<f32>,
    last_scrub_seek: Instant,
    vol_dragging: bool,
    osd_msg: Option<(String, Instant)>,
    last_snap: Option<Snapshot>,
    transformed_cache: Option<(TransformKey, u32, u32, Arc<Vec<u8>>)>,
    transform_buf: Vec<u8>,
    edit_hwnd: Option<HWND>,
    edit_font: Option<HFONT>,
    edit_purpose: EditPurpose,
    last_paused: bool,
    loaded_target: String,
    frame_counter: u32,
    fps_timer: Instant,
    render_fps: u32,
    rendered_frame_seq: u64,
    rendered_pos_sec: i64,
    rendered_scrub_px: i32,
    rendered_peak_pip: usize,
    hover_bar_btn: Option<BarBtn>,
    hover_welcome_btn: bool,
    was_chrome_vis: bool,
    brand_w_cache: (u16, f32),
    sub_measure_cache: (String, u16, f32),
}

impl AppState {
    fn new(hwnd: HWND, w: i32, h: i32, k: f32, cfg: Config, history: HistoryStore) -> Self {
        let annot = Annotator {
            backdrop: cfg.shot_backdrop,
            watermark: cfg.watermark,
            ..Default::default()
        };
        Self {
            hwnd,
            w,
            h,
            k,
            cfg,
            history,
            engine: PlayerEngine::new(),
            playlist: Playlist::default(),
            subtitle: None,
            annot,
            aspect: AspectMode::Auto,
            channel: ChannelMode::Stereo,
            eq: EqPreset::Flat,
            color: ColorParams::default(),
            rotate_quads: 0,
            flip_h: false,
            flip_v: false,
            zoom: 1.0,
            pan_x: 0.0,
            pan_y: 0.0,
            audio_delay_ms: 0,
            ab_a: None,
            ab_b: None,
            show_osd_info: false,
            fullscreen: false,
            mini_pip: false,
            saved_rect: RECT::default(),
            saved_style: 0,
            last_mouse: Instant::now(),
            mouse_pt: (0, 0),
            scrubbing: false,
            scrub_preview_frac: None,
            last_scrub_seek: Instant::now(),
            vol_dragging: false,
            osd_msg: None,
            last_snap: None,
            transformed_cache: None,
            transform_buf: Vec::new(),
            edit_hwnd: None,
            edit_font: None,
            edit_purpose: EditPurpose::None,
            last_paused: true,
            loaded_target: String::new(),
            frame_counter: 0,
            fps_timer: Instant::now(),
            render_fps: 0,
            rendered_frame_seq: 0,
            rendered_pos_sec: -1,
            rendered_scrub_px: -1,
            rendered_peak_pip: 0,
            hover_bar_btn: None,
            hover_welcome_btn: false,
            was_chrome_vis: true,
            brand_w_cache: (0, 0.0),
            sub_measure_cache: (String::new(), 0, 0.0),
        }
    }
}

enum DeferredAction {
    OpenFileDialog,
    OpenFolderDialog,
    LoadSubtitleDialog,
    SaveAnnotationAsDialog,
    ShowContextMenu,
    SetWindowTitle(String),
    SetAlwaysOnTop(bool),
    ToggleFullscreen,
    ResizeToScale(f32),
    ToggleMiniPip,
    MinimizeWindow,
    MaximizeOrRestoreWindow,
    OpenEditBox {
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        initial: String,
        purpose: EditPurpose,
    },
    CloseEditBox {
        commit: bool,
    },
}

struct MenuSnapshot {
    speed: f64,
    ab_a: bool,
    ab_b: bool,
    aspect_label: &'static str,
    rotate_quads: u8,
    flip_h: bool,
    flip_v: bool,
    volume_pct: i32,
    channel_label: &'static str,
    channel_non_stereo: bool,
    eq_label: &'static str,
    eq_non_flat: bool,
    sub_visible: bool,
    annot_open: bool,
    auto_annot: bool,
    show_osd: bool,
    playlist_visible: bool,
    always_on_top: bool,
    mini_pip: bool,
    prefer_ffmpeg: bool,
}

thread_local! {
    static STATE: RefCell<Option<AppState>> = const { RefCell::new(None) };
    static BACKBUF: RefCell<Option<Canvas>> = const { RefCell::new(None) };
    static PENDING: RefCell<Vec<DeferredAction>> = const { RefCell::new(Vec::new()) };
    static DRAINING: Cell<bool> = const { Cell::new(false) };
}

fn defer(action: DeferredAction) {
    PENDING.with(|p| p.borrow_mut().push(action));
}

fn ctrl_down() -> bool {
    unsafe { (GetKeyState(VK_CONTROL.0 as i32) as u16 & 0x8000) != 0 }
}
fn shift_down() -> bool {
    unsafe { (GetKeyState(VK_SHIFT.0 as i32) as u16 & 0x8000) != 0 }
}
fn alt_down() -> bool {
    unsafe { (GetKeyState(VK_MENU.0 as i32) as u16 & 0x8000) != 0 }
}

impl AppState {
    fn toast(&mut self, msg: impl Into<String>) {
        self.osd_msg = Some((msg.into(), Instant::now()));
    }

    fn current_title(&self) -> String {
        self.playlist
            .current()
            .map(|m| m.title.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| APP_NAME_ZH.to_owned())
    }

    fn open_target(&mut self, target: &str, explicit_start: Option<f64>) {
        if target.trim().is_empty() {
            return;
        }
        // Save previous resume point
        if !self.loaded_target.is_empty() && self.cfg.resume_enabled {
            if let Some(ref sn) = self.last_snap {
                self.history.set_resume(&self.loaded_target, sn.pos_sec, sn.duration_sec);
            }
        }
        self.playlist.load_target(target);
        if let Some(item) = self.playlist.current().cloned() {
            self.play_item(&item.target, explicit_start);
        }
    }

    fn play_item(&mut self, target: &str, explicit_start: Option<f64>) {
        self.loaded_target = target.to_owned();
        self.transformed_cache = None;
        self.ab_a = None;
        self.ab_b = None;
        self.annot.clear();
        self.annot.open = false;
        self.subtitle = None;

        if !playlist::is_network_url(target) {
            if let Some(sub_p) = subtitle::find_matching_subtitle(Path::new(target)) {
                if let Ok(track) = SubtitleTrack::load_file(&sub_p) {
                    self.subtitle = Some(track);
                }
            }
        }

        let start_sec = explicit_start
            .or_else(|| if self.cfg.resume_enabled { self.history.get_resume(target) } else { None })
            .unwrap_or(0.0);
        self.engine.set_volume(self.cfg.volume_pct);
        self.engine.set_muted(self.cfg.muted);
        self.engine.set_speed(self.cfg.speed);
        self.engine.set_channel_mode(self.channel);
        self.engine.set_eq(self.eq);
        self.engine.set_audio_delay_ms(self.audio_delay_ms);
        self.engine.open(target, start_sec, self.cfg.prefer_ffmpeg);
        self.last_paused = false;

        defer(DeferredAction::SetWindowTitle(format!("{} — {APP_NAME_ZH}", self.current_title())));
        if start_sec > 3.0 {
            self.toast(format!("断点续播 {}", util::format_time(start_sec)));
        }
    }

    fn step_playlist(&mut self, delta: isize) {
        if let Some(item) = self.playlist.step(delta).cloned() {
            self.play_item(&item.target, Some(0.0));
            self.toast(format!("切换: {}", item.title));
        }
    }

    fn toggle_pause(&mut self) {
        if self.loaded_target.is_empty() {
            self.open_file_dialog();
            return;
        }
        if self.last_snap.as_ref().map(|s| s.ended).unwrap_or(false) {
            self.engine.seek_sec(0.0);
            self.engine.set_paused(false);
            self.on_pause_changed(false);
            return;
        }
        let paused = self.engine.toggle_pause();
        self.on_pause_changed(paused);
    }

    fn on_pause_changed(&mut self, paused: bool) {
        self.last_paused = paused;
        if paused {
            if self.cfg.auto_annot_on_pause && !self.loaded_target.is_empty() {
                self.annot.open = true;
            }
            self.toast("暂停 · 可直接在画面上进行教学标注");
        } else {
            self.close_edit_box(false);
            self.annot.on_play();
            self.toast("继续播放");
        }
    }

    fn open_file_dialog(&mut self) {
        defer(DeferredAction::OpenFileDialog);
    }

    fn open_folder_dialog(&mut self) {
        defer(DeferredAction::OpenFolderDialog);
    }

    fn load_subtitle_dialog(&mut self) {
        defer(DeferredAction::LoadSubtitleDialog);
    }

    fn set_always_on_top(&mut self, on: bool) {
        self.cfg.always_on_top = on;
        self.cfg.save();
        defer(DeferredAction::SetAlwaysOnTop(on));
        self.toast(if on { "窗口置顶已开启" } else { "已取消置顶" });
    }

    fn toggle_fullscreen(&mut self) {
        defer(DeferredAction::ToggleFullscreen);
    }

    fn resize_to_scale(&mut self, scale: f32) {
        defer(DeferredAction::ResizeToScale(scale));
    }

    fn toggle_mini_pip(&mut self) {
        defer(DeferredAction::ToggleMiniPip);
    }

    fn welcome_open_btn_rect(&self) -> (f32, f32, f32, f32) {
        let k = self.k;
        let cx = self.w as f32 * 0.5;
        let cy = self.h as f32 * 0.46;
        let card_h = 216.0 * k;
        let y = cy - card_h * 0.5;
        let bw = 148.0 * k;
        let bh = 32.0 * k;
        (cx - bw * 0.5, y + 168.0 * k, bw, bh)
    }

    fn active_subtitle_text(&self) -> Option<String> {
        let pos_ms = (self.last_snap.as_ref()?.pos_sec * 1000.0) as i64;
        self.subtitle.as_ref()?.active_at(pos_ms)
    }

    /// Compute the rendered video content box inside the client window.
    fn video_rect(&self, src_w: u32, src_h: u32) -> (f32, f32, f32, f32) {
        let top = if !self.fullscreen { 36.0 * self.k } else { 0.0 };
        let bot = if !self.fullscreen { 56.0 * self.k } else { 0.0 };
        let right_drawer = if self.playlist.visible { 248.0 * self.k } else { 0.0 };
        let avail_w = (self.w as f32 - right_drawer).max(120.0);
        let avail_h = (self.h as f32 - top - bot).max(120.0);
        let (eff_w, eff_h) = if self.rotate_quads % 2 == 1 {
            (src_h.max(1) as f32, src_w.max(1) as f32)
        } else {
            (src_w.max(1) as f32, src_h.max(1) as f32)
        };
        let (mut rw, mut rh) = if self.aspect == AspectMode::Stretch {
            (avail_w, avail_h)
        } else {
            let ratio = self.aspect.ratio().unwrap_or(eff_w / eff_h);
            if avail_w / avail_h > ratio {
                (avail_h * ratio, avail_h)
            } else {
                (avail_w, avail_w / ratio)
            }
        };
        rw *= self.zoom;
        rh *= self.zoom;
        let rx = (avail_w - rw) * 0.5 + self.pan_x * avail_w * 0.25;
        let ry = top + (avail_h - rh) * 0.5 + self.pan_y * avail_h * 0.25;
        (rx, ry, rw, rh)
    }

    fn chrome_visible(&self) -> bool {
        !self.fullscreen
            || self.loaded_target.is_empty()
            || self.last_paused
            || self.annot.open
            || self.playlist.visible
            || self.scrubbing
            || self.vol_dragging
            || self.last_mouse.elapsed().as_millis() < 2300
    }

    fn hit_bar_btn(&self, px: i32, py: i32) -> Option<BarBtn> {
        if !self.chrome_visible() {
            return None;
        }
        let (fx, fy) = (px as f32, py as f32);
        self.bar_buttons()
            .into_iter()
            .find(|((bx, by, bw, bh), _)| fx >= *bx && fx <= bx + bw && fy >= *by && fy <= by + bh)
            .map(|(_, btn)| btn)
    }

    fn hit_welcome_btn(&self, px: i32, py: i32) -> bool {
        if !self.loaded_target.is_empty() {
            return false;
        }
        let (bx, by, bw, bh) = self.welcome_open_btn_rect();
        let (fx, fy) = (px as f32, py as f32);
        fx >= bx && fx <= bx + bw && fy >= by && fy <= by + bh
    }

    fn current_frame_view(&mut self) -> Option<FrameView> {
        let snap = self.last_snap.as_ref()?;
        let f = snap.frame.as_ref()?;
        let rq = self.rotate_quads % 4;
        if self.color.is_identity() && rq == 0 && !self.flip_h && !self.flip_v {
            return Some(FrameView::Raw(Arc::clone(f)));
        }
        let key: TransformKey = (f.seq, self.color, rq, self.flip_h, self.flip_v);
        if let Some((cached_key, cw, ch, ref buf)) = self.transformed_cache {
            if cached_key == key {
                return Some(FrameView::Transformed(Arc::clone(buf), cw as i32, ch as i32));
            }
        }
        // Reclaim prior transformed buffer when unreferenced to avoid 8-33 MB/frame heap churn
        let mut buf = if let Some((_, _, _, old_arc)) = self.transformed_cache.take() {
            Arc::try_unwrap(old_arc).unwrap_or_else(|_| std::mem::take(&mut self.transform_buf))
        } else {
            std::mem::take(&mut self.transform_buf)
        };
        let (dw, dh) = engine::transform_frame_into(
            &mut buf,
            &f.bgra,
            f.w,
            f.h,
            self.color,
            rq,
            self.flip_h,
            self.flip_v,
        );
        let arc = Arc::new(buf);
        self.transformed_cache = Some((key, dw, dh, Arc::clone(&arc)));
        Some(FrameView::Transformed(arc, dw as i32, dh as i32))
    }

    fn do_copy_annotation(&mut self) {
        let sub = self.active_subtitle_text();
        if let Some(view) = self.current_frame_view() {
            let (buf, w, h) = view.as_slice();
            if self.annot.export_to_clipboard(self.hwnd, buf, w, h, sub.as_deref()) {
                self.toast("已复制高清标注截图到系统剪贴板");
            } else {
                self.toast("写入剪贴板失败");
            }
        }
    }

    fn do_save_annotation(&mut self, ask: bool) {
        if ask {
            defer(DeferredAction::SaveAnnotationAsDialog);
            return;
        }
        let sub = self.active_subtitle_text();
        let Some(view) = self.current_frame_view() else {
            return;
        };
        let (buf, w, h) = view.as_slice();
        let stem = util::sanitize_stem(&self.current_title());
        let media_p = if !self.loaded_target.is_empty() && !playlist::is_network_url(&self.loaded_target) {
            Some(Path::new(&self.loaded_target))
        } else {
            None
        };
        let path = util::default_shots_dir(media_p)
            .join(format!("SHOT_{}_{}.png", util::timestamp_now(), stem));
        match self.annot.export_to_png(&path, buf, w, h, sub.as_deref()) {
            Ok(_) => self.toast(format!(
                "已保存截图 · {}",
                path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
            )),
            Err(e) => self.toast(e),
        }
    }

    fn open_edit_box(&mut self, x: i32, y: i32, w: i32, h: i32, initial: &str, purpose: EditPurpose) {
        defer(DeferredAction::OpenEditBox {
            x,
            y,
            w,
            h,
            initial: initial.to_owned(),
            purpose,
        });
    }

    fn close_edit_box(&mut self, commit: bool) {
        if self.edit_hwnd.is_some() {
            defer(DeferredAction::CloseEditBox { commit });
        } else {
            self.edit_purpose = EditPurpose::None;
        }
    }

    fn menu_snapshot(&self) -> MenuSnapshot {
        MenuSnapshot {
            speed: self.cfg.speed,
            ab_a: self.ab_a.is_some(),
            ab_b: self.ab_b.is_some(),
            aspect_label: self.aspect.label(),
            rotate_quads: self.rotate_quads,
            flip_h: self.flip_h,
            flip_v: self.flip_v,
            volume_pct: self.cfg.volume_pct,
            channel_label: self.channel.label(),
            channel_non_stereo: self.channel != ChannelMode::Stereo,
            eq_label: self.eq.label(),
            eq_non_flat: self.eq != EqPreset::Flat,
            sub_visible: self.subtitle.as_ref().map(|s| s.visible).unwrap_or(false),
            annot_open: self.annot.open,
            auto_annot: self.cfg.auto_annot_on_pause,
            show_osd: self.show_osd_info,
            playlist_visible: self.playlist.visible,
            always_on_top: self.cfg.always_on_top,
            mini_pip: self.mini_pip,
            prefer_ffmpeg: self.cfg.prefer_ffmpeg,
        }
    }

    fn exec_menu_cmd(&mut self, cmd: usize) {
        match cmd {
            101 => self.open_file_dialog(),
            102 => self.open_folder_dialog(),
            103 => {
                let bx = (self.w / 2 - (220.0 * self.k) as i32).max(20);
                let by = (self.h / 2 - (22.0 * self.k) as i32).max(50);
                self.open_edit_box(bx, by, (440.0 * self.k) as i32, (34.0 * self.k) as i32, "https://", EditPurpose::OpenUrl);
                self.toast("输入 HTTP/HLS/RTSP 链接后按 Enter 播放，Esc 取消");
            }
            200..=207 => {
                let spds = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0];
                self.cfg.speed = spds[cmd - 200];
                self.engine.set_speed(self.cfg.speed);
                self.cfg.save();
                self.toast(format!("播放倍速 {:.2}×", self.cfg.speed));
            }
            220 => {
                if let Some(ref s) = self.last_snap {
                    self.ab_a = Some(s.pos_sec);
                    self.engine.set_ab_loop(self.ab_a, self.ab_b);
                    self.toast(format!("复读起点 A: {}", util::format_time(s.pos_sec)));
                }
            }
            221 => {
                if let Some(ref s) = self.last_snap {
                    self.ab_b = Some(s.pos_sec);
                    self.engine.set_ab_loop(self.ab_a, self.ab_b);
                    self.toast(format!("复读终点 B: {}", util::format_time(s.pos_sec)));
                }
            }
            222 => {
                self.ab_a = None;
                self.ab_b = None;
                self.engine.set_ab_loop(None, None);
                self.toast("已清除 A-B 复读");
            }
            223 => {
                if let Some(ref s) = self.last_snap {
                    let t = s.pos_sec;
                    let key = self.loaded_target.clone();
                    self.history.add_bookmark(&key, t, format!("书签 {}", util::format_time(t)));
                    self.toast(format!("已添加书签 {}", util::format_time(t)));
                }
            }
            301 => self.resize_to_scale(0.5),
            302 => self.resize_to_scale(1.0),
            303 => self.resize_to_scale(1.5),
            304 => self.resize_to_scale(2.0),
            310 => {
                self.aspect = self.aspect.next();
                self.toast(format!("宽高比: {}", self.aspect.label()));
            }
            311 => {
                self.rotate_quads = (self.rotate_quads + 1) % 4;
                self.transformed_cache = None;
                self.toast(format!("画面旋转 {}°", self.rotate_quads as u32 * 90));
            }
            312 => {
                self.flip_h = !self.flip_h;
                self.transformed_cache = None;
                self.toast(if self.flip_h { "水平镜像已开启" } else { "水平镜像已关闭" });
            }
            313 => {
                self.flip_v = !self.flip_v;
                self.transformed_cache = None;
                self.toast(if self.flip_v { "垂直翻转已开启" } else { "垂直翻转已关闭" });
            }
            314 => {
                self.color = ColorParams::default();
                self.zoom = 1.0;
                self.pan_x = 0.0;
                self.pan_y = 0.0;
                self.rotate_quads = 0;
                self.flip_h = false;
                self.flip_v = false;
                self.transformed_cache = None;
                self.toast("已重置画面取景与色彩");
            }
            401..=404 => {
                let vols = [100, 150, 200, 300];
                self.cfg.volume_pct = vols[cmd - 401];
                self.cfg.muted = false;
                self.engine.set_volume(self.cfg.volume_pct);
                self.engine.set_muted(false);
                self.cfg.save();
                self.toast(format!("音量 {}%", self.cfg.volume_pct));
            }
            410 => {
                self.channel = self.channel.next();
                self.engine.set_channel_mode(self.channel);
                self.toast(format!("声道: {}", self.channel.label()));
            }
            411 => {
                self.eq = self.eq.next();
                self.engine.set_eq(self.eq);
                self.toast(format!("音效: {}", self.eq.label()));
            }
            412 => {
                self.audio_delay_ms = (self.audio_delay_ms - 50).max(-5000);
                self.engine.set_audio_delay_ms(self.audio_delay_ms);
                self.toast(format!("音画同步 {:+} ms", self.audio_delay_ms));
            }
            413 => {
                self.audio_delay_ms = (self.audio_delay_ms + 50).min(5000);
                self.engine.set_audio_delay_ms(self.audio_delay_ms);
                self.toast(format!("音画同步 {:+} ms", self.audio_delay_ms));
            }
            414 => {
                let tracks = self.last_snap.as_ref().map(|s| s.info.audio_tracks).unwrap_or(0);
                if tracks > 1 {
                    let next = (self.engine.audio_track_idx + 1) % tracks;
                    self.engine.reopen_with_options(self.cfg.prefer_ffmpeg, next);
                    self.toast(format!("切换至音轨 {}/{}", next + 1, tracks));
                } else {
                    self.toast("当前媒体仅含单音轨");
                }
            }
            501 => self.load_subtitle_dialog(),
            502 => {
                if let Some(vis) = self.subtitle.as_mut().map(|s| {
                    s.visible = !s.visible;
                    s.visible
                }) {
                    self.toast(if vis { "字幕已显示" } else { "字幕已隐藏" });
                }
            }
            503 => {
                if let Some(off) = self.subtitle.as_mut().map(|s| {
                    s.offset_ms -= 500;
                    s.offset_ms
                }) {
                    self.toast(format!("字幕同步 {:+.1}s", off as f64 / 1000.0));
                }
            }
            504 => {
                if let Some(off) = self.subtitle.as_mut().map(|s| {
                    s.offset_ms += 500;
                    s.offset_ms
                }) {
                    self.toast(format!("字幕同步 {:+.1}s", off as f64 / 1000.0));
                }
            }
            505 => {
                self.cfg.sub_scale = (self.cfg.sub_scale + 0.12).min(2.2);
                self.cfg.save();
                self.toast(format!("字幕缩放 {}%", (self.cfg.sub_scale * 100.0) as i32));
            }
            506 => {
                self.cfg.sub_scale = (self.cfg.sub_scale - 0.12).max(0.6);
                self.cfg.save();
                self.toast(format!("字幕缩放 {}%", (self.cfg.sub_scale * 100.0) as i32));
            }
            601 => {
                if !self.last_paused && !self.loaded_target.is_empty() {
                    self.engine.set_paused(true);
                    self.last_paused = true;
                }
                self.annot.open = !self.annot.open;
                if self.annot.open && self.annot.tool == Tool::None {
                    self.annot.tool = Tool::Arrow;
                }
            }
            602 => {
                self.cfg.auto_annot_on_pause = !self.cfg.auto_annot_on_pause;
                self.cfg.save();
                self.toast(if self.cfg.auto_annot_on_pause {
                    "已开启暂停自动弹出教学标注"
                } else {
                    "已关闭暂停自动标注"
                });
            }
            603 => self.do_copy_annotation(),
            604 => self.do_save_annotation(true),
            701 => self.show_osd_info = !self.show_osd_info,
            702 => self.playlist.visible = !self.playlist.visible,
            703 => self.set_always_on_top(!self.cfg.always_on_top),
            704 => self.toggle_mini_pip(),
            705 => {
                self.cfg.prefer_ffmpeg = !self.cfg.prefer_ffmpeg;
                self.cfg.save();
                self.engine.reopen_with_options(self.cfg.prefer_ffmpeg, self.engine.audio_track_idx);
                self.toast(if self.cfg.prefer_ffmpeg {
                    "已切换至 FFmpeg 全格式解码核"
                } else {
                    "已切换至 GPU 硬件直解内核"
                });
            }
            801 => {
                if let Ok(exe) = std::env::current_exe() {
                    match assoc::register(&exe, None, None) {
                        Ok(()) => {
                            self.toast("已注册「帧光播放器」为系统默认音视频播放器");
                            assoc::open_default_apps_settings();
                        }
                        Err(e) => self.toast(e),
                    }
                }
            }
            802 => assoc::open_default_apps_settings(),
            _ => {}
        }
    }

    fn bar_buttons(&self) -> Vec<((f32, f32, f32, f32), BarBtn)> {
        let k = self.k;
        let mut out = Vec::new();
        // Top bar right buttons
        if !self.fullscreen {
            let bh = 26.0 * k;
            let bw = 28.0 * k;
            let y = 5.0 * k;
            let mut rx = self.w as f32 - 8.0 * k;
            for btn in [BarBtn::Close, BarBtn::Max, BarBtn::Min, BarBtn::Annotate, BarBtn::Playlist, BarBtn::PinTop] {
                rx -= bw;
                out.push(((rx, y, bw, bh), btn));
                rx -= 3.0 * k;
            }
        }
        // Bottom control bar buttons
        let bar_y = self.h as f32 - 36.0 * k;
        let bw = 28.0 * k;
        let bh = 28.0 * k;
        let mut lx = 12.0 * k;
        for btn in [BarBtn::Play, BarBtn::PrevFrame, BarBtn::NextFrame, BarBtn::PrevFile, BarBtn::NextFile] {
            out.push(((lx, bar_y, bw, bh), btn));
            lx += bw + 3.0 * k;
        }
        let mut rx = self.w as f32 - 12.0 * k;
        for (btn, w_mul) in [
            (BarBtn::Fullscreen, 1.0),
            (BarBtn::Annotate, 1.0),
            (BarBtn::Sub, 1.0),
            (BarBtn::Aspect, 1.85),
            (BarBtn::Speed, 1.6),
            (BarBtn::AbLoop, 1.45),
        ] {
            let w = bw * w_mul;
            rx -= w;
            out.push(((rx, bar_y, w, bh), btn));
            rx -= 4.0 * k;
        }
        // Volume slider sits to left of AbLoop (width 74*k), Mute icon left of slider
        let vol_w = 74.0 * k;
        rx -= vol_w + 4.0 * k;
        rx -= bw;
        out.push(((rx, bar_y, bw, bh), BarBtn::Mute));
        out
    }

    fn scrub_rect(&self) -> (f32, f32, f32, f32) {
        let k = self.k;
        let right_drawer = if self.playlist.visible { 248.0 * k } else { 0.0 };
        (14.0 * k, self.h as f32 - 52.0 * k, (self.w as f32 - right_drawer - 28.0 * k).max(60.0), 14.0 * k)
    }

    fn vol_rect(&self) -> (f32, f32, f32, f32) {
        let k = self.k;
        let bw = 28.0 * k;
        let bar_y = self.h as f32 - 36.0 * k;
        let right_used = bw * (1.0 + 1.0 + 1.0 + 1.85 + 1.6 + 1.45) + 6.0 * 4.0 * k + 12.0 * k;
        let vol_w = 74.0 * k;
        let vx = self.w as f32 - right_used - vol_w - 4.0 * k;
        (vx, bar_y + 6.0 * k, vol_w, 16.0 * k)
    }

    fn render(&mut self, canvas: &Canvas) {
        let k = self.k;
        let (ww, wh) = (self.w as f32, self.h as f32);
        let bg = argb(255, 0x0E, 0x0E, 0x11);

        // 1. Video frame OR Audio Studio Deck OR Welcome Drop Screen
        let snap_clone = self.last_snap.as_ref().map(|s| {
            (s.pos_sec, s.duration_sec, s.paused, s.audio_peak, s.info.clone(), s.error.clone())
        });
        let frame_view = self.current_frame_view();

        if let Some(ref view) = frame_view {
            let (buf, fw, fh) = view.as_slice();
            let (vx, vy, vw, vh) = self.video_rect(fw as u32, fh as u32);
            // Clear only letterbox/pillarbox margins; StretchDIBits overwrites the video rect
            canvas.fill_margins(
                vx.round() as i32,
                vy.round() as i32,
                (vw.round() as i32).max(1),
                (vh.round() as i32).max(1),
                bg,
            );
            canvas.draw_video_fast(buf, fw, fh, vx, vy, vw, vh);
            // Subtitle overlay (hidden while actively drawing annotations; preserved on export)
            if !self.annot.open {
                if let Some(sub) = self.active_subtitle_text() {
                    let fs = (20.0 * self.cfg.sub_scale * k).clamp(13.0 * k, 44.0 * k);
                    let fs_key = (fs * 10.0).round() as u16;
                    let lines: Vec<&str> = sub.lines().collect();
                    let mw = if self.sub_measure_cache.1 == fs_key && self.sub_measure_cache.0 == sub {
                        self.sub_measure_cache.2
                    } else {
                        let mut m = 60.0f32;
                        for l in &lines {
                            m = m.max(canvas.text_width(l, fs, false));
                        }
                        self.sub_measure_cache = (sub.clone(), fs_key, m);
                        m
                    };
                    let lh = fs * 1.35;
                    let bh = lines.len() as f32 * lh + 12.0 * k;
                    let bw = mw + 24.0 * k;
                    let sx = vx + (vw - bw) * 0.5;
                    let max_bottom = wh - 66.0 * k;
                    let sy = (vy + vh * (self.cfg.sub_pos_pct as f32 / 100.0) - bh).min(max_bottom - bh).max(40.0 * k);
                    canvas.fill_rounded(sx, sy, bw, bh, 7.0 * k, argb(206, 16, 17, 22));
                    canvas.stroke_rounded(sx, sy, bw, bh, 7.0 * k, 1.0, argb(30, 255, 255, 255));
                    for (i, line) in lines.iter().enumerate() {
                        canvas.text(line, sx, sy + 6.0 * k + i as f32 * lh, bw, lh, fs, argb(255, 255, 255, 255), false, Align::Center);
                    }
                }
            }
            // Pause-to-Annotate overlay
            self.annot.render_overlay(canvas, vx, vy, vw, vh, Some((buf, fw, fh)), k);
        } else if !self.loaded_target.is_empty() {
            canvas.clear(bg);
            // Audio-only Studio Mode (or loading)
            let cx = (ww - if self.playlist.visible { 248.0 * k } else { 0.0 }) * 0.5;
            let cy = wh * 0.46;
            let card_w = (420.0 * k).min(ww - 48.0 * k);
            let card_h = 196.0 * k;
            let x = cx - card_w * 0.5;
            let y = cy - card_h * 0.5;
            canvas.fill_rounded(x, y, card_w, card_h, 14.0 * k, argb(255, 0x19, 0x19, 0x1D));
            canvas.stroke_rounded(x, y, card_w, card_h, 14.0 * k, 1.0, argb(36, 255, 255, 255));
            canvas.draw_brand_mark(cx - 24.0 * k, y + 20.0 * k, 48.0 * k);
            canvas.text(&self.current_title(), x + 16.0 * k, y + 78.0 * k, card_w - 32.0 * k, 28.0 * k, 15.0 * k, argb(255, 0xED, 0xED, 0xF0), true, Align::Center);
            let sub_info = snap_clone
                .as_ref()
                .and_then(|s| s.5.clone())
                .unwrap_or_else(|| {
                    snap_clone
                        .as_ref()
                        .map(|s| format!("{} · {}", s.4.backend, s.4.codec_summary))
                        .unwrap_or_else(|| "正在初始化解码内核…".into())
                });
            canvas.text(&sub_info, x + 16.0 * k, y + 108.0 * k, card_w - 32.0 * k, 22.0 * k, 12.0 * k, argb(255, 0x98, 0x98, 0xA2), false, Align::Center);
            // 24-pip reactive level bar
            let peak = snap_clone.as_ref().map(|s| s.3).unwrap_or(0.0);
            let lit = ((peak * 24.0).round() as usize).clamp(1, 24);
            let bar_w = card_w - 64.0 * k;
            let pip_gap = 4.0 * k;
            let pip_w = (bar_w - 23.0 * pip_gap) / 24.0;
            let py = y + 148.0 * k;
            for i in 0..24 {
                let col = if i < lit {
                    if i == 0 {
                        argb(255, 0x5A, 0xBC, 0x82)
                    } else if i == lit - 1 {
                        argb(255, 0xFF, 0xFF, 0xFF)
                    } else {
                        argb(255, 0x6E, 0x6E, 0x78)
                    }
                } else {
                    argb(255, 0x26, 0x26, 0x2A)
                };
                canvas.fill_rounded(x + 32.0 * k + i as f32 * (pip_w + pip_gap), py, pip_w, 12.0 * k, 4.0 * k, col);
            }
        } else {
            canvas.clear(bg);
            // Empty Welcome Screen
            let cx = ww * 0.5;
            let cy = wh * 0.46;
            let card_w = (460.0 * k).min(ww - 48.0 * k);
            let card_h = 216.0 * k;
            let x = cx - card_w * 0.5;
            let y = cy - card_h * 0.5;
            canvas.fill_rounded(x, y, card_w, card_h, 14.0 * k, argb(255, 0x19, 0x19, 0x1D));
            canvas.stroke_rounded(x, y, card_w, card_h, 14.0 * k, 1.0, argb(36, 255, 255, 255));
            canvas.draw_brand_mark(cx - 26.0 * k, y + 22.0 * k, 52.0 * k);
            canvas.text(&format!("{APP_NAME_ZH}  v{VERSION}"), x, y + 84.0 * k, card_w, 26.0 * k, 16.5 * k, argb(255, 0xEE, 0xEE, 0xF2), true, Align::Center);
            canvas.text("拖放任意视频 / 音频文件到窗口，或按 Ctrl+O 打开 · Ctrl+U 网络流", x + 16.0 * k, y + 116.0 * k, card_w - 32.0 * k, 22.0 * k, 12.0 * k, argb(255, 0x9A, 0x9A, 0xA4), false, Align::Center);
            canvas.text("极速微内核 · 支持 40+ 音视频格式 · 300% 增益 · 暂停教学标注 · Tab 媒体信息", x + 16.0 * k, y + 140.0 * k, card_w - 32.0 * k, 20.0 * k, 11.2 * k, argb(255, 0x72, 0x72, 0x7C), false, Align::Center);
            let (bx, by, bw, bh) = self.welcome_open_btn_rect();
            let (mx, my) = (self.mouse_pt.0 as f32, self.mouse_pt.1 as f32);
            let btn_hov = mx >= bx && mx <= bx + bw && my >= by && my <= by + bh;
            let btn_bg = if btn_hov { argb(255, 0xFF, 0xFF, 0xFF) } else { argb(255, 0xED, 0xED, 0xED) };
            canvas.fill_rounded(bx, by, bw, bh, 8.0 * k, btn_bg);
            canvas.text("打开本地媒体…", bx, by, bw, bh, 12.5 * k, argb(255, 0x15, 0x15, 0x18), true, Align::Center);
        }

        // 2. Top Machined-Graphite Title Bar
        if self.chrome_visible() && !self.fullscreen {
            let th = 36.0 * k;
            canvas.fill_rect(0.0, 0.0, ww, th, argb(238, 0x17, 0x17, 0x1A));
            canvas.fill_rect(0.0, th - 1.0, ww, 1.0, argb(26, 255, 255, 255));
            canvas.draw_brand_mark(10.0 * k, 7.0 * k, 22.0 * k);
            let bk = (12.5 * k * 10.0).round() as u16;
            let brand_w = if self.brand_w_cache.0 == bk {
                self.brand_w_cache.1
            } else {
                let w_val = canvas.text_width(APP_NAME_ZH, 12.5 * k, true);
                self.brand_w_cache = (bk, w_val);
                w_val
            };
            canvas.text(APP_NAME_ZH, 38.0 * k, 0.0, brand_w + 10.0, th, 12.5 * k, argb(255, 0xB8, 0xB8, 0xC2), true, Align::Left);
            if !self.loaded_target.is_empty() {
                let tx = 44.0 * k + brand_w;
                canvas.text("›", tx, 0.0, 14.0 * k, th, 13.0 * k, argb(255, 0x5C, 0x5C, 0x64), false, Align::Center);
                let title_w = (ww - tx - 230.0 * k).max(80.0 * k);
                canvas.text(&self.current_title(), tx + 14.0 * k, 0.0, title_w, th, 12.5 * k, argb(255, 0xEC, 0xEC, 0xF0), false, Align::Left);
            }
        }

        // 3. KMPlayer Tab Media Info OSD Card (top-left)
        if self.show_osd_info {
            let ox = 14.0 * k;
            let oy = 46.0 * k;
            let ow = 310.0 * k;
            let oh = 176.0 * k;
            canvas.fill_rounded(ox, oy, ow, oh, 10.0 * k, argb(226, 0x16, 0x16, 0x1A));
            canvas.stroke_rounded(ox, oy, ow, oh, 10.0 * k, 1.0, argb(38, 255, 255, 255));
            canvas.text("媒体技术信息 OSD (Tab 隐藏)", ox + 12.0 * k, oy + 8.0 * k, ow - 24.0 * k, 20.0 * k, 11.5 * k, argb(255, 0xE8, 0xA9, 0x3C), true, Align::Left);
            let (info, pos, dur) = snap_clone
                .as_ref()
                .map(|s| (s.4.clone(), s.0, s.1))
                .unwrap_or_else(|| (MediaInfo::default(), 0.0, 0.0));
            let rows = [
                format!("解码内核: {}", if info.backend.is_empty() { "待机" } else { info.backend }),
                format!("画面规格: {}×{} · {:.1} fps (渲染 {} fps)", info.width, info.height, info.fps, self.render_fps),
                format!("时间进度: {} / {}  ·  倍速 {:.2}×", util::format_time(pos), util::format_time(dur), self.cfg.speed),
                format!("音量增益: {}%  ·  {}  ·  {}", self.cfg.volume_pct, self.channel.label(), self.eq.label()),
                format!("画面变换: {} · 旋转{}° · 缩放{}%", self.aspect.label(), self.rotate_quads as u32 * 90, (self.zoom * 100.0) as i32),
                format!("色彩调节: 亮{:+} 对{:+} 饱{:+}  ·  音同步{:+}ms", self.color.brightness, self.color.contrast, self.color.saturation, self.audio_delay_ms),
            ];
            for (i, line) in rows.iter().enumerate() {
                canvas.text(line, ox + 12.0 * k, oy + 32.0 * k + i as f32 * 22.0 * k, ow - 24.0 * k, 20.0 * k, 11.2 * k, argb(255, 0xD2, 0xD2, 0xDA), false, Align::Left);
            }
        }

        // 4. F3 Right-Side Playlist Drawer
        if self.playlist.visible {
            let dw = 248.0 * k;
            let dx = ww - dw;
            let dy = if self.fullscreen { 0.0 } else { 36.0 * k };
            let dh = wh - dy - 56.0 * k;
            canvas.fill_rect(dx, dy, dw, dh, argb(240, 0x16, 0x16, 0x19));
            canvas.fill_rect(dx, dy, 1.0, dh, argb(28, 255, 255, 255));
            canvas.text(
                &format!("播放列表 ({}) · {}", self.playlist.items.len(), self.playlist.loop_mode.label()),
                dx + 12.0 * k,
                dy + 8.0 * k,
                dw - 24.0 * k,
                24.0 * k,
                12.0 * k,
                argb(255, 0xE6, 0xE6, 0xEC),
                true,
                Align::Left,
            );
            let row_h = 28.0 * k;
            let max_rows = ((dh - 40.0 * k) / row_h).max(1.0) as usize;
            for (vis_i, item) in self.playlist.items.iter().skip(self.playlist.scroll).take(max_rows).enumerate() {
                let real_i = self.playlist.scroll + vis_i;
                let ry = dy + 36.0 * k + vis_i as f32 * row_h;
                let active = real_i == self.playlist.index;
                if active {
                    canvas.fill_rounded(dx + 6.0 * k, ry + 1.0, dw - 12.0 * k, row_h - 2.0, 6.0 * k, argb(255, 0x29, 0x29, 0x2E));
                    canvas.stroke_rounded(dx + 6.0 * k, ry + 1.0, dw - 12.0 * k, row_h - 2.0, 6.0 * k, 1.0, argb(42, 255, 255, 255));
                }
                let prefix = if active { "▸ " } else { "  " };
                let col = if active { argb(255, 0xF5, 0xF5, 0xF8) } else { argb(255, 0xA8, 0xA8, 0xB2) };
                canvas.text(&format!("{prefix}{}", item.title), dx + 12.0 * k, ry, dw - 24.0 * k, row_h, 11.5 * k, col, active, Align::Left);
            }
        }

        // 5. Floating Pause-to-Annotate Dock
        self.annot.draw_dock(canvas, self.w, self.h, k);

        // 6. Bottom Machined-Graphite Transport Bar + Top Bar Buttons
        if self.chrome_visible() {
            let bh_panel = 56.0 * k;
            if self.fullscreen {
                canvas.fill_gradient(0.0, wh - bh_panel - 16.0 * k, ww, bh_panel + 16.0 * k, argb(0, 12, 12, 15), argb(242, 16, 16, 19));
            } else {
                canvas.fill_rect(0.0, wh - bh_panel, ww, bh_panel, argb(248, 0x15, 0x15, 0x18));
                canvas.fill_rect(0.0, wh - bh_panel, ww, 1.0, argb(26, 255, 255, 255));
            }
            let (sx, sy, sw, sh) = self.scrub_rect();
            let track_y = sy + sh * 0.5 - 2.0 * k;
            canvas.fill_rounded(sx, track_y, sw, 4.0 * k, 2.0 * k, argb(70, 255, 255, 255));
            let (pos_raw, dur) = snap_clone.as_ref().map(|s| (s.0, s.1)).unwrap_or((0.0, 0.0));
            let frac = if let Some(sf) = self.scrub_preview_frac {
                sf.clamp(0.0, 1.0)
            } else if dur > 0.0 {
                (pos_raw / dur).clamp(0.0, 1.0) as f32
            } else {
                0.0
            };
            let pos = if let Some(sf) = self.scrub_preview_frac {
                if dur > 0.0 { sf as f64 * dur } else { pos_raw }
            } else {
                pos_raw
            };
            if let (Some(a), Some(b)) = (self.ab_a, self.ab_b) {
                if dur > 0.0 && b > a {
                    let ax = sx + (a / dur).clamp(0.0, 1.0) as f32 * sw;
                    let bx = sx + (b / dur).clamp(0.0, 1.0) as f32 * sw;
                    canvas.fill_rounded(ax, track_y - 1.0, (bx - ax).max(2.0), 6.0 * k, 2.0 * k, argb(170, 0x5A, 0xBC, 0x82));
                }
            }
            for bm in self.history.bookmarks_for(&self.loaded_target) {
                if dur > 0.0 {
                    let mx = sx + (bm.sec / dur).clamp(0.0, 1.0) as f32 * sw;
                    canvas.fill_rect(mx - 1.0, track_y - 3.0 * k, 2.5 * k, 10.0 * k, argb(235, 0xE8, 0xA9, 0x3C));
                }
            }
            canvas.fill_rounded(sx, track_y, sw * frac, 4.0 * k, 2.0 * k, argb(255, 0xED, 0xED, 0xF0));
            canvas.fill_circle(sx + sw * frac, track_y + 2.0 * k, 5.2 * k, argb(255, 255, 255, 255));

            // Time text
            let time_x = 12.0 * k + 5.0 * (31.0 * k) + 6.0 * k;
            let bar_y = wh - 36.0 * k;
            let time_lbl = format!("{} / {}", util::format_time(pos), util::format_time(dur));
            canvas.text(&time_lbl, time_x, bar_y, 130.0 * k, 28.0 * k, 11.8 * k, argb(255, 0xDC, 0xDC, 0xE4), false, Align::Left);

            // Volume 0..300% Slider
            let (vx, vy, vw, vh) = self.vol_rect();
            let vty = vy + vh * 0.5 - 2.0 * k;
            canvas.fill_rounded(vx, vty, vw, 4.0 * k, 2.0 * k, argb(66, 255, 255, 255));
            let vfrac = if self.cfg.muted { 0.0 } else { (self.cfg.volume_pct as f32 / 300.0).clamp(0.0, 1.0) };
            let vcol = if self.cfg.volume_pct > 100 { argb(255, 0xE8, 0xA9, 0x3C) } else { argb(255, 0xED, 0xED, 0xF0) };
            canvas.fill_rounded(vx, vty, vw * vfrac, 4.0 * k, 2.0 * k, vcol);
            canvas.fill_circle(vx + vw * vfrac, vty + 2.0 * k, 4.2 * k, argb(255, 255, 255, 255));

            // Buttons (top bar + bottom bar)
            let (mx, my) = (self.mouse_pt.0 as f32, self.mouse_pt.1 as f32);
            for ((bx, by, bw, bh), btn) in self.bar_buttons() {
                let hov = mx >= bx && mx <= bx + bw && my >= by && my <= by + bh;
                let active = match btn {
                    BarBtn::PinTop => self.cfg.always_on_top,
                    BarBtn::Playlist => self.playlist.visible,
                    BarBtn::Annotate => self.annot.open,
                    BarBtn::AbLoop => self.ab_a.is_some(),
                    _ => false,
                };
                if active {
                    canvas.fill_rounded(bx, by, bw, bh, 6.0 * k, argb(56, 0x5A, 0xBC, 0x82));
                } else if hov {
                    let hcol = if btn == BarBtn::Close { argb(180, 0xC8, 0x34, 0x38) } else { argb(38, 255, 255, 255) };
                    canvas.fill_rounded(bx, by, bw, bh, 6.0 * k, hcol);
                }
                let fg = if active { argb(255, 0x7E, 0xE2, 0xA8) } else { argb(255, 0xE4, 0xE4, 0xEC) };
                let cx = bx + bw * 0.5;
                let cy = by + bh * 0.5;
                let sw = (1.5 * k).max(1.2);
                match btn {
                    BarBtn::PinTop => {
                        // Crisp vector pushpin (head bar + stem + guard + needle)
                        canvas.line(cx - 3.6 * k, cy - 5.2 * k, cx + 3.6 * k, cy - 5.2 * k, sw, fg);
                        canvas.fill_rounded(cx - 2.3 * k, cy - 5.2 * k, 4.6 * k, 5.2 * k, 1.0 * k, fg);
                        canvas.line(cx - 4.4 * k, cy + 0.3 * k, cx + 4.4 * k, cy + 0.3 * k, sw, fg);
                        canvas.line(cx, cy + 0.3 * k, cx, cy + 5.8 * k, sw, fg);
                    }
                    BarBtn::Playlist => {
                        // Three razor-sharp horizontal bars
                        let lw = 11.0 * k;
                        for dy in [-3.8 * k, 0.0, 3.8 * k] {
                            canvas.fill_rounded(cx - lw * 0.5, cy + dy - 0.85 * k, lw, 1.7 * k, 0.8 * k, fg);
                        }
                    }
                    BarBtn::Annotate => {
                        // Crisp diagonal pencil + baseline
                        canvas.line(cx - 4.2 * k, cy + 3.2 * k, cx + 3.4 * k, cy - 4.4 * k, sw * 1.15, fg);
                        canvas.line(cx + 1.4 * k, cy - 5.0 * k, cx + 4.4 * k, cy - 2.0 * k, sw * 1.15, fg);
                        canvas.line(cx - 5.2 * k, cy + 4.4 * k, cx - 2.6 * k, cy + 3.6 * k, sw, fg);
                        canvas.line(cx - 4.8 * k, cy + 5.4 * k, cx + 4.8 * k, cy + 5.4 * k, sw * 0.9, fg);
                    }
                    BarBtn::Play => {
                        if self.last_paused {
                            canvas.polygon(
                                &[
                                    (cx - 3.6 * k, cy - 5.2 * k),
                                    (cx - 3.6 * k, cy + 5.2 * k),
                                    (cx + 5.0 * k, cy),
                                ],
                                fg,
                            );
                        } else {
                            canvas.fill_rounded(cx - 4.2 * k, cy - 5.0 * k, 3.0 * k, 10.0 * k, 1.0 * k, fg);
                            canvas.fill_rounded(cx + 1.2 * k, cy - 5.0 * k, 3.0 * k, 10.0 * k, 1.0 * k, fg);
                        }
                    }
                    BarBtn::PrevFile => {
                        canvas.fill_rounded(cx - 5.0 * k, cy - 4.4 * k, 1.6 * k, 8.8 * k, 0.6 * k, fg);
                        canvas.polygon(
                            &[
                                (cx + 4.6 * k, cy - 4.4 * k),
                                (cx + 4.6 * k, cy + 4.4 * k),
                                (cx - 2.2 * k, cy),
                            ],
                            fg,
                        );
                    }
                    BarBtn::NextFile => {
                        canvas.polygon(
                            &[
                                (cx - 4.6 * k, cy - 4.4 * k),
                                (cx - 4.6 * k, cy + 4.4 * k),
                                (cx + 2.2 * k, cy),
                            ],
                            fg,
                        );
                        canvas.fill_rounded(cx + 3.4 * k, cy - 4.4 * k, 1.6 * k, 8.8 * k, 0.6 * k, fg);
                    }
                    BarBtn::Mute => {
                        // Crisp vector speaker cone
                        canvas.polygon(
                            &[
                                (cx - 5.8 * k, cy - 2.2 * k),
                                (cx - 3.0 * k, cy - 2.2 * k),
                                (cx + 0.4 * k, cy - 5.0 * k),
                                (cx + 0.4 * k, cy + 5.0 * k),
                                (cx - 3.0 * k, cy + 2.2 * k),
                                (cx - 5.8 * k, cy + 2.2 * k),
                            ],
                            fg,
                        );
                        if self.cfg.muted || self.cfg.volume_pct == 0 {
                            let rc = argb(255, 0xE5, 0x5A, 0x5A);
                            canvas.line(cx + 2.4 * k, cy - 2.8 * k, cx + 6.4 * k, cy + 2.8 * k, sw, rc);
                            canvas.line(cx + 6.4 * k, cy - 2.8 * k, cx + 2.4 * k, cy + 2.8 * k, sw, rc);
                        } else {
                            canvas.line(cx + 2.8 * k, cy - 2.4 * k, cx + 3.6 * k, cy, sw, fg);
                            canvas.line(cx + 3.6 * k, cy, cx + 2.8 * k, cy + 2.4 * k, sw, fg);
                            canvas.line(cx + 4.8 * k, cy - 4.4 * k, cx + 6.2 * k, cy, sw, fg);
                            canvas.line(cx + 6.2 * k, cy, cx + 4.8 * k, cy + 4.4 * k, sw, fg);
                        }
                    }
                    BarBtn::Fullscreen => {
                        let d = 5.0 * k;
                        let arm = 3.4 * k;
                        if self.fullscreen {
                            // Inward corner brackets
                            canvas.line(cx - d, cy - d + arm, cx - d + arm, cy - d + arm, sw, fg);
                            canvas.line(cx - d + arm, cy - d, cx - d + arm, cy - d + arm, sw, fg);
                            canvas.line(cx + d, cy - d + arm, cx + d - arm, cy - d + arm, sw, fg);
                            canvas.line(cx + d - arm, cy - d, cx + d - arm, cy - d + arm, sw, fg);
                            canvas.line(cx - d, cy + d - arm, cx - d + arm, cy + d - arm, sw, fg);
                            canvas.line(cx - d + arm, cy + d, cx - d + arm, cy + d - arm, sw, fg);
                            canvas.line(cx + d, cy + d - arm, cx + d - arm, cy + d - arm, sw, fg);
                            canvas.line(cx + d - arm, cy + d, cx + d - arm, cy + d - arm, sw, fg);
                        } else {
                            // Outward corner brackets
                            canvas.line(cx - d, cy - d, cx - d + arm, cy - d, sw, fg);
                            canvas.line(cx - d, cy - d, cx - d, cy - d + arm, sw, fg);
                            canvas.line(cx + d - arm, cy - d, cx + d, cy - d, sw, fg);
                            canvas.line(cx + d, cy - d, cx + d, cy - d + arm, sw, fg);
                            canvas.line(cx - d, cy + d, cx - d + arm, cy + d, sw, fg);
                            canvas.line(cx - d, cy + d - arm, cx - d, cy + d, sw, fg);
                            canvas.line(cx + d - arm, cy + d, cx + d, cy + d, sw, fg);
                            canvas.line(cx + d, cy + d - arm, cx + d, cy + d, sw, fg);
                        }
                    }
                    _ => {
                        let label = match btn {
                            BarBtn::Min => "—",
                            BarBtn::Max => "□",
                            BarBtn::Close => "×",
                            BarBtn::PrevFrame => "‹|",
                            BarBtn::NextFrame => "|›",
                            BarBtn::AbLoop => if self.ab_a.is_none() { "A-B" } else if self.ab_b.is_none() { "A·" } else { "A⇄B" },
                            BarBtn::Speed => &format!("{:.1}×", self.cfg.speed),
                            BarBtn::Aspect => self.aspect.label(),
                            BarBtn::Sub => "CC",
                            _ => "",
                        };
                        let fs = match btn {
                            BarBtn::Aspect | BarBtn::Speed | BarBtn::AbLoop | BarBtn::Sub => 10.8 * k,
                            _ => 12.5 * k,
                        };
                        canvas.text(label, bx, by, bw, bh, fs, fg, false, Align::Center);
                    }
                }
            }
        }

        // 7. Transient Action OSD Toast (top-right)
        if let Some((ref msg, at)) = self.osd_msg {
            if at.elapsed().as_millis() < 2400 {
                let tw = canvas.text_width(msg, 12.0 * k, false) + 24.0 * k;
                let th = 28.0 * k;
                let tx = (ww - tw - 16.0 * k - if self.playlist.visible { 248.0 * k } else { 0.0 }).max(16.0 * k);
                let ty = 46.0 * k;
                canvas.fill_rounded(tx, ty, tw, th, 8.0 * k, argb(232, 0x1C, 0x1C, 0x21));
                canvas.stroke_rounded(tx, ty, tw, th, 8.0 * k, 1.0, argb(42, 255, 255, 255));
                canvas.text(msg, tx, ty, tw, th, 12.0 * k, argb(255, 0xF0, 0xF0, 0xF5), false, Align::Center);
            }
        }
    }

    fn handle_dock_click(&mut self, btn: DockBtn) {
        match btn {
            DockBtn::Tool(t) => {
                self.annot.tool = if self.annot.tool == t { Tool::None } else { t };
            }
            DockBtn::Color(i) => self.annot.color_idx = i.min(COLORS.len() - 1),
            DockBtn::Size(i) => self.annot.size_idx = i.min(2),
            DockBtn::Watermark => {
                self.annot.watermark = !self.annot.watermark;
                self.cfg.watermark = self.annot.watermark;
                self.cfg.save();
            }
            DockBtn::Backdrop => {
                self.annot.backdrop = self.annot.backdrop.next();
                self.cfg.shot_backdrop = self.annot.backdrop;
                self.cfg.save();
                self.toast(format!("截图背景: {}", self.annot.backdrop.label()));
            }
            DockBtn::Undo => self.annot.undo(),
            DockBtn::Redo => self.annot.redo_last(),
            DockBtn::Clear => self.annot.clear(),
            DockBtn::Pin => {
                self.annot.pinned = !self.annot.pinned;
                self.toast(if self.annot.pinned { "已锁定标注（播放时保留）" } else { "已取消锁定标注" });
            }
            DockBtn::Save => self.do_save_annotation(shift_down()),
            DockBtn::Copy => self.do_copy_annotation(),
            DockBtn::Close => self.annot.open = false,
        }
    }

    fn handle_bar_click(&mut self, btn: BarBtn) {
        match btn {
            BarBtn::PinTop => self.set_always_on_top(!self.cfg.always_on_top),
            BarBtn::Playlist => self.playlist.visible = !self.playlist.visible,
            BarBtn::Annotate => self.exec_menu_cmd(601),
            BarBtn::Min => defer(DeferredAction::MinimizeWindow),
            BarBtn::Max => defer(DeferredAction::MaximizeOrRestoreWindow),
            BarBtn::Close => unsafe {
                PostQuitMessage(0);
            },
            BarBtn::Play => self.toggle_pause(),
            BarBtn::PrevFrame => {
                self.engine.step_frame(-1);
                self.last_paused = true;
            }
            BarBtn::NextFrame => {
                self.engine.step_frame(1);
                self.last_paused = true;
            }
            BarBtn::PrevFile => self.step_playlist(-1),
            BarBtn::NextFile => self.step_playlist(1),
            BarBtn::Mute => {
                self.cfg.muted = !self.cfg.muted;
                self.engine.set_muted(self.cfg.muted);
                self.cfg.save();
                self.toast(if self.cfg.muted { "已静音" } else { "已恢复声音" });
            }
            BarBtn::AbLoop => {
                if self.ab_a.is_none() {
                    self.exec_menu_cmd(220);
                } else if self.ab_b.is_none() {
                    self.exec_menu_cmd(221);
                } else {
                    self.exec_menu_cmd(222);
                }
            }
            BarBtn::Speed => {
                let spds = [0.5, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0];
                let idx = spds.iter().position(|&x| (x - self.cfg.speed).abs() < 0.05).unwrap_or(2);
                self.cfg.speed = spds[(idx + 1) % spds.len()];
                self.engine.set_speed(self.cfg.speed);
                self.cfg.save();
                self.toast(format!("倍速 {:.2}×", self.cfg.speed));
            }
            BarBtn::Aspect => self.exec_menu_cmd(310),
            BarBtn::Sub => self.load_subtitle_dialog(),
            BarBtn::Fullscreen => self.toggle_fullscreen(),
        }
    }

    fn on_keydown(&mut self, vk: u16) {
        if self.edit_hwnd.is_some() {
            if vk == VK_ESCAPE.0 {
                self.close_edit_box(false);
            } else if vk == VK_RETURN.0 && (self.edit_purpose == EditPurpose::OpenUrl || ctrl_down()) {
                self.close_edit_box(true);
            }
            return;
        }
        let ctrl = ctrl_down();
        let shift = shift_down();
        let alt = alt_down();

        // Annotation-specific hotkeys when paused & annotating
        if self.annot.open {
            if ctrl && vk == b'Z' as u16 {
                self.annot.undo();
                return;
            }
            if ctrl && vk == b'Y' as u16 {
                self.annot.redo_last();
                return;
            }
            if ctrl && vk == b'S' as u16 {
                self.do_save_annotation(shift);
                return;
            }
            if vk == VK_RETURN.0 && !ctrl && !alt {
                self.do_copy_annotation();
                return;
            }
            if vk == VK_DELETE.0 {
                self.annot.clear();
                return;
            }
            if vk == VK_ESCAPE.0 {
                if self.annot.crop.is_some() {
                    self.annot.crop = None;
                } else {
                    self.annot.open = false;
                }
                return;
            }
        }

        // KMPlayer & Teaching universal hotkeys
        match vk {
            x if x == VK_SPACE.0 => self.toggle_pause(),
            x if x == VK_RETURN.0 => self.toggle_fullscreen(),
            x if x == VK_ESCAPE.0 => {
                if self.fullscreen {
                    self.toggle_fullscreen();
                } else if self.playlist.visible {
                    self.playlist.visible = false;
                }
            }
            x if x == VK_TAB.0 => self.show_osd_info = !self.show_osd_info,
            x if x == VK_F3.0 => self.playlist.visible = !self.playlist.visible,
            x if x == VK_F4.0 => self.exec_menu_cmd(705),
            x if x == VK_F5.0 => self.exec_menu_cmd(220),
            x if x == VK_F6.0 => self.exec_menu_cmd(221),
            x if x == VK_F7.0 => self.exec_menu_cmd(222),
            x if x == VK_F8.0 => self.toggle_mini_pip(),
            x if x == VK_F9.0 => self.exec_menu_cmd(310),
            x if x == VK_F1.0 && alt => self.exec_menu_cmd(505),
            x if x == VK_F2.0 && alt => self.exec_menu_cmd(506),
            x if x == VK_PRIOR.0 => self.step_playlist(-1),
            x if x == VK_NEXT.0 => self.step_playlist(1),
            x if x == VK_LEFT.0 => {
                if alt {
                    self.pan_x = (self.pan_x - 0.1).clamp(-1.0, 1.0);
                } else if let Some(ref s) = self.last_snap {
                    let step = if ctrl { 30.0 } else { 5.0 };
                    self.engine.seek_sec((s.pos_sec - step).max(0.0));
                    self.toast(format!("快退 -{step:.0}s"));
                }
            }
            x if x == VK_RIGHT.0 => {
                if alt {
                    self.pan_x = (self.pan_x + 0.1).clamp(-1.0, 1.0);
                } else if let Some(ref s) = self.last_snap {
                    let step = if ctrl { 30.0 } else { 5.0 };
                    self.engine.seek_sec((s.pos_sec + step).min(s.duration_sec.max(s.pos_sec + step)));
                    self.toast(format!("快进 +{step:.0}s"));
                }
            }
            x if x == VK_UP.0 => {
                if alt {
                    self.cfg.sub_pos_pct = (self.cfg.sub_pos_pct - 2).max(55);
                    self.toast(format!("字幕上移 {}%", self.cfg.sub_pos_pct));
                } else {
                    self.cfg.volume_pct = (self.cfg.volume_pct + 10).min(300);
                    self.cfg.muted = false;
                    self.engine.set_volume(self.cfg.volume_pct);
                    self.engine.set_muted(false);
                    self.toast(format!("音量 {}%", self.cfg.volume_pct));
                }
            }
            x if x == VK_DOWN.0 => {
                if alt {
                    self.cfg.sub_pos_pct = (self.cfg.sub_pos_pct + 2).min(96);
                    self.toast(format!("字幕下移 {}%", self.cfg.sub_pos_pct));
                } else {
                    self.cfg.volume_pct = (self.cfg.volume_pct - 10).max(0);
                    self.engine.set_volume(self.cfg.volume_pct);
                    self.toast(format!("音量 {}%", self.cfg.volume_pct));
                }
            }
            x if x == VK_OEM_COMMA.0 => {
                if shift {
                    self.exec_menu_cmd(412);
                } else {
                    self.engine.step_frame(-1);
                    self.last_paused = true;
                    self.toast("上一帧");
                }
            }
            x if x == VK_OEM_PERIOD.0 => {
                if shift {
                    self.exec_menu_cmd(413);
                } else {
                    self.engine.step_frame(1);
                    self.last_paused = true;
                    self.toast("下一帧");
                }
            }
            x if x == VK_OEM_4.0 => self.exec_menu_cmd(503), // [
            x if x == VK_OEM_6.0 => self.exec_menu_cmd(504), // ]
            x if x == VK_OEM_PLUS.0 => {
                self.zoom = (self.zoom + 0.15).min(3.0);
                self.toast(format!("画面缩放 {}%", (self.zoom * 100.0) as i32));
            }
            x if x == VK_OEM_MINUS.0 => {
                self.zoom = (self.zoom - 0.15).max(0.5);
                self.toast(format!("画面缩放 {}%", (self.zoom * 100.0) as i32));
            }
            x if x == b'0' as u16 => self.exec_menu_cmd(314),
            x if x == b'1' as u16 => self.resize_to_scale(0.5),
            x if x == b'2' as u16 => self.resize_to_scale(1.0),
            x if x == b'3' as u16 => self.resize_to_scale(1.5),
            x if x == b'4' as u16 => self.resize_to_scale(2.0),
            x if x == b'5' as u16 => self.toggle_fullscreen(),
            x if x == b'O' as u16 && ctrl => self.open_file_dialog(),
            x if x == b'O' as u16 && alt => self.load_subtitle_dialog(),
            x if x == b'U' as u16 && ctrl => self.exec_menu_cmd(103),
            x if x == b'T' as u16 && ctrl => self.set_always_on_top(!self.cfg.always_on_top),
            x if x == b'R' as u16 && ctrl => self.exec_menu_cmd(311),
            x if x == b'H' as u16 && ctrl => self.exec_menu_cmd(312),
            x if x == b'V' as u16 && ctrl => self.exec_menu_cmd(313),
            x if x == b'X' as u16 && alt => self.exec_menu_cmd(502),
            x if x == b'E' as u16 && ctrl => self.do_save_annotation(false),
            x if x == b'M' as u16 && !ctrl => self.handle_bar_click(BarBtn::Mute),
            x if x == b'F' as u16 && !ctrl => self.toggle_fullscreen(),
            x if x == b'B' as u16 && !ctrl => self.exec_menu_cmd(601),
            x if x == b'P' as u16 && !ctrl && !self.annot.open => self.exec_menu_cmd(223),
            // KMPlayer Color EQ: Q/W Brightness, A/S Contrast, Z/X Saturation, E Reset
            x if x == b'Q' as u16 && !ctrl => {
                self.color.brightness = (self.color.brightness - 5).max(-50);
                self.transformed_cache = None;
                self.toast(format!("亮度 {:+}", self.color.brightness));
            }
            x if x == b'W' as u16 && !ctrl => {
                self.color.brightness = (self.color.brightness + 5).min(50);
                self.transformed_cache = None;
                self.toast(format!("亮度 {:+}", self.color.brightness));
            }
            x if x == b'A' as u16 && !ctrl && !self.annot.open => {
                self.color.contrast = (self.color.contrast - 5).max(-50);
                self.transformed_cache = None;
                self.toast(format!("对比度 {:+}", self.color.contrast));
            }
            x if x == b'S' as u16 && !ctrl && !self.annot.open => {
                self.color.contrast = (self.color.contrast + 5).min(50);
                self.transformed_cache = None;
                self.toast(format!("对比度 {:+}", self.color.contrast));
            }
            x if x == b'Z' as u16 && !ctrl && !self.annot.open => {
                self.color.saturation = (self.color.saturation - 5).max(-50);
                self.transformed_cache = None;
                self.toast(format!("饱和度 {:+}", self.color.saturation));
            }
            x if x == b'X' as u16 && !ctrl && !self.annot.open => {
                self.color.saturation = (self.color.saturation + 5).min(50);
                self.transformed_cache = None;
                self.toast(format!("饱和度 {:+}", self.color.saturation));
            }
            x if x == b'E' as u16 && !ctrl => self.exec_menu_cmd(314),
            _ => {}
        }
    }
}

/// Deterministic headless QA mode: decodes a real frame and writes full-UI, pause-annotating,
/// and Cadre-backdrop exported screenshots via WIC without needing a visible desktop session.
pub fn run_qa_render(media_path: &str, out_dir: &Path, force_ffmpeg: bool) -> Result<String, String> {
    let t0 = Instant::now();
    std::fs::create_dir_all(out_dir).map_err(|e| e.to_string())?;
    let (frame, info) = engine::decode_single_frame_for_qa(media_path, 1.5, force_ffmpeg)?;
    let decode_ms = t0.elapsed().as_millis();

    let (w, h) = (1280i32, 760i32);
    let mut st = AppState::new(HWND::default(), w, h, 1.0, Config::default(), HistoryStore::default());
    st.ab_a = Some(1.0);
    st.ab_b = Some(6.0);
    st.show_osd_info = true;
    st.osd_msg = Some(("KMPlayer 专业模式就绪 · 音量 100%".into(), Instant::now()));
    st.last_snap = Some(Snapshot {
        frame: Some(Arc::new(frame.clone())),
        info: info.clone(),
        pos_sec: 1.5,
        duration_sec: (info.duration_us as f64 / 1_000_000.0).max(12.0),
        paused: false,
        ended: false,
        audio_peak: 0.65,
        error: None,
        embedded_srt: None,
    });
    st.last_paused = false;
    st.loaded_target = media_path.to_owned();
    st.frame_counter = 60;
    st.render_fps = 60;
    st.playlist.load_target(media_path);
    st.playlist.visible = true;
    if let Some(sub_p) = subtitle::find_matching_subtitle(Path::new(media_path)) {
        st.subtitle = SubtitleTrack::load_file(&sub_p).ok();
    }

    // 1. Render Full Window + Tab Media Info OSD + F3 Playlist Drawer
    let c1 = Canvas::new(w, h).ok_or("Canvas::new failed")?;
    st.render(&c1);
    let p1 = out_dir.join("player-osd-playlist.png");
    paint::save_png(&p1, w as u32, h as u32, &c1.read_bgra())?;

    // 2. Render Paused + Teaching Annotation Dock + All Shapes (Square 1:1, Circle 1:1, Rect, Arrow, Mosaic, Step, Text)
    st.show_osd_info = false;
    st.playlist.visible = false;
    st.last_paused = true;
    st.annot.open = true;
    st.annot.tool = Tool::Arrow;
    st.annot.backdrop = Backdrop::Ocean;
    let ratio = frame.w as f32 / frame.h.max(1) as f32;
    let sq_w = 0.14f32;
    let sq_h = (sq_w * ratio).min(0.4);
    st.annot.shapes = vec![
        Shape { tool: Tool::Square, color: COLORS[0], size: 1, pts: vec![(0.08, 0.16), (0.08 + sq_w, 0.16 + sq_h)], text: String::new(), num: 0 },
        Shape { tool: Tool::Circle, color: COLORS[2], size: 1, pts: vec![(0.32, 0.18), (0.32 + sq_w, 0.18 + sq_h)], text: String::new(), num: 0 },
        Shape { tool: Tool::Rect, color: COLORS[1], size: 1, pts: vec![(0.56, 0.16), (0.84, 0.44)], text: String::new(), num: 0 },
        Shape { tool: Tool::Arrow, color: COLORS[3], size: 1, pts: vec![(0.24, 0.62), (0.54, 0.34)], text: String::new(), num: 0 },
        Shape { tool: Tool::Mosaic, color: COLORS[4], size: 1, pts: vec![(0.10, 0.68), (0.38, 0.84)], text: String::new(), num: 0 },
        Shape { tool: Tool::Step, color: COLORS[0], size: 1, pts: vec![(0.62, 0.66), (0.72, 0.50)], text: String::new(), num: 1 },
        Shape { tool: Tool::Text, color: COLORS[4], size: 1, pts: vec![(0.50, 0.72)], text: "重点构图解析\n光影层次与视觉主轴".into(), num: 0 },
    ];
    st.osd_msg = None;
    let c2 = Canvas::new(w, h).ok_or("Canvas::new failed")?;
    st.render(&c2);
    let p2 = out_dir.join("player-paused-annotating.png");
    paint::save_png(&p2, w as u32, h as u32, &c2.read_bgra())?;

    // 3. Export Cadre Ocean-Backdrop Annotated PNG
    let p3 = out_dir.join("player-exported-shot.png");
    let sub = st.active_subtitle_text();
    let (ew, eh) = st.annot.export_to_png(&p3, &frame.bgra, frame.w as i32, frame.h as i32, sub.as_deref())?;

    Ok(format!(
        "{{\"decode_ms\":{},\"backend\":\"{}\",\"video_w\":{},\"video_h\":{},\"export_w\":{},\"export_h\":{},\"shapes\":{}}}",
        decode_ms, info.backend, frame.w, frame.h, ew, eh, st.annot.shapes.len()
    ))
}

/// Real-time multi-frame playback + seek + full-window render benchmark harness (`--qa-play`).
/// Exercises the live `PlayerEngine` + WASAPI clock + persistent `Canvas` `StretchDIBits` pipeline.
pub fn run_qa_play(media_path: &str, secs: f64, force_ffmpeg: bool) -> Result<String, String> {
    paint::init();
    let (w, h) = (1160i32, 700i32);
    let cfg = Config { muted: true, prefer_ffmpeg: force_ffmpeg, ..Default::default() };
    let mut st = AppState::new(HWND::default(), w, h, 1.0, cfg, HistoryStore::default());
    st.last_paused = false;

    let res = (|| -> Result<String, String> {
        let canvas = Canvas::new(w, h).ok_or("Canvas::new failed")?;
        st.open_target(media_path, Some(0.0));
        let run_dur = std::time::Duration::from_secs_f64(secs.clamp(0.5, 10.0));
        let start = Instant::now();
        let mut distinct_frames = 0u32;
        let mut last_seq = 0u64;
        let mut last_pts = -1i64;
        let mut first_pts = -1i64;
        let mut render_us: Vec<u64> = Vec::with_capacity(256);
        let mut backend = String::new();
        let mut duration_sec = 0.0f64;
        let mut end_pos_sec = 0.0f64;

        while start.elapsed() < run_dur {
            let sn = st.engine.snapshot();
            if let Some(ref err) = sn.error {
                return Err(err.clone());
            }
            if !sn.info.backend.is_empty() {
                backend = sn.info.backend.to_owned();
            }
            if sn.duration_sec > 0.0 {
                duration_sec = sn.duration_sec;
            }
            end_pos_sec = sn.pos_sec;
            let (seq, pts) = sn
                .frame
                .as_ref()
                .map(|f| (f.seq, f.pts_us))
                .unwrap_or((0, -1));
            if seq != 0 && (seq != last_seq || pts != last_pts) {
                if first_pts < 0 {
                    first_pts = pts;
                }
                last_seq = seq;
                last_pts = pts;
                distinct_frames += 1;
                st.last_snap = Some(sn);
                let rt = Instant::now();
                st.render(&canvas);
                render_us.push(rt.elapsed().as_micros() as u64);
            }
            std::thread::sleep(std::time::Duration::from_millis(8));
        }

        // Mid-run seek verification
        let seek_target = if duration_sec > 2.2 {
            (duration_sec * 0.5).clamp(0.8, 4.0)
        } else {
            0.3
        };
        let pre_seek_seq = last_seq;
        let pre_seek_pts = last_pts;
        let t_seek = Instant::now();
        st.engine.seek_sec(seek_target);
        let mut seek_ms = 0u128;
        let mut got_seek_frame = false;
        let mut post_seek_frames = 0u32;
        let post_deadline = Instant::now() + std::time::Duration::from_millis(1200);
        let mut post_window_end = post_deadline;
        while Instant::now() < post_window_end {
            let sn = st.engine.snapshot();
            let (seq, pts) = sn
                .frame
                .as_ref()
                .map(|f| (f.seq, f.pts_us))
                .unwrap_or((0, -1));
            if seq != 0 && (seq != last_seq || pts != last_pts) {
                if !got_seek_frame && (seq != pre_seek_seq || pts != pre_seek_pts) {
                    got_seek_frame = true;
                    seek_ms = t_seek.elapsed().as_millis();
                    post_window_end = Instant::now() + std::time::Duration::from_millis(750);
                }
                if got_seek_frame {
                    post_seek_frames += 1;
                }
                last_seq = seq;
                last_pts = pts;
                st.last_snap = Some(sn);
                st.render(&canvas);
            }
            std::thread::sleep(std::time::Duration::from_millis(6));
        }

        let t_stop = Instant::now();
        st.engine.stop_playback();
        let stop_ms = t_stop.elapsed().as_millis();

        let avg_render_ms = if render_us.is_empty() {
            0.0
        } else {
            (render_us.iter().sum::<u64>() as f64 / render_us.len() as f64) / 1000.0
        };
        let max_render_ms = render_us.iter().copied().max().unwrap_or(0) as f64 / 1000.0;
        drop(canvas);

        Ok(format!(
            "{{\"backend\":\"{}\",\"distinct_frames\":{},\"first_pts_ms\":{},\"last_pts_ms\":{},\"end_pos_sec\":{:.3},\"avg_render_ms\":{:.2},\"max_render_ms\":{:.2},\"seek_ms\":{},\"post_seek_frames\":{},\"stop_ms\":{}}}",
            backend,
            distinct_frames,
            first_pts / 1000,
            last_pts / 1000,
            end_pos_sec,
            avg_render_ms,
            max_render_ms,
            seek_ms,
            post_seek_frames,
            stop_ms
        ))
    })();

    paint::shutdown();
    res
}

pub fn run_gui(initial_target: Option<String>, start_sec: Option<f64>) {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let app_id = util::wide("FrameBeam.Player.1");
        let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(app_id.as_ptr()));
    }
    let co = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
    paint::init();
    let cfg = Config::load();
    let history = HistoryStore::load();

    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let cls_name = util::wide("FrameBeamPlayerWindow");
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
            style: CS_HREDRAW | CS_VREDRAW | CS_DBLCLKS,
            lpfnWndProc: Some(wnd_proc),
            hInstance: HINSTANCE(hinst.0),
            hIcon: big_icon,
            hIconSm: small_icon,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(cls_name.as_ptr()),
            ..Default::default()
        };
        RegisterClassExW(&wc);

        let title = util::wide(APP_NAME_ZH);
        let style = WS_POPUP | WS_THICKFRAME | WS_MINIMIZEBOX | WS_MAXIMIZEBOX | WS_SYSMENU | WS_VISIBLE;
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_APPWINDOW,
            PCWSTR(cls_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            style,
            120,
            80,
            1160,
            700,
            None,
            None,
            HINSTANCE(hinst.0),
            None,
        ) else {
            paint::shutdown();
            if co.is_ok() {
                CoUninitialize();
            }
            return;
        };

        if !big_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_BIG as usize), LPARAM(big_icon.0 as isize));
        }
        if !small_icon.is_invalid() {
            let _ = SendMessageW(hwnd, WM_SETICON, WPARAM(ICON_SMALL as usize), LPARAM(small_icon.0 as isize));
        }

        let dark: i32 = 1;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_IMMERSIVE_DARK_MODE, &dark as *const _ as *const _, 4);
        let corner = DWMWCP_ROUND;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_WINDOW_CORNER_PREFERENCE, &corner as *const _ as *const _, 4);
        DragAcceptFiles(hwnd, true);

        let dpi = GetDpiForWindow(hwnd).max(96);
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        let mut st = AppState::new(
            hwnd,
            (rc.right - rc.left).max(1),
            (rc.bottom - rc.top).max(1),
            dpi as f32 / 96.0,
            cfg.clone(),
            history,
        );
        st.saved_style = style.0 as i32;
        if cfg.always_on_top {
            st.set_always_on_top(true);
        }
        if let Some(ref target) = initial_target {
            st.open_target(target, start_sec);
        }
        STATE.with(|c| *c.borrow_mut() = Some(st));
        drain_deferred_actions(hwnd);
        let _ = ShowWindow(hwnd, SW_SHOW);
        SetTimer(hwnd, TIMER_TICK, 16, None);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        // Persist resume timestamp & config cleanly on exit
        STATE.with(|c| {
            if let Ok(mut b) = c.try_borrow_mut() {
                if let Some(mut st) = b.take() {
                    if !st.loaded_target.is_empty() && st.cfg.resume_enabled {
                        let sn = st.engine.snapshot();
                        st.history.set_resume(&st.loaded_target, sn.pos_sec, sn.duration_sec);
                    }
                    st.cfg.save();
                    st.engine.stop_playback();
                }
            }
        });
        // Release persistent GDI+ backbuffer BEFORE GdiplusShutdown
        BACKBUF.with(|b| {
            if let Ok(mut slot) = b.try_borrow_mut() {
                *slot = None;
            }
        });
    }
    paint::shutdown();
    if co.is_ok() {
        unsafe { CoUninitialize() };
    }
}

/// Executes queued modal dialogs, popup menus, and synchronous Win32 window calls
/// completely outside any `STATE` `RefCell` borrow so reentrant `wnd_proc` messages
/// (`WM_PAINT`, `WM_TIMER`, `WM_SIZE`, `WM_NCHITTEST`) can never panic.
fn drain_deferred_actions(hwnd: HWND) {
    if DRAINING.with(|d| d.replace(true)) {
        return;
    }
    struct DrainGuard;
    impl Drop for DrainGuard {
        fn drop(&mut self) {
            DRAINING.with(|d| d.set(false));
        }
    }
    let _guard = DrainGuard;

    loop {
        let next = PENDING.with(|p| {
            let mut q = p.borrow_mut();
            if q.is_empty() {
                None
            } else {
                Some(q.remove(0))
            }
        });
        let Some(action) = next else {
            break;
        };

        match action {
            DeferredAction::OpenFileDialog => {
                let filter = playlist::file_dialog_filter();
                if let Some(p) = util::open_file_dialog(hwnd, "选择视频或音频文件", "所有支持的媒体文件", &filter) {
                    let s = p.to_string_lossy().into_owned();
                    STATE.with(|c| {
                        if let Ok(mut b) = c.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.open_target(&s, None);
                            }
                        }
                    });
                }
            }
            DeferredAction::OpenFolderDialog => {
                if let Some(p) = util::pick_folder_dialog(hwnd, "选择媒体文件夹") {
                    let s = p.to_string_lossy().into_owned();
                    STATE.with(|c| {
                        if let Ok(mut b) = c.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                st.open_target(&s, None);
                            }
                        }
                    });
                }
            }
            DeferredAction::LoadSubtitleDialog => {
                if let Some(p) = util::open_file_dialog(
                    hwnd,
                    "加载外部字幕",
                    "字幕文件 (SRT/ASS/VTT/LRC)",
                    "*.srt;*.ass;*.ssa;*.vtt;*.lrc",
                ) {
                    let loaded = SubtitleTrack::load_file(&p);
                    STATE.with(|c| {
                        if let Ok(mut b) = c.try_borrow_mut() {
                            if let Some(st) = b.as_mut() {
                                match loaded {
                                    Ok(t) => {
                                        let name = t.name.clone();
                                        st.subtitle = Some(t);
                                        st.toast(format!("已载入字幕 · {name}"));
                                    }
                                    Err(e) => st.toast(e),
                                }
                            }
                        }
                    });
                }
            }
            DeferredAction::SaveAnnotationAsDialog => {
                let prep = STATE.with(|c| {
                    let mut b = c.try_borrow_mut().ok()?;
                    let st = b.as_mut()?;
                    let sub = st.active_subtitle_text();
                    let view = st.current_frame_view()?;
                    let stem = util::sanitize_stem(&st.current_title());
                    let stamp = util::format_stamp_file(st.last_snap.as_ref().map(|s| s.pos_sec).unwrap_or(0.0));
                    Some((sub, view, format!("帧光标注_{stem}_{stamp}.png")))
                });
                if let Some((sub, view, def)) = prep {
                    if let Some(path) = util::save_png_dialog(hwnd, "保存教学标注截图", &def) {
                        let (buf, w, h) = view.as_slice();
                        STATE.with(|c| {
                            if let Ok(mut b) = c.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    match st.annot.export_to_png(&path, buf, w, h, sub.as_deref()) {
                                        Ok(_) => st.toast(format!(
                                            "已保存截图 · {}",
                                            path.file_name().map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
                                        )),
                                        Err(e) => st.toast(e),
                                    }
                                }
                            }
                        });
                    }
                }
            }
            DeferredAction::ShowContextMenu => {
                let snap = STATE.with(|c| {
                    c.try_borrow().ok().and_then(|b| b.as_ref().map(|st| st.menu_snapshot()))
                });
                if let Some(ms) = snap {
                    let cmd = show_context_menu_unborrowed(hwnd, &ms);
                    if cmd != 0 {
                        STATE.with(|c| {
                            if let Ok(mut b) = c.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    st.exec_menu_cmd(cmd);
                                }
                            }
                        });
                    }
                }
            }
            DeferredAction::SetWindowTitle(title) => {
                let w = util::wide(&title);
                unsafe {
                    let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
                }
            }
            DeferredAction::SetAlwaysOnTop(on) => unsafe {
                let _ = SetWindowPos(
                    hwnd,
                    if on { HWND_TOPMOST } else { HWND_NOTOPMOST },
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            },
            DeferredAction::ToggleFullscreen => {
                let info = STATE.with(|c| {
                    let b = c.try_borrow().ok()?;
                    let st = b.as_ref()?;
                    Some((st.fullscreen, st.saved_rect, st.saved_style, st.cfg.always_on_top))
                });
                if let Some((was_fs, saved_rect, saved_style, topmost)) = info {
                    unsafe {
                        if !was_fs {
                            let mut cur_rect = RECT::default();
                            let _ = GetWindowRect(hwnd, &mut cur_rect);
                            let cur_style = GetWindowLongW(hwnd, GWL_STYLE);
                            let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                            let mut mi = MONITORINFO {
                                cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                                ..Default::default()
                            };
                            if GetMonitorInfoW(mon, &mut mi).as_bool() {
                                let r = mi.rcMonitor;
                                STATE.with(|c| {
                                    if let Ok(mut b) = c.try_borrow_mut() {
                                        if let Some(st) = b.as_mut() {
                                            st.saved_rect = cur_rect;
                                            st.saved_style = cur_style;
                                            st.fullscreen = true;
                                        }
                                    }
                                });
                                SetWindowLongW(hwnd, GWL_STYLE, (WS_POPUP | WS_VISIBLE).0 as i32);
                                let _ = SetWindowPos(
                                    hwnd,
                                    HWND_TOP,
                                    r.left,
                                    r.top,
                                    r.right - r.left,
                                    r.bottom - r.top,
                                    SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                                );
                            }
                        } else {
                            STATE.with(|c| {
                                if let Ok(mut b) = c.try_borrow_mut() {
                                    if let Some(st) = b.as_mut() {
                                        st.fullscreen = false;
                                    }
                                }
                            });
                            SetWindowLongW(hwnd, GWL_STYLE, saved_style);
                            let r = saved_rect;
                            let _ = SetWindowPos(
                                hwnd,
                                if topmost { HWND_TOPMOST } else { HWND_NOTOPMOST },
                                r.left,
                                r.top,
                                (r.right - r.left).max(640),
                                (r.bottom - r.top).max(400),
                                SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                            );
                        }
                    }
                }
            }
            DeferredAction::ResizeToScale(scale) => {
                let info = STATE.with(|c| {
                    let mut b = c.try_borrow_mut().ok()?;
                    let st = b.as_mut()?;
                    let was_fs = st.fullscreen;
                    let (nw, nh) = st
                        .last_snap
                        .as_ref()
                        .filter(|s| s.info.width > 0 && s.info.height > 0)
                        .map(|s| (s.info.width as f32, s.info.height as f32))
                        .unwrap_or((1280.0, 720.0));
                    st.toast(format!("窗口比例 {}%", (scale * 100.0) as i32));
                    Some((was_fs, nw, nh))
                });
                if let Some((was_fs, nw, nh)) = info {
                    if was_fs {
                        defer(DeferredAction::ToggleFullscreen);
                        defer(DeferredAction::ResizeToScale(scale));
                        continue;
                    }
                    let tw = (nw * scale).clamp(480.0, 2560.0) as i32;
                    let th = (nh * scale).clamp(300.0, 1440.0) as i32;
                    unsafe {
                        let _ = SetWindowPos(hwnd, None, 0, 0, tw, th, SWP_NOMOVE | SWP_NOZORDER);
                    }
                }
            }
            DeferredAction::ToggleMiniPip => {
                let info = STATE.with(|c| {
                    let mut b = c.try_borrow_mut().ok()?;
                    let st = b.as_mut()?;
                    st.mini_pip = !st.mini_pip;
                    let on = st.mini_pip;
                    let k = st.k;
                    st.cfg.always_on_top = on;
                    st.cfg.save();
                    st.toast(if on { "迷你悬浮小窗模式 (F8 恢复)" } else { "已退出迷你小窗" });
                    Some((on, k))
                });
                if let Some((on, k)) = info {
                    if on {
                        unsafe {
                            let _ = SetWindowPos(
                                hwnd,
                                HWND_TOPMOST,
                                0,
                                0,
                                (480.0 * k) as i32,
                                (280.0 * k) as i32,
                                SWP_NOMOVE,
                            );
                        }
                    } else {
                        unsafe {
                            let _ = SetWindowPos(hwnd, HWND_NOTOPMOST, 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE);
                        }
                        defer(DeferredAction::ResizeToScale(0.85));
                    }
                }
            }
            DeferredAction::MinimizeWindow => unsafe {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            },
            DeferredAction::MaximizeOrRestoreWindow => unsafe {
                let mut r = RECT::default();
                let _ = GetWindowRect(hwnd, &mut r);
                let mon = MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
                let mut mi = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                let _ = GetMonitorInfoW(mon, &mut mi);
                let work = mi.rcWork;
                if (r.right - r.left) >= (work.right - work.left - 8) {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                } else {
                    let _ = ShowWindow(hwnd, SW_MAXIMIZE);
                }
            },
            DeferredAction::CloseEditBox { commit } => {
                let existing = STATE.with(|c| {
                    let mut b = c.try_borrow_mut().ok()?;
                    let st = b.as_mut()?;
                    let ed = st.edit_hwnd.take()?;
                    let font = st.edit_font.take();
                    let purpose = st.edit_purpose;
                    st.edit_purpose = EditPurpose::None;
                    Some((ed, font, purpose))
                });
                if let Some((ed, font, purpose)) = existing {
                    let text = unsafe {
                        let len = GetWindowTextLengthW(ed);
                        let mut buf = vec![0u16; (len + 1).max(1) as usize];
                        let got = GetWindowTextW(ed, &mut buf);
                        let s = String::from_utf16_lossy(&buf[..got as usize]);
                        let _ = DestroyWindow(ed);
                        if let Some(f) = font {
                            let _ = DeleteObject(f);
                        }
                        let _ = SetFocus(hwnd);
                        s
                    };
                    if commit && !text.trim().is_empty() {
                        STATE.with(|c| {
                            if let Ok(mut b) = c.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    match purpose {
                                        EditPurpose::AnnotText { nx, ny } => {
                                            st.annot.add_text(nx, ny, text.replace('\r', ""));
                                        }
                                        EditPurpose::OpenUrl => {
                                            st.open_target(text.trim(), Some(0.0));
                                        }
                                        EditPurpose::None => {}
                                    }
                                }
                            }
                        });
                    }
                }
            }
            DeferredAction::OpenEditBox { x, y, w, h, initial, purpose } => {
                let prev = STATE.with(|c| {
                    let mut b = c.try_borrow_mut().ok()?;
                    let st = b.as_mut()?;
                    let ed = st.edit_hwnd.take();
                    let font = st.edit_font.take();
                    st.edit_purpose = EditPurpose::None;
                    Some((ed, font, st.k))
                });
                if let Some((old_ed, old_font, k)) = prev {
                    if let Some(ed) = old_ed {
                        unsafe {
                            let _ = DestroyWindow(ed);
                        }
                    }
                    if let Some(f) = old_font {
                        unsafe {
                            let _ = DeleteObject(f);
                        }
                    }
                    let created = unsafe {
                        let hinst = GetModuleHandleW(None).unwrap_or_default();
                        let cls = util::wide("EDIT");
                        let txt = util::wide(&initial);
                        let style = WS_CHILD
                            | WS_VISIBLE
                            | WS_BORDER
                            | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_MULTILINE | ES_AUTOHSCROLL) as u32);
                        if let Ok(ed) = CreateWindowExW(
                            Default::default(),
                            PCWSTR(cls.as_ptr()),
                            PCWSTR(txt.as_ptr()),
                            style,
                            x,
                            y,
                            w,
                            h,
                            hwnd,
                            windows::Win32::UI::WindowsAndMessaging::HMENU(ID_TEXT_EDIT as *mut _),
                            HINSTANCE(hinst.0),
                            None,
                        ) {
                            let face = util::wide("Microsoft YaHei UI");
                            let font = CreateFontW(
                                -(18.0 * k) as i32,
                                0,
                                0,
                                0,
                                500,
                                0,
                                0,
                                0,
                                1,
                                0,
                                0,
                                5,
                                0,
                                PCWSTR(face.as_ptr()),
                            );
                            SendMessageW(ed, WM_SETFONT, WPARAM(font.0 as usize), LPARAM(1));
                            let _ = SetFocus(ed);
                            Some((ed, font))
                        } else {
                            None
                        }
                    };
                    if let Some((ed, font)) = created {
                        STATE.with(|c| {
                            if let Ok(mut b) = c.try_borrow_mut() {
                                if let Some(st) = b.as_mut() {
                                    st.edit_hwnd = Some(ed);
                                    st.edit_font = Some(font);
                                    st.edit_purpose = purpose;
                                }
                            }
                        });
                    }
                }
            }
        }
        unsafe {
            let _ = InvalidateRect(hwnd, None, false);
        }
    }
}

fn show_context_menu_unborrowed(hwnd: HWND, ms: &MenuSnapshot) -> usize {
    unsafe {
        let Ok(menu) = CreatePopupMenu() else {
            return 0;
        };
        let add_item = |m, id: usize, label: &str, checked: bool| {
            let w = util::wide(label);
            let flags = MF_STRING | if checked { MF_CHECKED } else { Default::default() };
            let _ = AppendMenuW(m, flags, id, PCWSTR(w.as_ptr()));
        };
        let add_sep = |m| {
            let _ = AppendMenuW(m, MF_SEPARATOR, 0, PCWSTR::null());
        };

        add_item(menu, 101, "打开媒体文件…\tCtrl+O", false);
        add_item(menu, 102, "打开文件夹…", false);
        add_item(menu, 103, "打开网络流 URL…\tCtrl+U", false);
        add_sep(menu);

        if let Ok(sub_spd) = CreatePopupMenu() {
            for (i, spd) in [0.5f64, 0.75, 1.0, 1.25, 1.5, 2.0, 3.0, 4.0].iter().enumerate() {
                add_item(sub_spd, 200 + i, &format!("{spd:.2}×"), (ms.speed - spd).abs() < 0.02);
            }
            let lbl = util::wide("播放倍速 (0.5× – 4.0×)");
            let _ = AppendMenuW(menu, MF_POPUP, sub_spd.0 as usize, PCWSTR(lbl.as_ptr()));
        }
        add_item(menu, 220, "设置 A-B 区间复读起点 A\tF5", ms.ab_a);
        add_item(menu, 221, "设置 A-B 区间复读终点 B\tF6", ms.ab_b);
        add_item(menu, 222, "清除 A-B 复读\tF7", false);
        add_item(menu, 223, "添加当前时间书签\tP", false);
        add_sep(menu);

        if let Ok(sub_vid) = CreatePopupMenu() {
            add_item(sub_vid, 301, "窗口 50%\t1", false);
            add_item(sub_vid, 302, "窗口 100% 原始\t2", false);
            add_item(sub_vid, 303, "窗口 150%\t3", false);
            add_item(sub_vid, 304, "窗口 200%\t4", false);
            add_sep(sub_vid);
            add_item(sub_vid, 310, &format!("宽高比: {} (切换)\tF9", ms.aspect_label), false);
            add_item(
                sub_vid,
                311,
                &format!("顺时针旋转 90° (当前 {}°)\tCtrl+R", ms.rotate_quads as u32 * 90),
                ms.rotate_quads != 0,
            );
            add_item(sub_vid, 312, "水平镜像翻转\tCtrl+H", ms.flip_h);
            add_item(sub_vid, 313, "垂直上下翻转\tCtrl+V", ms.flip_v);
            add_item(sub_vid, 314, "重置缩放与色彩\tE / 0", false);
            let lbl = util::wide("画面比例 / 旋转 / 色彩 (KMPlayer)");
            let _ = AppendMenuW(menu, MF_POPUP, sub_vid.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        if let Ok(sub_aud) = CreatePopupMenu() {
            add_item(sub_aud, 401, "音量 100% (标准)", ms.volume_pct == 100);
            add_item(sub_aud, 402, "音量 150% (教学放大)", ms.volume_pct == 150);
            add_item(sub_aud, 403, "音量 200% (强力放大)", ms.volume_pct == 200);
            add_item(sub_aud, 404, "音量 300% (极限放大)", ms.volume_pct == 300);
            add_sep(sub_aud);
            add_item(sub_aud, 410, &format!("声道: {} (切换)", ms.channel_label), ms.channel_non_stereo);
            add_item(sub_aud, 411, &format!("音效预设: {} (切换)", ms.eq_label), ms.eq_non_flat);
            add_item(sub_aud, 412, "音画同步 -50 ms", false);
            add_item(sub_aud, 413, "音画同步 +50 ms", false);
            add_item(sub_aud, 414, "切换内嵌音轨", false);
            let lbl = util::wide("音频 / 300% 音量增益 / 音效");
            let _ = AppendMenuW(menu, MF_POPUP, sub_aud.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        if let Ok(sub_cap) = CreatePopupMenu() {
            add_item(sub_cap, 501, "载入外部字幕 (UTF-8 / GBK)…\tAlt+O", false);
            add_item(sub_cap, 502, "显示/隐藏字幕\tAlt+X", ms.sub_visible);
            add_item(sub_cap, 503, "字幕延迟 -0.5s\t[", false);
            add_item(sub_cap, 504, "字幕提前 +0.5s\t]", false);
            add_item(sub_cap, 505, "增大字幕字号\tAlt+F1", false);
            add_item(sub_cap, 506, "减小字幕字号\tAlt+F2", false);
            let lbl = util::wide("字幕与时间同步");
            let _ = AppendMenuW(menu, MF_POPUP, sub_cap.0 as usize, PCWSTR(lbl.as_ptr()));
        }

        add_sep(menu);
        add_item(menu, 601, "暂停教学标注画板\tB", ms.annot_open);
        add_item(menu, 602, "暂停时自动唤出教学标注", ms.auto_annot);
        add_item(menu, 603, "复制当前标注截图到剪贴板\tEnter", false);
        add_item(menu, 604, "另存为高清 PNG…\tShift+Ctrl+S", false);
        add_sep(menu);
        add_item(menu, 701, "显示媒体技术信息 OSD\tTab", ms.show_osd);
        add_item(menu, 702, "播放列表抽屉\tF3", ms.playlist_visible);
        add_item(menu, 703, "窗口始终置顶\tCtrl+T", ms.always_on_top);
        add_item(menu, 704, "迷你无框悬浮小窗\tF8", ms.mini_pip);
        add_item(
            menu,
            705,
            if ms.prefer_ffmpeg {
                "解码内核: FFmpeg 全能核 (点击切回 GPU 直解)\tF4"
            } else {
                "解码内核: GPU 硬件直解 (点击切换 FFmpeg 全能核)\tF4"
            },
            ms.prefer_ffmpeg,
        );
        add_sep(menu);
        add_item(menu, 801, "将「帧光播放器」设为系统默认播放器", assoc::status(None).0);
        add_item(menu, 802, "打开 Windows 默认应用设置…", false);

        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let cmd = TrackPopupMenu(menu, TPM_LEFTALIGN | TPM_TOPALIGN | TPM_RETURNCMD, pt.x, pt.y, 0, hwnd, None).0 as usize;
        let _ = DestroyMenu(menu);
        cmd
    }
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => LRESULT(0),
        WM_ERASEBKGND => LRESULT(1),
        WM_SIZE => {
            let nw = util::loword_i(lparam.0).max(1);
            let nh = util::hiword_i(lparam.0).max(1);
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.w = nw;
                        st.h = nh;
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_DPICHANGED => {
            let dpi = (wparam.0 & 0xFFFF) as u32;
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.k = dpi.max(96) as f32 / 96.0;
                    }
                }
            });
            LRESULT(0)
        }
        WM_NCHITTEST => {
            let pt = POINT { x: util::loword_i(lparam.0), y: util::hiword_i(lparam.0) };
            let mut wr = RECT::default();
            let _ = GetWindowRect(hwnd, &mut wr);
            let hit = STATE.with(|c| {
                let Ok(b) = c.try_borrow() else {
                    return HTCLIENT;
                };
                let Some(st) = b.as_ref() else {
                    return HTCLIENT;
                };
                if st.fullscreen {
                    return HTCLIENT;
                }
                let border = (6.0 * st.k) as i32;
                let left = pt.x < wr.left + border;
                let right = pt.x >= wr.right - border;
                let top = pt.y < wr.top + border;
                let bottom = pt.y >= wr.bottom - border;
                if top && left { return HTTOPLEFT; }
                if top && right { return HTTOPRIGHT; }
                if bottom && left { return HTBOTTOMLEFT; }
                if bottom && right { return HTBOTTOMRIGHT; }
                if left { return HTLEFT; }
                if right { return HTRIGHT; }
                if top { return HTTOP; }
                if bottom { return HTBOTTOM; }
                let cy = pt.y - wr.top;
                let cx = pt.x - wr.left;
                if cy >= 0 && cy < (36.0 * st.k) as i32 && cx < (st.w - (205.0 * st.k) as i32) {
                    return HTCAPTION;
                }
                HTCLIENT
            });
            LRESULT(hit as isize)
        }
        WM_TIMER if wparam.0 == TIMER_TICK => {
            let dirty = STATE.with(|c| {
                let Ok(mut b) = c.try_borrow_mut() else {
                    return false;
                };
                let Some(st) = b.as_mut() else {
                    return false;
                };
                let mut dirty = false;
                let sn = st.engine.snapshot();
                if let Some(srt) = sn.embedded_srt.clone() {
                    if st.subtitle.is_none() {
                        st.subtitle = SubtitleTrack::parse("内嵌字幕", "srt", &srt).ok();
                        dirty = true;
                    }
                }
                if sn.ended && !st.loaded_target.is_empty() {
                    match st.playlist.loop_mode {
                        playlist::LoopMode::One => {
                            st.engine.seek_sec(0.0);
                            st.engine.set_paused(false);
                            dirty = true;
                        }
                        playlist::LoopMode::List if st.playlist.items.len() > 1 => {
                            st.step_playlist(1);
                            dirty = true;
                        }
                        _ => {}
                    }
                }
                if sn.paused != st.last_paused {
                    st.last_paused = sn.paused;
                    dirty = true;
                }
                if let Some((_, at)) = st.osd_msg {
                    if at.elapsed().as_millis() >= 2400 {
                        st.osd_msg = None;
                        dirty = true;
                    }
                }
                let new_frame_seq = sn
                    .frame
                    .as_ref()
                    .map(|f| f.seq)
                    .unwrap_or(0);
                if new_frame_seq != st.rendered_frame_seq {
                    st.rendered_frame_seq = new_frame_seq;
                    dirty = true;
                }
                let chrome_vis = st.chrome_visible();
                if chrome_vis != st.was_chrome_vis {
                    st.was_chrome_vis = chrome_vis;
                    dirty = true;
                }
                let pos_sec = sn.pos_sec.floor() as i64;
                let (_, _, sw, _) = st.scrub_rect();
                let scrub_px = if sn.duration_sec > 0.0 {
                    ((sn.pos_sec / sn.duration_sec).clamp(0.0, 1.0) * sw as f64).round() as i32
                } else {
                    0
                };
                if (chrome_vis || st.show_osd_info)
                    && (pos_sec != st.rendered_pos_sec || scrub_px != st.rendered_scrub_px)
                {
                    st.rendered_pos_sec = pos_sec;
                    st.rendered_scrub_px = scrub_px;
                    dirty = true;
                }
                if sn.frame.is_none() && !st.loaded_target.is_empty() {
                    let pip = ((sn.audio_peak * 24.0).round() as usize).clamp(1, 24);
                    if pip != st.rendered_peak_pip {
                        st.rendered_peak_pip = pip;
                        dirty = true;
                    }
                }
                let err_changed = sn.error != st.last_snap.as_ref().and_then(|s| s.error.clone());
                if err_changed {
                    dirty = true;
                }
                st.last_snap = Some(sn);
                dirty
            });
            drain_deferred_actions(hwnd);
            if dirty {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            let hdc = BeginPaint(hwnd, &mut ps);
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        BACKBUF.with(|bb| {
                            if let Ok(mut slot) = bb.try_borrow_mut() {
                                let need_new = slot
                                    .as_ref()
                                    .map(|cv| cv.w != st.w || cv.h != st.h)
                                    .unwrap_or(true);
                                if need_new {
                                    *slot = Canvas::new(st.w, st.h);
                                }
                                if let Some(ref canvas) = *slot {
                                    canvas.reset_clip();
                                    st.render(canvas);
                                    canvas.blit_to(hdc);
                                    st.frame_counter += 1;
                                    if st.fps_timer.elapsed().as_millis() >= 1000 {
                                        st.render_fps = st.frame_counter;
                                        st.frame_counter = 0;
                                        st.fps_timer = Instant::now();
                                    }
                                }
                            }
                        });
                    }
                }
            });
            let _ = EndPaint(hwnd, &ps);
            LRESULT(0)
        }
        WM_DROPFILES => {
            let hdrop = HDROP(wparam.0 as *mut _);
            let mut buf = [0u16; 1024];
            let len = DragQueryFileW(hdrop, 0, Some(&mut buf));
            DragFinish(hdrop);
            if len > 0 {
                let path = util::from_wide_slice(&buf[..len as usize]);
                STATE.with(|c| {
                    if let Ok(mut b) = c.try_borrow_mut() {
                        if let Some(st) = b.as_mut() {
                            let p = Path::new(&path);
                            let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                            if matches!(ext.as_str(), "srt" | "vtt" | "ass" | "ssa" | "lrc") {
                                if let Ok(t) = SubtitleTrack::load_file(p) {
                                    let name = t.name.clone();
                                    st.subtitle = Some(t);
                                    st.toast(format!("已载入字幕 · {name}"));
                                }
                            } else {
                                st.open_target(&path, None);
                            }
                        }
                    }
                });
                drain_deferred_actions(hwnd);
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_MOUSEMOVE => {
            let (px, py) = (util::loword_i(lparam.0), util::hiword_i(lparam.0));
            let need_paint = STATE.with(|c| {
                let Ok(mut b) = c.try_borrow_mut() else {
                    return false;
                };
                let Some(st) = b.as_mut() else {
                    return false;
                };
                let mut need = false;
                st.mouse_pt = (px, py);
                st.last_mouse = Instant::now();
                let chrome_vis = st.chrome_visible();
                if chrome_vis != st.was_chrome_vis {
                    st.was_chrome_vis = chrome_vis;
                    need = true;
                }
                if st.scrubbing {
                    let (sx, _, sw, _) = st.scrub_rect();
                    let frac = ((px as f32 - sx) / sw.max(1.0)).clamp(0.0, 1.0);
                    st.scrub_preview_frac = Some(frac);
                    if st.last_scrub_seek.elapsed().as_millis() >= 20 {
                        st.last_scrub_seek = Instant::now();
                        if let Some(ref sn) = st.last_snap {
                            if sn.duration_sec > 0.0 {
                                st.engine.seek_preview_sec(frac as f64 * sn.duration_sec);
                            }
                        }
                    }
                    return true;
                }
                if st.vol_dragging {
                    let (vx, _, vw, _) = st.vol_rect();
                    let frac = ((px as f32 - vx) / vw.max(1.0)).clamp(0.0, 1.0);
                    st.cfg.volume_pct = (frac * 300.0).round() as i32;
                    st.cfg.muted = st.cfg.volume_pct == 0;
                    st.engine.set_volume(st.cfg.volume_pct);
                    st.engine.set_muted(st.cfg.muted);
                    return true;
                }

                let new_bar = st.hit_bar_btn(px, py);
                if new_bar != st.hover_bar_btn {
                    st.hover_bar_btn = new_bar;
                    need = true;
                }
                let new_welcome = st.hit_welcome_btn(px, py);
                if new_welcome != st.hover_welcome_btn {
                    st.hover_welcome_btn = new_welcome;
                    need = true;
                }
                let (_, hit) = st.annot.hit_dock(px, py, st.w, st.h, st.k);
                if hit != st.annot.hover {
                    st.annot.hover = hit;
                    need = true;
                }

                // Annotation drag updates
                if st.annot.open && !matches!(st.annot.drag, DragMode::None) {
                    if let Some((vx, vy, vw, vh)) = st.last_snap.as_ref().and_then(|s| s.frame.as_ref()).map(|f| st.video_rect(f.w, f.h)) {
                        let nx = ((px as f32 - vx) / vw.max(1.0)).clamp(0.0, 1.0);
                        let ny = ((py as f32 - vy) / vh.max(1.0)).clamp(0.0, 1.0);
                        match st.annot.drag {
                            DragMode::Draw { anchor } => {
                                if let Some(ref mut d) = st.annot.draft {
                                    if matches!(d.tool, Tool::Pen | Tool::Highlighter) {
                                        let push = d
                                            .pts
                                            .last()
                                            .map(|&(lx, ly)| ((nx - lx) * vw).hypot((ny - ly) * vh) >= 0.5)
                                            .unwrap_or(true);
                                        if push {
                                            d.pts.push((nx, ny));
                                        }
                                    } else {
                                        let end = if d.tool == Tool::Square || (d.tool == Tool::Circle && !shift_down()) {
                                            let ax = vx + anchor.0 * vw;
                                            let ay = vy + anchor.1 * vh;
                                            let dx = px as f32 - ax;
                                            let dy = py as f32 - ay;
                                            let sx = if dx >= 0.0 { 1.0 } else { -1.0 };
                                            let sy = if dy >= 0.0 { 1.0 } else { -1.0 };
                                            let side = dx.abs().max(dy.abs());
                                            let ex = (ax + sx * side).clamp(vx, vx + vw);
                                            let ey = (ay + sy * side).clamp(vy, vy + vh);
                                            ((ex - vx) / vw.max(1.0), (ey - vy) / vh.max(1.0))
                                        } else {
                                            (nx, ny)
                                        };
                                        if d.pts.len() < 2 {
                                            d.pts.push(end);
                                        } else {
                                            d.pts[1] = end;
                                        }
                                    }
                                }
                            }
                            DragMode::NewCrop { anchor } => {
                                st.annot.crop = Some(CropRect {
                                    x: anchor.0.min(nx),
                                    y: anchor.1.min(ny),
                                    w: (nx - anchor.0).abs(),
                                    h: (ny - anchor.1).abs(),
                                });
                            }
                            DragMode::MoveCrop { dx, dy } => {
                                if let Some(ref mut cr) = st.annot.crop {
                                    cr.x = (nx - dx).clamp(0.0, (1.0 - cr.w).max(0.0));
                                    cr.y = (ny - dy).clamp(0.0, (1.0 - cr.h).max(0.0));
                                }
                            }
                            DragMode::ResizeCrop { handle, start } => {
                                let (mut l, mut t, mut r, mut b) = (start.x, start.y, start.x + start.w, start.y + start.h);
                                if handle == 0 || handle == 6 || handle == 7 { l = nx; }
                                if handle == 2 || handle == 3 || handle == 4 { r = nx; }
                                if handle <= 2 { t = ny; }
                                if (4..=6).contains(&handle) { b = ny; }
                                st.annot.crop = Some(CropRect {
                                    x: l.min(r),
                                    y: t.min(b),
                                    w: (r - l).abs().max(0.02),
                                    h: (b - t).abs().max(0.02),
                                });
                            }
                            DragMode::None => {}
                        }
                        need = true;
                    }
                }
                need
            });
            if need_paint {
                let _ = InvalidateRect(hwnd, None, false);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (px, py) = (util::loword_i(lparam.0), util::hiword_i(lparam.0));
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.last_mouse = Instant::now();
                        if st.edit_hwnd.is_some() {
                            st.close_edit_box(true);
                            return;
                        }
                        let (fx, fy) = (px as f32, py as f32);
                        // Bar buttons (always checked first)
                        for ((bx, by, bw, bh), btn) in st.bar_buttons() {
                            if fx >= bx && fx <= bx + bw && fy >= by && fy <= by + bh {
                                st.handle_bar_click(btn);
                                return;
                            }
                        }
                        // Empty screen open button
                        if st.loaded_target.is_empty() {
                            let (bx, by, bw, bh) = st.welcome_open_btn_rect();
                            if fx >= bx && fx <= bx + bw && fy >= by && fy <= by + bh {
                                st.open_file_dialog();
                            }
                            return;
                        }
                        // Scrub bar
                        let (sx, sy, sw, sh) = st.scrub_rect();
                        if fx >= sx && fx <= sx + sw && fy >= sy - 4.0 && fy <= sy + sh + 4.0 {
                            st.scrubbing = true;
                            SetCapture(hwnd);
                            let frac = ((fx - sx) / sw.max(1.0)).clamp(0.0, 1.0);
                            st.scrub_preview_frac = Some(frac);
                            st.last_scrub_seek = Instant::now();
                            if let Some(ref sn) = st.last_snap {
                                if sn.duration_sec > 0.0 {
                                    st.engine.seek_sec(frac as f64 * sn.duration_sec);
                                }
                            }
                            return;
                        }
                        // Volume slider
                        let (vx, vy, vw, vh) = st.vol_rect();
                        if fx >= vx && fx <= vx + vw && fy >= vy - 4.0 && fy <= vy + vh + 4.0 {
                            st.vol_dragging = true;
                            SetCapture(hwnd);
                            let frac = ((fx - vx) / vw.max(1.0)).clamp(0.0, 1.0);
                            st.cfg.volume_pct = (frac * 300.0).round() as i32;
                            st.cfg.muted = st.cfg.volume_pct == 0;
                            st.engine.set_volume(st.cfg.volume_pct);
                            st.engine.set_muted(st.cfg.muted);
                            return;
                        }
                        // Playlist drawer row click
                        if st.playlist.visible && fx >= st.w as f32 - 248.0 * st.k {
                            let dy = if st.fullscreen { 0.0 } else { 36.0 * st.k };
                            let row_h = 28.0 * st.k;
                            if fy >= dy + 36.0 * st.k {
                                let vis = ((fy - (dy + 36.0 * st.k)) / row_h) as usize;
                                let idx = st.playlist.scroll + vis;
                                if let Some(item) = st.playlist.items.get(idx).cloned() {
                                    st.playlist.index = idx;
                                    st.play_item(&item.target, Some(0.0));
                                }
                            }
                            return;
                        }
                        // Annotation dock hit
                        let (on_dock, dock_btn) = st.annot.hit_dock(px, py, st.w, st.h, st.k);
                        if on_dock {
                            if let Some(b) = dock_btn {
                                st.handle_dock_click(b);
                            }
                            return;
                        }
                        // Annotation canvas hit when paused & annotating
                        if st.annot.open {
                            if let Some((rx, ry, rw, rh)) = st.last_snap.as_ref().and_then(|s| s.frame.as_ref()).map(|f| st.video_rect(f.w, f.h)) {
                                if fx >= rx && fx <= rx + rw && fy >= ry && fy <= ry + rh {
                                    let nx = ((fx - rx) / rw.max(1.0)).clamp(0.0, 1.0);
                                    let ny = ((fy - ry) / rh.max(1.0)).clamp(0.0, 1.0);
                                    if let Some(cr) = st.annot.crop {
                                        let cx = rx + cr.x * rw;
                                        let cy = ry + cr.y * rh;
                                        let cw = cr.w * rw;
                                        let ch = cr.h * rh;
                                        for (i, (hx, hy)) in annot::crop_handles(cx, cy, cw, ch).iter().enumerate() {
                                            if (fx - hx).abs() <= 9.0 * st.k && (fy - hy).abs() <= 9.0 * st.k {
                                                SetCapture(hwnd);
                                                st.annot.drag = DragMode::ResizeCrop { handle: i, start: cr };
                                                return;
                                            }
                                        }
                                    }
                                    if st.annot.tool == Tool::Crop {
                                        SetCapture(hwnd);
                                        if let Some(cr) = st.annot.crop {
                                            if nx >= cr.x && nx <= cr.x + cr.w && ny >= cr.y && ny <= cr.y + cr.h {
                                                st.annot.drag = DragMode::MoveCrop { dx: nx - cr.x, dy: ny - cr.y };
                                                return;
                                            }
                                        }
                                        st.annot.crop = Some(CropRect { x: nx, y: ny, w: 0.0, h: 0.0 });
                                        st.annot.drag = DragMode::NewCrop { anchor: (nx, ny) };
                                        return;
                                    }
                                    if st.annot.tool == Tool::Text {
                                        st.open_edit_box(px, py, (220.0 * st.k) as i32, (36.0 * st.k) as i32, "", EditPurpose::AnnotText { nx, ny });
                                        return;
                                    }
                                    if st.annot.tool != Tool::None {
                                        SetCapture(hwnd);
                                        let num = if st.annot.tool == Tool::Step { st.annot.next_step_num() } else { 0 };
                                        st.annot.draft = Some(Shape {
                                            tool: st.annot.tool,
                                            color: COLORS[st.annot.color_idx],
                                            size: st.annot.size_idx,
                                            pts: vec![(nx, ny)],
                                            text: String::new(),
                                            num,
                                        });
                                        st.annot.drag = DragMode::Draw { anchor: (nx, ny) };
                                        return;
                                    }
                                }
                            }
                        }
                        // Otherwise click on video toggles play/pause
                        st.toggle_pause();
                    }
                }
            });
            drain_deferred_actions(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.scrubbing || st.vol_dragging {
                            if st.scrubbing {
                                if let Some(frac) = st.scrub_preview_frac.take() {
                                    if let Some(ref sn) = st.last_snap {
                                        if sn.duration_sec > 0.0 {
                                            st.engine.seek_sec(frac as f64 * sn.duration_sec);
                                        }
                                    }
                                }
                            }
                            st.scrubbing = false;
                            st.vol_dragging = false;
                            st.cfg.save();
                            let _ = ReleaseCapture();
                            return;
                        }
                        if !matches!(st.annot.drag, DragMode::None) {
                            let _ = ReleaseCapture();
                            let mode = std::mem::replace(&mut st.annot.drag, DragMode::None);
                            if let DragMode::NewCrop { .. } = mode {
                                if st.annot.crop.map(|cr| cr.w < 0.02 || cr.h < 0.02).unwrap_or(false) {
                                    st.annot.crop = None;
                                }
                            } else if let Some(d) = st.annot.draft.take() {
                                let keep = d.tool == Tool::Step || d.pts.len() >= 2;
                                if keep {
                                    st.annot.shapes.push(d);
                                    st.annot.redo.clear();
                                }
                            }
                        }
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_LBUTTONDBLCLK => {
            let (px, py) = (util::loword_i(lparam.0), util::hiword_i(lparam.0));
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if st.loaded_target.is_empty() && py > (36.0 * st.k) as i32 && py < st.h - (58.0 * st.k) as i32 {
                            st.open_file_dialog();
                        } else if st.annot.open && st.annot.crop.is_some() && matches!(st.annot.tool, Tool::Crop | Tool::None) {
                            st.do_copy_annotation();
                        } else if py > (36.0 * st.k) as i32 && py < st.h - (58.0 * st.k) as i32 {
                            let _ = px;
                            st.toggle_fullscreen();
                        }
                    }
                }
            });
            drain_deferred_actions(hwnd);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            defer(DeferredAction::ShowContextMenu);
            drain_deferred_actions(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) as i16) as i32;
            let step = if delta > 0 { 1 } else { -1 };
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if ctrl_down() {
                            st.zoom = (st.zoom + step as f32 * 0.12).clamp(0.5, 3.0);
                            st.toast(format!("画面缩放 {}%", (st.zoom * 100.0) as i32));
                        } else if shift_down() {
                            if let Some(ref sn) = st.last_snap {
                                st.engine.seek_sec((sn.pos_sec + step as f64 * 5.0).max(0.0));
                            }
                        } else {
                            st.cfg.volume_pct = (st.cfg.volume_pct + step * 5).clamp(0, 300);
                            st.cfg.muted = st.cfg.volume_pct == 0;
                            st.engine.set_volume(st.cfg.volume_pct);
                            st.engine.set_muted(st.cfg.muted);
                            st.toast(format!("音量 {}%", st.cfg.volume_pct));
                        }
                    }
                }
            });
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_KEYDOWN => {
            let vk = wparam.0 as u16;
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        st.on_keydown(vk);
                    }
                }
            });
            drain_deferred_actions(hwnd);
            let _ = InvalidateRect(hwnd, None, false);
            LRESULT(0)
        }
        WM_CLOSE => {
            let _ = KillTimer(hwnd, TIMER_TICK);
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            STATE.with(|c| {
                if let Ok(mut b) = c.try_borrow_mut() {
                    if let Some(st) = b.as_mut() {
                        if let Some(f) = st.edit_font.take() {
                            let _ = DeleteObject(f);
                        }
                    }
                }
            });
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}
