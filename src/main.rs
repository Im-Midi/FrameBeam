#![cfg_attr(not(test), windows_subsystem = "windows")]

use std::path::PathBuf;

use framebeam::{assoc, ui};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut target: Option<String> = None;
    let mut start_sec: Option<f64> = None;
    let mut i = 0usize;
    while i < args.len() {
        match args[i].as_str() {
            "--smoke" => {
                println!("FrameBeam Player OK");
                return;
            }
            "--register-default" => {
                if let Ok(exe) = std::env::current_exe() {
                    if let Err(e) = assoc::register(&exe, None, None) {
                        eprintln!("{e}");
                        std::process::exit(1);
                    }
                }
                return;
            }
            "--unregister-default" => {
                assoc::unregister(None);
                return;
            }
            "--qa-render" => {
                let media = args.get(i + 1).cloned().unwrap_or_default();
                let out_dir = args.get(i + 2).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
                let force_ff = args.iter().any(|a| a == "--ffmpeg");
                match ui::window::run_qa_render(&media, &out_dir, force_ff) {
                    Ok(json) => {
                        println!("{json}");
                        return;
                    }
                    Err(e) => {
                        eprintln!("QA render error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--qa-play" => {
                let media = args.get(i + 1).cloned().unwrap_or_default();
                let secs = args
                    .get(i + 2)
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(2.4);
                let force_ff = args.iter().any(|a| a == "--ffmpeg");
                match ui::window::run_qa_play(&media, secs, force_ff) {
                    Ok(json) => {
                        println!("{json}");
                        return;
                    }
                    Err(e) => {
                        eprintln!("QA play error: {e}");
                        std::process::exit(1);
                    }
                }
            }
            "--play" => {
                if let Some(p) = args.get(i + 1) {
                    target = Some(p.clone());
                    i += 1;
                }
            }
            "--start" => {
                if let Some(s) = args.get(i + 1) {
                    start_sec = s.parse::<f64>().ok();
                    i += 1;
                }
            }
            other if !other.starts_with('-') && target.is_none() => {
                target = Some(other.to_owned());
            }
            _ => {}
        }
        i += 1;
    }

    ui::window::run_gui(target, start_sec);
}
