// FreeFlow installer — one exe that carries the app, sets up a private Python,
// downloads the speech model and wires up shortcuts. Also acts as the
// uninstaller (--uninstall), which is what the Windows apps list calls.
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod steps;
mod sys;
mod ui;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

static BUSY: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Debug, PartialEq, Eq)]
struct Mode {
    dir: PathBuf,
    uninstall: bool,
    silent: bool,
    relaunch: bool,
}

fn parse_args_from(args: &[String], default_dir: PathBuf) -> Mode {
    let mut m = Mode { dir: default_dir, uninstall: false, silent: false, relaunch: false };
    let mut i = 0;
    while i < args.len() {
        match args[i].as_str() {
            "--uninstall" | "--uninstall-run" => m.uninstall = true,
            "--silent" => m.silent = true,
            "--relaunch" => m.relaunch = true,
            "--dir" => {
                if let Some(v) = args.get(i + 1) {
                    m.dir = PathBuf::from(v);
                    i += 1;
                }
            }
            _ => {}
        }
        i += 1;
    }
    m
}

fn parse_args() -> Mode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let m = parse_args_from(&args, steps::default_dir());
    // Uninstalling deletes the folder this exe lives in — run from a temp copy.
    if m.uninstall && !args.iter().any(|a| a == "--uninstall-run") {
        relaunch_from_temp(&m);
    }
    m
}

fn relaunch_from_temp(m: &Mode) -> ! {
    let tmp = std::env::temp_dir().join("freeflow-uninstall.exe");
    let me = std::env::current_exe().unwrap_or_default();
    let _ = std::fs::copy(&me, &tmp);
    let mut cmd = std::process::Command::new(&tmp);
    cmd.arg("--uninstall-run").arg("--dir").arg(&m.dir);
    if m.silent {
        cmd.arg("--silent");
    }
    let _ = cmd.spawn();
    std::process::exit(0);
}

// ── UI sinks ────────────────────────────────────────────────────────────────

struct WebUi;
impl steps::Ui for WebUi {
    fn step(&self, i: usize, state: &str, note: &str) {
        ui::eval(format!("ff.step({i},{},{})", js(state), js(note)));
    }
    fn log(&self, line: &str) {
        ui::eval(format!("ff.log({})", js(line)));
    }
}

struct ConsoleUi;
impl steps::Ui for ConsoleUi {
    fn step(&self, i: usize, state: &str, note: &str) {
        println!("[{state}] {} {note}", steps::STEPS.get(i).copied().unwrap_or(""));
    }
    fn log(&self, line: &str) {
        println!("    {line}");
    }
}

/// JSON-quote a string for embedding in a JS call.
fn js(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' | '\r' => out.push(' '),
            c if (c as u32) < 0x20 => out.push(' '),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

// ── flows ───────────────────────────────────────────────────────────────────

fn start_work(m: Mode) {
    if BUSY.swap(true, Ordering::SeqCst) {
        return;
    }
    std::thread::spawn(move || {
        let sink: Arc<dyn steps::Ui> = Arc::new(WebUi);
        let steps_list = if m.uninstall { &steps::UNINSTALL_STEPS[..] } else { &steps::STEPS[..] };
        let list = steps_list.iter().map(|s| js(s)).collect::<Vec<_>>().join(",");
        ui::eval(format!("ff.steps([{list}])"));

        let res = if m.uninstall {
            steps::uninstall(&m.dir, sink.clone())
        } else {
            steps::install(&m.dir, steps::detect_gpu(), sink.clone())
        };
        match res {
            Ok(()) => ui::eval(format!(
                "ff.done({{dir:{},uninstalled:{}}})",
                js(&m.dir.to_string_lossy()),
                m.uninstall
            )),
            Err(e) => {
                ui::eval(format!("ff.log({})", js(&e)));
                ui::eval(format!("ff.fail({})", js(&e)));
            }
        }
        BUSY.store(false, Ordering::SeqCst);
    });
}

fn launch_app(dir: &PathBuf) {
    let vbs = dir.join("launch-freeflow.vbs");
    if vbs.exists() {
        let _ = std::process::Command::new("wscript.exe").arg(vbs).spawn();
    }
}

fn run_silent(m: &Mode) -> i32 {
    let sink: Arc<dyn steps::Ui> = Arc::new(ConsoleUi);
    let res = if m.uninstall {
        steps::uninstall(&m.dir, sink)
    } else {
        steps::install(&m.dir, steps::detect_gpu(), sink)
    };
    match res {
        Ok(()) => {
            println!("OK {}", m.dir.display());
            if m.relaunch && !m.uninstall {
                launch_app(&m.dir);
            }
            0
        }
        Err(e) => {
            eprintln!("FAIL {e}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_args_supports_silent_relaunch_and_dir() {
        let args: Vec<String> = ["--silent", "--relaunch", "--dir", "C:\\FreeFlow"]
            .into_iter()
            .map(String::from)
            .collect();
        let m = parse_args_from(&args, PathBuf::from("default"));
        assert!(m.silent);
        assert!(m.relaunch);
        assert!(!m.uninstall);
        assert_eq!(m.dir, PathBuf::from("C:\\FreeFlow"));
    }
}

fn main() {
    let m = parse_args();
    if m.silent {
        std::process::exit(run_silent(&m));
    }

    let font = sys::base64(include_bytes!("../../assets/fonts/Manrope-VariableFont_wght.ttf"));
    let html = include_str!("ui.html").replace(
        "__FONT__",
        &format!("data:font/ttf;base64,{font}"),
    );

    let upgrade = steps::python_exe(&m.dir).exists();
    let gpu = steps::detect_gpu();
    let info = format!(
        "ff.init({{dir:{},gpu:{},download:{},upgrade:{},uninstall:{}}})",
        js(&m.dir.to_string_lossy()),
        gpu,
        js(if upgrade { "почти ничего — уже скачано" } else if gpu { "около 3 ГБ" } else { "около 600 МБ" }),
        upgrade && !m.uninstall,
        m.uninstall,
    );

    let title = if m.uninstall { "Удаление FreeFlow" } else { "Установка FreeFlow" };
    let handler = {
        let m = m.clone();
        Box::new(move |msg: &str| match msg {
            "ready" => ui::eval(info.clone()),
            "install" => start_work(m.clone()),
            "launch" => {
                launch_app(&m.dir);
                ui::close();
            }
            "minimize" => ui::minimize(),
            "cancel" => ui::close(),
            _ => {}
        })
    };

    if let Err(e) = ui::run(&html, title, handler) {
        // No WebView2 (rare — it ships with Edge): fall back to a silent install.
        eprintln!("окно не открылось: {e}");
        std::process::exit(run_silent(&m));
    }
}
