use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=assets/framebeam.rc");
    println!("cargo:rerun-if-changed=assets/framebeam.ico");
    println!("cargo:rerun-if-changed=assets/framebeam-setup.ico");
    println!("cargo:rerun-if-changed=assets/brand_160.lzms");
    println!("cargo:rerun-if-changed=assets/setup_160.lzms");
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-env-changed=FRAMEBEAM_PAYLOAD_PATH");
    let out_dir = PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR"));
    write_lzms_payload(&out_dir);
    if env::var_os("CARGO_CFG_WINDOWS").is_some() && cfg!(windows) {
        if let Some(rc_exe) = find_rc_exe() {
            let specs = [
                (
                    "framebeam",
                    "framebeam.ico",
                    "framebeam.rc",
                    "framebeam.res",
                    "FrameBeam Ultra-Fast Media & Teaching Player",
                    "帧光播放器.exe",
                ),
                (
                    "framebeam-setup",
                    "framebeam-setup.ico",
                    "framebeam-setup.rc",
                    "framebeam-setup.res",
                    "FrameBeam Player Setup Wizard",
                    "帧光播放器安装程序.exe",
                ),
            ];
            for (bin_name, ico_name, rc_name, res_name, desc, orig_file) in specs {
                let rc = stamp_rc(&out_dir, ico_name, rc_name, desc, orig_file);
                let res = out_dir.join(res_name);
                let status = Command::new(&rc_exe)
                    .current_dir(&out_dir)
                    .args(["/nologo", "/fo"])
                    .arg(&res)
                    .arg(&rc)
                    .status();
                match status {
                    Ok(s) if s.success() && res.exists() => {
                        println!("cargo:rustc-link-arg-bin={bin_name}={}", res.display());
                    }
                    Ok(s) => {
                        println!("cargo:warning=rc.exe ({bin_name}) exited with {s}; building without embedded icon");
                    }
                    Err(e) => {
                        println!("cargo:warning=failed to run rc.exe ({bin_name}: {e}); building without embedded icon");
                    }
                }
            }
        } else {
            println!("cargo:warning=rc.exe not found; building without embedded icon");
        }
    }
}

#[cfg(windows)]
#[link(name = "cabinet")]
extern "system" {
    fn CreateCompressor(
        algorithm: u32,
        allocation_routines: *const std::ffi::c_void,
        compressor_handle: *mut *mut std::ffi::c_void,
    ) -> i32;
    fn Compress(
        compressor_handle: *mut std::ffi::c_void,
        uncompressed_data: *const u8,
        uncompressed_data_size: usize,
        compressed_buffer: *mut u8,
        compressed_buffer_size: usize,
        compressed_data_size: *mut usize,
    ) -> i32;
    fn CloseCompressor(compressor_handle: *mut std::ffi::c_void) -> i32;
}

fn write_lzms_payload(out_dir: &Path) {
    let dst = out_dir.join("payload.lzms");
    if let Some(payload_path) = env::var_os("FRAMEBEAM_PAYLOAD_PATH").filter(|v| !v.is_empty()) {
        let p = PathBuf::from(payload_path);
        println!("cargo:rerun-if-changed={}", p.display());
        if p.is_file() {
            let raw = fs::read(&p).expect("read FRAMEBEAM_PAYLOAD_PATH");
            assert!(raw.len() <= u32::MAX as usize);
            #[cfg(windows)]
            {
                const COMPRESS_ALGORITHM_LZMS: u32 = 5;
                unsafe {
                    let mut h: *mut std::ffi::c_void = std::ptr::null_mut();
                    assert!(
                        CreateCompressor(COMPRESS_ALGORITHM_LZMS, std::ptr::null(), &mut h) != 0,
                        "CreateCompressor(LZMS) failed"
                    );
                    let mut comp = vec![0u8; raw.len() + 65536];
                    let mut comp_len: usize = 0;
                    let ok = Compress(
                        h,
                        raw.as_ptr(),
                        raw.len(),
                        comp.as_mut_ptr(),
                        comp.len(),
                        &mut comp_len,
                    );
                    CloseCompressor(h);
                    assert!(ok != 0 && comp_len > 0, "Compress(LZMS) failed");
                    comp.truncate(comp_len);
                    let mut out = Vec::with_capacity(4 + comp.len());
                    out.extend_from_slice(&(raw.len() as u32).to_le_bytes());
                    out.extend_from_slice(&comp);
                    fs::write(&dst, out).expect("write payload.lzms");
                }
            }
            println!("cargo:rustc-env=FRAMEBEAM_LZMS_PATH={}", dst.display());
            return;
        }
    }
    fs::write(&dst, [0u8; 4]).expect("write empty payload.lzms");
    println!("cargo:rustc-env=FRAMEBEAM_LZMS_PATH={}", dst.display());
}

fn find_rc_exe() -> Option<PathBuf> {
    if let Ok(p) = env::var("RC_EXE") {
        let pb = PathBuf::from(p);
        if pb.is_file() {
            return Some(pb);
        }
    }
    if let Ok(path) = env::var("PATH") {
        for dir in env::split_paths(&path) {
            let cand = dir.join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    for base in [
        r"C:\Program Files (x86)\Windows Kits\10\bin",
        r"D:\Windows Kits\10\bin",
        r"C:\Windows Kits\10\bin",
    ] {
        let root = Path::new(base);
        if !root.is_dir() {
            continue;
        }
        let mut versions: Vec<PathBuf> = fs::read_dir(root)
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.is_dir())
            .collect();
        versions.sort();
        for dir in versions.into_iter().rev() {
            let cand = dir.join("x64").join("rc.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
        let fallback = root.join("x64").join("rc.exe");
        if fallback.is_file() {
            return Some(fallback);
        }
    }
    None
}

fn stamp_rc(out_dir: &Path, ico_name: &str, rc_name: &str, desc: &str, orig_file: &str) -> PathBuf {
    let manifest = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let assets = manifest.join("assets");
    let _ = fs::copy(assets.join(ico_name), out_dir.join(ico_name));

    let version = env::var("CARGO_PKG_VERSION").expect("CARGO_PKG_VERSION");
    let mut nums = version.split('.').map(|p| {
        p.chars()
            .take_while(|c| c.is_ascii_digit())
            .collect::<String>()
            .parse::<u32>()
            .unwrap_or(0)
    });
    let (maj, min, pat) = (
        nums.next().unwrap_or(1),
        nums.next().unwrap_or(0),
        nums.next().unwrap_or(0),
    );
    let src = fs::read_to_string(assets.join("framebeam.rc")).expect("read assets/framebeam.rc");
    let mut out = String::with_capacity(src.len() + 96);
    for line in src.lines() {
        let t = line.trim_start();
        if t.starts_with("FILEVERSION") {
            out.push_str(&format!("FILEVERSION {maj},{min},{pat},0"));
        } else if t.starts_with("PRODUCTVERSION") {
            out.push_str(&format!("PRODUCTVERSION {maj},{min},{pat},0"));
        } else if t.contains("VALUE \"FileVersion\"") {
            out.push_str(&format!("      VALUE \"FileVersion\", \"{version}\""));
        } else if t.contains("VALUE \"ProductVersion\"") {
            out.push_str(&format!("      VALUE \"ProductVersion\", \"{version}\""));
        } else if t.contains("VALUE \"FileDescription\"") {
            out.push_str(&format!("      VALUE \"FileDescription\", \"{desc}\""));
        } else if t.contains("VALUE \"OriginalFilename\"") {
            out.push_str(&format!("      VALUE \"OriginalFilename\", \"{orig_file}\""));
        } else if t.contains(" ICON ") {
            out.push_str(&format!("1 ICON \"{ico_name}\""));
        } else {
            out.push_str(line);
        }
        out.push('\n');
    }
    let dst = out_dir.join(rc_name);
    fs::write(&dst, out).expect("write stamped rc");
    dst
}
