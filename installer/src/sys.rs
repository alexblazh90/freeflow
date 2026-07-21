// Thin wrappers over the Windows tools every install needs: run a console
// program without flashing a window, download, unzip, make shortcuts, touch the
// per-user registry. curl.exe and tar.exe ship with Windows 10 1803+, so the
// installer needs nothing preinstalled.
use std::io::{BufRead, BufReader};
use std::os::windows::process::CommandExt;
use std::path::Path;
use std::process::{Command, Stdio};
use std::sync::Arc;

const NO_WINDOW: u32 = 0x0800_0000; // CREATE_NO_WINDOW

pub type Log = Arc<dyn Fn(&str) + Send + Sync>;

/// Run a program, streaming both stdout and stderr into `log`. Errors carry the
/// last output lines so the UI can show something actionable.
pub fn run(exe: &str, args: &[&str], cwd: Option<&Path>, env: &[(&str, String)], log: &Log) -> Result<(), String> {
    let mut cmd = Command::new(exe);
    cmd.args(args)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW);
    if let Some(d) = cwd {
        cmd.current_dir(d);
    }
    for (k, v) in env {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().map_err(|e| format!("{exe}: {e}"))?;

    let tail = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let mut pumps = Vec::new();
    for (stream, is_err) in [
        (child.stdout.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), false),
        (child.stderr.take().map(|s| Box::new(s) as Box<dyn std::io::Read + Send>), true),
    ] {
        let Some(stream) = stream else { continue };
        let log = log.clone();
        let tail = tail.clone();
        pumps.push(std::thread::spawn(move || {
            for line in BufReader::new(stream).lines().map_while(Result::ok) {
                let line = line.trim_end().to_string();
                if line.is_empty() {
                    continue;
                }
                if is_err {
                    let mut t = tail.lock().unwrap();
                    t.push(line.clone());
                    if t.len() > 12 {
                        t.remove(0);
                    }
                }
                log(&line);
            }
        }));
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    for p in pumps {
        let _ = p.join();
    }
    if status.success() {
        return Ok(());
    }
    let tail = tail.lock().unwrap().join("; ");
    Err(format!("{exe} завершился с ошибкой ({}). {tail}", status.code().unwrap_or(-1)))
}

/// Run a program and return its stdout (used for one-liners like folder lookup).
pub fn capture(exe: &str, args: &[&str], log: &Log) -> Result<String, String> {
    let out = Command::new(exe)
        .args(args)
        .stdin(Stdio::null())
        .creation_flags(NO_WINDOW)
        .output()
        .map_err(|e| format!("{exe}: {e}"))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        log(&err);
        return Err(format!("{exe}: {err}"));
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

/// Download a file with the built-in curl (retries, follows redirects).
pub fn download(url: &str, dest: &Path, log: &Log) -> Result<(), String> {
    log(&format!("качаю {url}"));
    run(
        "curl.exe",
        &["-L", "--fail", "--retry", "3", "--retry-delay", "2", "-s", "-S", "-o", &dest.to_string_lossy(), url],
        None,
        &[],
        log,
    )
}

/// Extract a zip with the built-in bsdtar.
pub fn unzip(zip: &Path, dest: &Path, log: &Log) -> Result<(), String> {
    std::fs::create_dir_all(dest).map_err(|e| e.to_string())?;
    run("tar.exe", &["-xf", &zip.to_string_lossy(), "-C", &dest.to_string_lossy()], None, &[], log)
}

/// Create a .lnk via WScript.Shell — no COM plumbing, no extra crates.
pub fn shortcut(lnk: &Path, target: &str, args: &str, workdir: &str, icon: &str, log: &Log) -> Result<(), String> {
    let ps = format!(
        "$s=(New-Object -ComObject WScript.Shell).CreateShortcut('{}');$s.TargetPath='{}';$s.Arguments='{}';\
         $s.WorkingDirectory='{}';{}$s.Save()",
        lnk.to_string_lossy(),
        target,
        args.replace('\'', "''"),
        workdir,
        if icon.is_empty() { String::new() } else { format!("$s.IconLocation='{icon}';") },
    );
    run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", &ps], None, &[], log)
}

pub fn reg_set(key: &str, name: &str, value: &str, log: &Log) -> Result<(), String> {
    run("reg.exe", &["add", key, "/v", name, "/t", "REG_SZ", "/d", value, "/f"], None, &[], log)
}

pub fn reg_delete_key(key: &str, log: &Log) {
    let _ = run("reg.exe", &["delete", key, "/f"], None, &[], log);
}

/// Stop a running FreeFlow (app + local server) so files can be replaced.
pub fn stop_running(log: &Log) {
    let _ = run("taskkill.exe", &["/IM", "freeflow.exe", "/F"], None, &[], log);
    // The transcription server is a plain python.exe — find it by the port it holds.
    let ps = "try{Get-NetTCPConnection -LocalPort 8123 -State Listen -EA Stop|\
              ForEach-Object{Stop-Process -Id $_.OwningProcess -Force -EA SilentlyContinue}}catch{}";
    let _ = run("powershell.exe", &["-NoProfile", "-NonInteractive", "-Command", ps], None, &[], log);
}

pub fn base64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(data.len().div_ceil(3) * 4);
    for c in data.chunks(3) {
        let b = [c[0], *c.get(1).unwrap_or(&0), *c.get(2).unwrap_or(&0)];
        let n = ((b[0] as u32) << 16) | ((b[1] as u32) << 8) | b[2] as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 { T[(n >> 6) as usize & 63] as char } else { '=' });
        out.push(if c.len() > 2 { T[n as usize & 63] as char } else { '=' });
    }
    out
}
