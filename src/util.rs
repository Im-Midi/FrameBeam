//! Small Windows utilities: UTF-16 conversion, GBK/UTF-16 text decoding,
//! natural filename sorting, time formatting, and modern Shell file dialogs.

use std::cmp::Ordering;
use std::path::{Path, PathBuf};

use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Foundation::HWND;
use windows::Win32::Globalization::{MultiByteToWideChar, MULTI_BYTE_TO_WIDE_CHAR_FLAGS};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    FileOpenDialog, FileSaveDialog, IFileDialog, IFileOpenDialog, IFileSaveDialog,
    FOS_FORCEFILESYSTEM, FOS_OVERWRITEPROMPT, FOS_PATHMUSTEXIST, FOS_PICKFOLDERS,
    SIGDN_FILESYSPATH,
};

pub const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn from_wide_slice(w: &[u16]) -> String {
    let end = w.iter().position(|&c| c == 0).unwrap_or(w.len());
    String::from_utf16_lossy(&w[..end])
}

pub fn loword_i(lp: isize) -> i32 {
    (lp as i16) as i32
}

pub fn hiword_i(lp: isize) -> i32 {
    ((lp >> 16) as i16) as i32
}

/// Decode text bytes with automatic BOM / UTF-8 / UTF-16 / GBK (CP936) detection.
pub fn decode_text_auto(bytes: &[u8]) -> String {
    if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return String::from_utf8_lossy(&bytes[3..]).into_owned();
    }
    if bytes.starts_with(&[0xFF, 0xFE]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if bytes.starts_with(&[0xFE, 0xFF]) && bytes.len() >= 2 {
        let u16s: Vec<u16> = bytes[2..]
            .chunks_exact(2)
            .map(|c| u16::from_be_bytes([c[0], c[1]]))
            .collect();
        return String::from_utf16_lossy(&u16s);
    }
    if let Ok(s) = std::str::from_utf8(bytes) {
        return s.to_owned();
    }
    // Fallback to Windows GBK (CP936) for legacy Chinese subtitles.
    decode_codepage(bytes, 936).unwrap_or_else(|| String::from_utf8_lossy(bytes).into_owned())
}

pub fn decode_codepage(bytes: &[u8], codepage: u32) -> Option<String> {
    if bytes.is_empty() {
        return Some(String::new());
    }
    unsafe {
        let need = MultiByteToWideChar(codepage, MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0), bytes, None);
        if need <= 0 {
            return None;
        }
        let mut buf = vec![0u16; need as usize];
        let written = MultiByteToWideChar(
            codepage,
            MULTI_BYTE_TO_WIDE_CHAR_FLAGS(0),
            bytes,
            Some(&mut buf),
        );
        if written <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..written as usize]))
    }
}

pub fn format_time(sec: f64) -> String {
    if !sec.is_finite() || sec < 0.0 {
        return "00:00".into();
    }
    let total = sec.floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}

pub fn format_stamp_file(sec: f64) -> String {
    let total = sec.max(0.0).floor() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h:02}h{m:02}m{s:02}s")
    } else {
        format!("{m:02}m{s:02}s")
    }
}

pub fn timestamp_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    format!("{secs}")
}

/// Natural numeric-aware filename comparison (e.g. `ep2` < `ep10`).
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut ia, mut ib) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (ia.peek().copied(), ib.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
            (Some(ca), Some(cb)) if ca.is_ascii_digit() && cb.is_ascii_digit() => {
                let mut na: u128 = 0;
                let mut la = 0usize;
                while let Some(&c) = ia.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    na = na.saturating_mul(10).saturating_add((c as u8 - b'0') as u128);
                    la += 1;
                    ia.next();
                }
                let mut nb: u128 = 0;
                let mut lb = 0usize;
                while let Some(&c) = ib.peek() {
                    if !c.is_ascii_digit() {
                        break;
                    }
                    nb = nb.saturating_mul(10).saturating_add((c as u8 - b'0') as u128);
                    lb += 1;
                    ib.next();
                }
                if na != nb {
                    return na.cmp(&nb);
                }
                if la != lb {
                    return la.cmp(&lb);
                }
            }
            (Some(ca), Some(cb)) => {
                ia.next();
                ib.next();
                let ord = ca.to_ascii_lowercase().cmp(&cb.to_ascii_lowercase());
                if ord != Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

pub fn data_dir() -> PathBuf {
    if let Ok(app) = std::env::var("APPDATA") {
        if !app.trim().is_empty() {
            return PathBuf::from(app).join("FrameBeam");
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            return dir.to_path_buf();
        }
    }
    PathBuf::from(".")
}

pub fn default_shots_dir(media_path: Option<&Path>) -> PathBuf {
    if let Some(p) = media_path {
        if let Some(dir) = p.parent() {
            let sub = dir.join("帧光标注");
            if std::fs::create_dir_all(&sub).is_ok() {
                return sub;
            }
        }
    }
    if let Ok(home) = std::env::var("USERPROFILE") {
        let pic = PathBuf::from(home).join("Pictures").join("帧光标注");
        if std::fs::create_dir_all(&pic).is_ok() {
            return pic;
        }
    }
    let fallback = data_dir().join("shots");
    let _ = std::fs::create_dir_all(&fallback);
    fallback
}

pub fn sanitize_stem(s: &str) -> String {
    let mut out = String::new();
    for ch in s.trim().chars().take(48) {
        if ch.is_control() || matches!(ch, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*') {
            out.push('_');
        } else {
            out.push(ch);
        }
    }
    let clean = out.trim_matches(|c| c == '.' || c == ' ');
    if clean.is_empty() {
        "FrameBeam".into()
    } else {
        clean.to_owned()
    }
}

unsafe fn run_file_dialog<F>(f: F) -> Option<PathBuf>
where
    F: FnOnce() -> windows::core::Result<PathBuf>,
{
    let co = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    let res = f();
    if co.is_ok() {
        CoUninitialize();
    }
    res.ok().filter(|p| !p.as_os_str().is_empty())
}

unsafe fn show_dialog_path(dlg: &IFileDialog, owner: HWND) -> windows::core::Result<PathBuf> {
    dlg.Show(owner)?;
    let item = dlg.GetResult()?;
    let raw: PWSTR = item.GetDisplayName(SIGDN_FILESYSPATH)?;
    let s = raw.to_string().unwrap_or_default();
    CoTaskMemFree(Some(raw.0 as *const _));
    Ok(PathBuf::from(s))
}

pub fn open_file_dialog(owner: HWND, title: &str, filter_name: &str, filter_spec: &str) -> Option<PathBuf> {
    unsafe {
        run_file_dialog(|| {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dlg.GetOptions()?;
            dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let tw = wide(title);
            dlg.SetTitle(PCWSTR(tw.as_ptr()))?;
            let fn_w = wide(filter_name);
            let fs_w = wide(filter_spec);
            let all_n = wide("所有文件 (*.*)");
            let all_s = wide("*.*");
            let specs = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(fn_w.as_ptr()),
                    pszSpec: PCWSTR(fs_w.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(all_n.as_ptr()),
                    pszSpec: PCWSTR(all_s.as_ptr()),
                },
            ];
            dlg.SetFileTypes(&specs)?;
            show_dialog_path(&dlg.into(), owner)
        })
    }
}

pub fn pick_folder_dialog(owner: HWND, title: &str) -> Option<PathBuf> {
    unsafe {
        run_file_dialog(|| {
            let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dlg.GetOptions()?;
            dlg.SetOptions(opts | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM | FOS_PATHMUSTEXIST)?;
            let tw = wide(title);
            dlg.SetTitle(PCWSTR(tw.as_ptr()))?;
            show_dialog_path(&dlg.into(), owner)
        })
    }
}

pub fn save_png_dialog(owner: HWND, title: &str, default_name: &str) -> Option<PathBuf> {
    unsafe {
        run_file_dialog(|| {
            let dlg: IFileSaveDialog = CoCreateInstance(&FileSaveDialog, None, CLSCTX_INPROC_SERVER)?;
            let opts = dlg.GetOptions()?;
            dlg.SetOptions(opts | FOS_FORCEFILESYSTEM | FOS_OVERWRITEPROMPT)?;
            let tw = wide(title);
            dlg.SetTitle(PCWSTR(tw.as_ptr()))?;
            let dw = wide(default_name);
            dlg.SetFileName(PCWSTR(dw.as_ptr()))?;
            let ext_w = wide("png");
            dlg.SetDefaultExtension(PCWSTR(ext_w.as_ptr()))?;
            let fn_w = wide("PNG Image");
            let fs_w = wide("*.png");
            let specs = [COMDLG_FILTERSPEC {
                pszName: PCWSTR(fn_w.as_ptr()),
                pszSpec: PCWSTR(fs_w.as_ptr()),
            }];
            dlg.SetFileTypes(&specs)?;
            show_dialog_path(&dlg.into(), owner)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_sorting_orders_numbers() {
        let mut v = vec!["ep10.mp4", "ep2.mp4", "ep1.mp4", "ep20.mp4"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, vec!["ep1.mp4", "ep2.mp4", "ep10.mp4", "ep20.mp4"]);
    }

    #[test]
    fn decode_utf8_utf16_and_gbk() {
        assert_eq!(decode_text_auto("你好世界".as_bytes()), "你好世界");
        // UTF-16LE with BOM for "帧光"
        let mut u16_bytes = vec![0xFF, 0xFE];
        for c in "帧光".encode_utf16() {
            u16_bytes.extend_from_slice(&c.to_le_bytes());
        }
        assert_eq!(decode_text_auto(&u16_bytes), "帧光");
        // GBK bytes for "中文" (0xD6 0xD0 0xCE 0xC4)
        assert_eq!(decode_text_auto(&[0xD6, 0xD0, 0xCE, 0xC4]), "中文");
    }
}
