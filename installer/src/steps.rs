// The install itself: unpack the bundled app, put a private Python next to it,
// install the transcription engine, fetch the model, wire up shortcuts.
// Everything lands in one folder and in HKCU — no admin rights, no system Python.
use std::path::{Path, PathBuf};

use crate::sys::{self, Log};

/// Embedded copy of the app (built by build-installer.ps1).
pub const PAYLOAD: &[u8] = include_bytes!(concat!(env!("CARGO_MANIFEST_DIR"), "/payload.zip"));

const PY_VER: &str = "3.12.10";
const GET_PIP: &str = "https://bootstrap.pypa.io/get-pip.py";
const UNINSTALL_KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Uninstall\FreeFlow";
pub const VERSION: &str = env!("CARGO_PKG_VERSION");

pub const STEPS: [&str; 5] = [
    "Распаковываю приложение",
    "Ставлю Python",
    "Ставлю распознавалку",
    "Скачиваю языковую модель",
    "Создаю ярлыки",
];

/// UI sink — implemented by the WebView window (and by the console fallback).
pub trait Ui: Send + Sync {
    fn step(&self, i: usize, state: &str, note: &str);
    fn log(&self, line: &str);
}

pub fn default_dir() -> PathBuf {
    let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into());
    PathBuf::from(base).join("FreeFlow")
}

/// NVIDIA present? nvidia-smi ships with every driver.
pub fn detect_gpu() -> bool {
    if std::env::var("FF_FORCE_CPU").is_ok() {
        return false;
    }
    let quiet: Log = std::sync::Arc::new(|_: &str| {});
    sys::run("nvidia-smi.exe", &["-L"], None, &[], &quiet).is_ok()
}

pub fn python_exe(dir: &Path) -> PathBuf {
    dir.join("server").join("python").join("python.exe")
}

fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("freeflow-setup")
}

pub fn install(dir: &Path, gpu: bool, ui: std::sync::Arc<dyn Ui>) -> Result<(), String> {
    let log: Log = {
        let ui = ui.clone();
        std::sync::Arc::new(move |l: &str| ui.log(l))
    };
    let tmp = temp_dir();
    std::fs::create_dir_all(&tmp).map_err(|e| e.to_string())?;

    let run_step = |i: usize, note: &str| ui.step(i, "run", note);

    // 1) unpack the app
    run_step(0, "");
    sys::stop_running(&log);
    // Give Windows a moment to release file handles on freeflow.exe before unzipping.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let zip = tmp.join("payload.zip");
    std::fs::write(&zip, PAYLOAD).map_err(|e| format!("не могу записать во временную папку: {e}"))?;
    std::fs::create_dir_all(dir).map_err(|e| format!("не могу создать {}: {e}", dir.display()))?;
    sys::unzip(&zip, dir, &log)?;
    let _ = std::fs::remove_file(&zip);
    ui.step(0, "done", "");

    // 2) private Python
    let py = python_exe(dir);
    let quiet: Log = std::sync::Arc::new(|_: &str| {});
    let py_ok = py.exists() && sys::run(&py.to_string_lossy(), &["-c", "import pip"], None, &[], &quiet).is_ok();
    if py_ok {
        ui.step(1, "done", "уже стоит");
    } else {
        run_step(1, "скачиваю");
        let pyzip = tmp.join("python-embed.zip");
        sys::download(
            &format!("https://www.python.org/ftp/python/{PY_VER}/python-{PY_VER}-embed-amd64.zip"),
            &pyzip,
            &log,
        )?;
        let pydir = dir.join("server").join("python");
        sys::unzip(&pyzip, &pydir, &log)?;
        let _ = std::fs::remove_file(&pyzip);
        enable_site_packages(&pydir)?;
        run_step(1, "настраиваю");
        let getpip = tmp.join("get-pip.py");
        sys::download(GET_PIP, &getpip, &log)?;
        sys::run(
            &py.to_string_lossy(),
            &[&getpip.to_string_lossy(), "--no-warn-script-location", "-q"],
            None,
            &[],
            &log,
        )?;
        let _ = std::fs::remove_file(&getpip);
        ui.step(1, "done", "");
    }

    // 3) transcription engine (+ NVIDIA runtime only where it helps)
    run_step(2, "");
    let reqs = dir.join("server").join("requirements.txt");
    let text = std::fs::read_to_string(&reqs).map_err(|e| format!("{}: {e}", reqs.display()))?;
    let base: String = text
        .lines()
        .filter(|l| !l.trim_start().to_lowercase().starts_with("nvidia-"))
        .collect::<Vec<_>>()
        .join("\n");
    let active_path = dir.join("server").join("requirements.active.txt");
    std::fs::write(&active_path, base).map_err(|e| e.to_string())?;
    sys::run(
        &py.to_string_lossy(),
        &[
            "-m", "pip", "install", "--no-warn-script-location", "--disable-pip-version-check",
            "-r", &active_path.to_string_lossy(),
        ],
        None,
        &[],
        &log,
    )?;

    // Ask the engine itself whether CUDA is usable — the same check the server
    // makes at startup — so the NVIDIA runtime is installed exactly when needed.
    let cuda = gpu && cuda_available(&py);
    if cuda {
        ui.step(2, "run", "добавляю поддержку видеокарты");
        let nvidia: Vec<&str> = text
            .lines()
            .map(str::trim)
            .filter(|l| l.to_lowercase().starts_with("nvidia-"))
            .collect();
        if !nvidia.is_empty() {
            let mut args = vec![
                "-m", "pip", "install", "--no-warn-script-location", "--disable-pip-version-check",
            ];
            args.extend(nvidia);
            sys::run(&py.to_string_lossy(), &args, None, &[], &log)?;
        }
    }
    // Tell the server which device this install is set up for.
    let cpu_flag = dir.join("server").join("cpu.flag");
    if cuda {
        let _ = std::fs::remove_file(&cpu_flag);
    } else {
        std::fs::write(&cpu_flag, "installed without NVIDIA runtime\n").map_err(|e| e.to_string())?;
    }
    ui.step(2, "done", if cuda { "видеокарта" } else { "процессор" });

    // 4) model — cached inside the install folder so the whole thing is portable
    let model = std::env::var("FF_WHISPER_MODEL").unwrap_or_default();
    let label = if !model.is_empty() {
        model.clone()
    } else if cuda {
        "large-v3-turbo".into()
    } else {
        "small".into()
    };
    run_step(3, &format!("{label} — это долго"));
    let warm = dir.join("server").join("_warm.py");
    std::fs::write(&warm, WARM_PY).map_err(|e| e.to_string())?;
    let models_dir = dir.join("models");
    let mut env: Vec<(&str, String)> = vec![("HF_HOME", models_dir.to_string_lossy().into())];
    if !model.is_empty() {
        env.push(("FF_WHISPER_MODEL", model));
    }
    if !cuda {
        env.push(("FF_FORCE_CPU", "1".into()));
    }
    let res = sys::run(&py.to_string_lossy(), &[&warm.to_string_lossy()], Some(&dir.join("server")), &env, &log);
    let _ = std::fs::remove_file(&warm);
    res?;
    ui.step(3, "done", "");

    // 5) shortcuts, autostart, uninstall entry
    run_step(4, "");
    shortcuts(dir, &log)?;
    register_uninstall(dir, &log)?;
    ui.step(4, "done", "");
    let _ = std::fs::remove_dir_all(&tmp);
    Ok(())
}

/// Does the installed engine actually see a CUDA device? Same call the server
/// makes, so installer and server never disagree about GPU vs CPU.
fn cuda_available(py: &Path) -> bool {
    let quiet: Log = std::sync::Arc::new(|_: &str| {});
    sys::capture(
        &py.to_string_lossy(),
        &["-c", "import ctranslate2;print(ctranslate2.get_cuda_device_count())"],
        &quiet,
    )
    .map(|out| out.trim().parse::<i32>().unwrap_or(0) > 0)
    .unwrap_or(false)
}

/// Embedded Python ships with imports locked down; open it up so pip works.
fn enable_site_packages(pydir: &Path) -> Result<(), String> {
    let pth = std::fs::read_dir(pydir)
        .map_err(|e| e.to_string())?
        .filter_map(Result::ok)
        .map(|e| e.path())
        .find(|p| p.extension().is_some_and(|x| x == "_pth"))
        .ok_or("не нашёл ._pth в дистрибутиве Python")?;
    let text = std::fs::read_to_string(&pth).map_err(|e| e.to_string())?;
    let mut out = text.replace("#import site", "import site");
    if !out.contains("site-packages") {
        out.push_str("\nLib\\site-packages\n");
    }
    std::fs::write(&pth, out).map_err(|e| e.to_string())
}

fn shell_folder(name: &str, log: &Log) -> Result<PathBuf, String> {
    let out = sys::capture(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &format!("[Environment]::GetFolderPath('{name}')")],
        log,
    )?;
    let p = out.trim();
    if p.is_empty() {
        return Err(format!("не нашёл папку {name}"));
    }
    Ok(PathBuf::from(p))
}

fn shortcuts(dir: &Path, log: &Log) -> Result<(), String> {
    let desktop = shell_folder("Desktop", log)?;
    let startup = shell_folder("Startup", log)?;
    let root = dir.to_string_lossy().to_string();
    let launch = dir.join("launch-freeflow.vbs").to_string_lossy().to_string();
    let panel = dir.join("open-panel.vbs").to_string_lossy().to_string();
    let icon = dir.join("freeflow.exe").to_string_lossy().to_string();

    sys::shortcut(&desktop.join("FreeFlow.lnk"), "wscript.exe", &format!("\"{launch}\""), &root, &icon, log)?;
    sys::shortcut(&startup.join("FreeFlow.lnk"), "wscript.exe", &format!("\"{launch}\""), &root, &icon, log)?;
    sys::shortcut(&desktop.join("FreeFlow — панель.lnk"), "wscript.exe", &format!("\"{panel}\""), &root, &icon, log)?;
    Ok(())
}

fn register_uninstall(dir: &Path, log: &Log) -> Result<(), String> {
    // Keep a copy of this installer inside the folder — it doubles as the uninstaller.
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let dest = dir.join("uninstall.exe");
    if me != dest {
        std::fs::copy(&me, &dest).map_err(|e| format!("не могу положить деинсталлятор: {e}"))?;
    }
    let root = dir.to_string_lossy().to_string();
    sys::reg_set(UNINSTALL_KEY, "DisplayName", "FreeFlow — надиктовка голосом", log)?;
    sys::reg_set(UNINSTALL_KEY, "DisplayVersion", VERSION, log)?;
    sys::reg_set(UNINSTALL_KEY, "Publisher", "FreeFlow", log)?;
    sys::reg_set(UNINSTALL_KEY, "InstallLocation", &root, log)?;
    sys::reg_set(UNINSTALL_KEY, "DisplayIcon", &dir.join("freeflow.exe").to_string_lossy(), log)?;
    sys::reg_set(UNINSTALL_KEY, "UninstallString", &format!("\"{}\" --uninstall", dest.to_string_lossy()), log)?;
    Ok(())
}

/// Remove app + engine. Settings and history in %APPDATA%\freeflow stay.
pub fn uninstall(dir: &Path, ui: std::sync::Arc<dyn Ui>) -> Result<(), String> {
    let log: Log = {
        let ui = ui.clone();
        std::sync::Arc::new(move |l: &str| ui.log(l))
    };
    ui.step(0, "run", "");
    sys::stop_running(&log);
    ui.step(0, "done", "");

    ui.step(1, "run", "");
    if let Ok(desktop) = shell_folder("Desktop", &log) {
        let _ = std::fs::remove_file(desktop.join("FreeFlow.lnk"));
        let _ = std::fs::remove_file(desktop.join("FreeFlow — панель.lnk"));
    }
    if let Ok(startup) = shell_folder("Startup", &log) {
        let _ = std::fs::remove_file(startup.join("FreeFlow.lnk"));
    }
    sys::reg_delete_key(UNINSTALL_KEY, &log);
    ui.step(1, "done", "");

    ui.step(2, "run", "");
    // Retry: the app may still be releasing file handles.
    let mut last = String::new();
    for attempt in 0..5 {
        match std::fs::remove_dir_all(dir) {
            Ok(()) => {
                ui.step(2, "done", "");
                return Ok(());
            }
            Err(e) => {
                last = e.to_string();
                log(&format!("попытка {}: {last}", attempt + 1));
                std::thread::sleep(std::time::Duration::from_millis(700));
            }
        }
    }
    if dir.exists() {
        Err(format!("не удалось удалить папку: {last}"))
    } else {
        ui.step(2, "done", "");
        Ok(())
    }
}

pub const UNINSTALL_STEPS: [&str; 3] = ["Останавливаю FreeFlow", "Убираю ярлыки", "Удаляю файлы"];

const WARM_PY: &str = r#"# Downloads and warms the model the server will use.
import glob, os, site, ctypes, ctranslate2
for r in site.getsitepackages() + [site.getusersitepackages()]:
    for p in glob.glob(os.path.join(r, "nvidia", "*", "bin")):
        if os.path.isdir(p):
            os.add_dll_directory(p)
# Preload the CUDA libs — newer cuBLAS/cuDNN aren't found by bare name via the
# search path alone, and cuBLAS needs the CUDA runtime (cudart) alongside it.
for _dll in ("cudart64_12.dll", "cublasLt64_12.dll", "cublas64_12.dll"):
    try:
        ctypes.WinDLL(_dll)
    except OSError:
        pass
from faster_whisper import WhisperModel
has = ctranslate2.get_cuda_device_count() > 0 and not os.environ.get("FF_FORCE_CPU")
name = os.environ.get("FF_WHISPER_MODEL") or ("large-v3-turbo" if has else "small")
dev = "cuda" if has else "cpu"
ct = "float16" if has else "int8"
print(f"model {name} on {dev}", flush=True)
m = WhisperModel(name, device=dev, compute_type=ct)
import numpy as np
segs, _ = m.transcribe(np.zeros(16000, dtype=np.float32), language="ru", beam_size=1)
list(segs)
print("model ready", flush=True)
"#;
