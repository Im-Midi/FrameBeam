//! Per-user Windows file association (HKCU, zero UAC required), Uninstall entry,
//! Desktop/Start Menu shortcuts, and Windows Settings Default Apps handoff.

use std::path::{Path, PathBuf};

use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::ERROR_SUCCESS;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, IPersistFile, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegCreateKeyExW, RegDeleteTreeW, RegDeleteValueW, RegEnumValueW, RegOpenKeyExW,
    RegQueryValueExW, RegSetValueExW, HKEY, HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_DWORD,
    REG_OPTION_NON_VOLATILE, REG_SZ, REG_VALUE_TYPE,
};
use windows::Win32::UI::Shell::{
    IShellLinkW, SHChangeNotify, ShellExecuteW, ShellLink, SHCNE_ASSOCCHANGED, SHCNF_IDLIST,
};
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

use crate::config::{APP_NAME_ZH, VERSION};
use crate::playlist::ASSOC_EXTS;
use crate::util;

pub const APP_ID: &str = "FrameBeam.Player";
pub const PROG_ID: &str = "FrameBeam.Media";
pub const APP_DESC_ZH: &str = "帧光播放器 — 极速微内核开源全能音视频播放器，支持高清解码与暂停教学标注";
const UNINSTALL_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Uninstall\FrameBeam";

fn set_reg_bytes(root: HKEY, subkey: &str, name: &str, ty: REG_VALUE_TYPE, bytes: &[u8]) -> Result<(), String> {
    let sub_w = util::wide(subkey);
    let name_w = util::wide(name);
    unsafe {
        let mut h = HKEY::default();
        let rc = RegCreateKeyExW(
            root,
            PCWSTR(sub_w.as_ptr()),
            0,
            PCWSTR::null(),
            REG_OPTION_NON_VOLATILE,
            KEY_WRITE,
            None,
            &mut h,
            None,
        );
        if rc != ERROR_SUCCESS {
            return Err(format!("RegCreateKeyExW({subkey}) failed: {}", rc.0));
        }
        let pname = if name.is_empty() { PCWSTR::null() } else { PCWSTR(name_w.as_ptr()) };
        let rc2 = RegSetValueExW(h, pname, 0, ty, Some(bytes));
        let _ = RegCloseKey(h);
        if rc2 != ERROR_SUCCESS {
            return Err(format!("RegSetValueExW({subkey}\\{name}) failed: {}", rc2.0));
        }
    }
    Ok(())
}

fn set_sz(root: HKEY, subkey: &str, name: &str, value: &str) -> Result<(), String> {
    let val_w = util::wide(value);
    let bytes = unsafe { std::slice::from_raw_parts(val_w.as_ptr() as *const u8, val_w.len() * 2) };
    set_reg_bytes(root, subkey, name, REG_SZ, bytes)
}

fn set_dword(root: HKEY, subkey: &str, name: &str, value: u32) -> Result<(), String> {
    set_reg_bytes(root, subkey, name, REG_DWORD, &value.to_le_bytes())
}

fn get_sz(root: HKEY, subkey: &str, name: &str) -> Option<String> {
    let sub_w = util::wide(subkey);
    let name_w = util::wide(name);
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), 0, KEY_READ, &mut h) != ERROR_SUCCESS {
            return None;
        }
        let mut typ = REG_VALUE_TYPE::default();
        let mut len = 0u32;
        let pname = if name.is_empty() { PCWSTR::null() } else { PCWSTR(name_w.as_ptr()) };
        if RegQueryValueExW(h, pname, None, Some(&mut typ), None, Some(&mut len)) != ERROR_SUCCESS || len < 2 {
            let _ = RegCloseKey(h);
            return None;
        }
        let mut buf = vec![0u16; (len as usize).div_ceil(2)];
        let rc = RegQueryValueExW(
            h,
            pname,
            None,
            Some(&mut typ),
            Some(buf.as_mut_ptr() as *mut u8),
            Some(&mut len),
        );
        let _ = RegCloseKey(h);
        if rc == ERROR_SUCCESS {
            Some(util::from_wide_slice(&buf))
        } else {
            None
        }
    }
}

fn delete_value(root: HKEY, subkey: &str, name: &str) {
    let sub_w = util::wide(subkey);
    let name_w = util::wide(name);
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(root, PCWSTR(sub_w.as_ptr()), 0, KEY_WRITE, &mut h) == ERROR_SUCCESS {
            let pname = if name.is_empty() { PCWSTR::null() } else { PCWSTR(name_w.as_ptr()) };
            let _ = RegDeleteValueW(h, pname);
            let _ = RegCloseKey(h);
        }
    }
}

pub fn delete_tree(root: HKEY, subkey: &str) {
    let sub_w = util::wide(subkey);
    unsafe {
        let _ = RegDeleteTreeW(root, PCWSTR(sub_w.as_ptr()));
    }
}

fn norm_root(root: Option<&str>) -> String {
    match root.map(|s| s.trim().trim_matches('\\')).filter(|s| !s.is_empty()) {
        Some(r) => r.to_owned(),
        None => "Software".to_owned(),
    }
}

pub fn register(exe_path: &Path, exts: Option<&[&str]>, registry_root: Option<&str>) -> Result<(), String> {
    let abs = exe_path
        .canonicalize()
        .unwrap_or_else(|_| exe_path.to_path_buf());
    let abs_str = abs.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
    let root = norm_root(registry_root);
    let chosen = exts.filter(|s| !s.is_empty()).unwrap_or(ASSOC_EXTS);
    let icon = format!("\"{abs_str}\",0");
    let open_cmd = format!("\"{abs_str}\" \"%1\"");
    let exe_base = abs
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "帧光播放器.exe".into());

    // 1. ProgID
    let prog = format!(r"{root}\Classes\{PROG_ID}");
    set_sz(HKEY_CURRENT_USER, &prog, "", &format!("{APP_NAME_ZH} 媒体文件"))?;
    set_sz(HKEY_CURRENT_USER, &prog, "FriendlyTypeName", &format!("{APP_NAME_ZH} 媒体文件"))?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{prog}\DefaultIcon"), "", &icon)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{prog}\shell\open"), "", &format!("使用 {APP_NAME_ZH} 播放"))?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{prog}\shell\open"), "FriendlyAppName", APP_NAME_ZH)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{prog}\shell\open"), "Icon", &icon)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{prog}\shell\open\command"), "", &open_cmd)?;

    // 2. Applications\<exe>
    let app_key = format!(r"{root}\Classes\Applications\{exe_base}");
    set_sz(HKEY_CURRENT_USER, &app_key, "FriendlyAppName", APP_NAME_ZH)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{app_key}\DefaultIcon"), "", &icon)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{app_key}\shell\open"), "FriendlyAppName", APP_NAME_ZH)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{app_key}\shell\open"), "Icon", &icon)?;
    set_sz(HKEY_CURRENT_USER, &format!(r"{app_key}\shell\open\command"), "", &open_cmd)?;
    delete_tree(HKEY_CURRENT_USER, &format!(r"{app_key}\SupportedTypes"));
    for ext in chosen {
        set_sz(HKEY_CURRENT_USER, &format!(r"{app_key}\SupportedTypes"), ext, "")?;
    }

    // 3. Capabilities + FileAssociations
    let cap = format!(r"{root}\FrameBeam\Capabilities");
    set_sz(HKEY_CURRENT_USER, &cap, "ApplicationName", APP_NAME_ZH)?;
    set_sz(HKEY_CURRENT_USER, &cap, "ApplicationDescription", APP_DESC_ZH)?;
    set_sz(HKEY_CURRENT_USER, &cap, "ApplicationIcon", &icon)?;
    delete_tree(HKEY_CURRENT_USER, &format!(r"{cap}\FileAssociations"));
    for ext in chosen {
        set_sz(HKEY_CURRENT_USER, &format!(r"{cap}\FileAssociations"), ext, PROG_ID)?;
    }

    // 4. RegisteredApplications
    set_sz(HKEY_CURRENT_USER, &format!(r"{root}\RegisteredApplications"), APP_ID, &cap)?;

    // 5. OpenWithProgids + fallback default class per extension
    for ext in chosen {
        let ext_key = format!(r"{root}\Classes\{ext}");
        set_sz(HKEY_CURRENT_USER, &format!(r"{ext_key}\OpenWithProgids"), PROG_ID, "")?;
        let cur = get_sz(HKEY_CURRENT_USER, &ext_key, "").unwrap_or_default();
        if cur.trim().is_empty() {
            let _ = set_sz(HKEY_CURRENT_USER, &ext_key, "", PROG_ID);
        }
    }

    if root == "Software" {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
    }
    Ok(())
}

pub fn unregister(registry_root: Option<&str>) {
    let root = norm_root(registry_root);
    delete_value(HKEY_CURRENT_USER, &format!(r"{root}\RegisteredApplications"), APP_ID);
    for ext in ASSOC_EXTS {
        let ext_key = format!(r"{root}\Classes\{ext}");
        delete_value(HKEY_CURRENT_USER, &format!(r"{ext_key}\OpenWithProgids"), PROG_ID);
        if get_sz(HKEY_CURRENT_USER, &ext_key, "").as_deref() == Some(PROG_ID) {
            delete_value(HKEY_CURRENT_USER, &ext_key, "");
        }
    }
    delete_tree(HKEY_CURRENT_USER, &format!(r"{root}\Classes\{PROG_ID}"));
    delete_tree(HKEY_CURRENT_USER, &format!(r"{root}\Classes\Applications\帧光播放器.exe"));
    delete_tree(HKEY_CURRENT_USER, &format!(r"{root}\Classes\Applications\framebeam.exe"));
    delete_tree(HKEY_CURRENT_USER, &format!(r"{root}\FrameBeam"));
    if root == "Software" {
        unsafe {
            SHChangeNotify(SHCNE_ASSOCCHANGED, SHCNF_IDLIST, None, None);
        }
    }
}

pub fn status(registry_root: Option<&str>) -> (bool, Vec<String>) {
    let root = norm_root(registry_root);
    let Some(cap) = get_sz(HKEY_CURRENT_USER, &format!(r"{root}\RegisteredApplications"), APP_ID) else {
        return (false, Vec::new());
    };
    let fa_key = util::wide(&format!(r"{cap}\FileAssociations"));
    let mut exts = Vec::new();
    unsafe {
        let mut h = HKEY::default();
        if RegOpenKeyExW(HKEY_CURRENT_USER, PCWSTR(fa_key.as_ptr()), 0, KEY_READ, &mut h) == ERROR_SUCCESS {
            let mut idx = 0u32;
            loop {
                let mut name = [0u16; 64];
                let mut name_len = name.len() as u32;
                let rc = RegEnumValueW(
                    h,
                    idx,
                    windows::core::PWSTR(name.as_mut_ptr()),
                    &mut name_len,
                    None,
                    None,
                    None,
                    None,
                );
                if rc != ERROR_SUCCESS {
                    break;
                }
                exts.push(util::from_wide_slice(&name[..name_len as usize]).to_ascii_lowercase());
                idx += 1;
            }
            let _ = RegCloseKey(h);
        }
    }
    exts.sort();
    (true, exts)
}

pub fn register_uninstall(install_dir: &Path, exe_path: &Path, uninstaller_path: &Path) -> Result<(), String> {
    let dir_s = install_dir.to_string_lossy();
    let exe_s = exe_path.to_string_lossy();
    let un_s = uninstaller_path.to_string_lossy();
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "DisplayName", APP_NAME_ZH)?;
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "DisplayIcon", &format!("\"{exe_s}\",0"))?;
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "InstallLocation", &dir_s)?;
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "Publisher", "FrameBeam Open Source")?;
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "DisplayVersion", VERSION)?;
    set_sz(HKEY_CURRENT_USER, UNINSTALL_KEY, "UninstallString", &format!("\"{un_s}\" --uninstall"))?;
    let _ = set_dword(HKEY_CURRENT_USER, UNINSTALL_KEY, "NoModify", 1);
    let _ = set_dword(HKEY_CURRENT_USER, UNINSTALL_KEY, "NoRepair", 1);
    Ok(())
}

pub fn unregister_uninstall() {
    delete_tree(HKEY_CURRENT_USER, UNINSTALL_KEY);
}

pub fn open_default_apps_settings() {
    let verb = util::wide("open");
    let target = util::wide("ms-settings:defaultapps");
    unsafe {
        let co = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let _ = ShellExecuteW(
            None,
            PCWSTR(verb.as_ptr()),
            PCWSTR(target.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if co.is_ok() {
            CoUninitialize();
        }
    }
}

unsafe fn write_lnk(lnk_path: &Path, exe_path: &Path, work_dir: &Path) -> windows::core::Result<()> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let exe_w = util::wide(&exe_path.to_string_lossy());
    let wd_w = util::wide(&work_dir.to_string_lossy());
    let desc_w = util::wide("帧光播放器 · 极速开源全能音视频播放器");
    let dst_w = util::wide(&lnk_path.to_string_lossy());
    link.SetPath(PCWSTR(exe_w.as_ptr()))?;
    link.SetWorkingDirectory(PCWSTR(wd_w.as_ptr()))?;
    link.SetIconLocation(PCWSTR(exe_w.as_ptr()), 0)?;
    link.SetDescription(PCWSTR(desc_w.as_ptr()))?;
    let pf: IPersistFile = link.cast()?;
    pf.Save(PCWSTR(dst_w.as_ptr()), true)?;
    Ok(())
}

pub fn create_shortcuts(exe_path: &Path, desktop: bool, start_menu: bool) -> Result<(), String> {
    if !desktop && !start_menu {
        return Ok(());
    }
    let wd = exe_path.parent().unwrap_or_else(|| Path::new("."));
    unsafe {
        let co = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let res = (|| -> Result<(), String> {
            if desktop {
                if let Ok(home) = std::env::var("USERPROFILE") {
                    let desk = PathBuf::from(home).join("Desktop");
                    if desk.is_dir() {
                        write_lnk(&desk.join("帧光播放器.lnk"), exe_path, wd)
                            .map_err(|e| format!("创建桌面快捷方式失败: {e}"))?;
                    }
                }
            }
            if start_menu {
                if let Ok(app) = std::env::var("APPDATA") {
                    let dir = PathBuf::from(app).join(r"Microsoft\Windows\Start Menu\Programs\帧光播放器");
                    let _ = std::fs::create_dir_all(&dir);
                    write_lnk(&dir.join("帧光播放器.lnk"), exe_path, wd)
                        .map_err(|e| format!("创建开始菜单快捷方式失败: {e}"))?;
                }
            }
            Ok(())
        })();
        if co.is_ok() {
            CoUninitialize();
        }
        res
    }
}

pub fn remove_shortcuts() {
    if let Ok(home) = std::env::var("USERPROFILE") {
        let _ = std::fs::remove_file(PathBuf::from(home).join("Desktop").join("帧光播放器.lnk"));
    }
    if let Ok(app) = std::env::var("APPDATA") {
        let _ = std::fs::remove_dir_all(PathBuf::from(app).join(r"Microsoft\Windows\Start Menu\Programs\帧光播放器"));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn register_status_and_unregister_isolated() {
        let root = format!(r"Software\FrameBeamTest_{}", std::process::id());
        let exe = std::env::current_exe().unwrap();
        register(&exe, Some(&[".mp4", ".mkv", ".flv", ".mp3"]), Some(&root)).unwrap();
        let (ok, exts) = status(Some(&root));
        assert!(ok);
        assert_eq!(exts, vec![".flv", ".mkv", ".mp3", ".mp4"]);
        unregister(Some(&root));
        let (ok2, exts2) = status(Some(&root));
        assert!(!ok2 && exts2.is_empty());
        delete_tree(HKEY_CURRENT_USER, &root);
    }
}
