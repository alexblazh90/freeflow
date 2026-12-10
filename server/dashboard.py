"""FreeFlow dashboard: history + settings + dictionary in one local web page.

Mounted onto the same local server as Whisper, so http://127.0.0.1:8123/ opens
everything in one place — no config files by hand.
"""
import asyncio
import json
import os
import subprocess
import urllib.request
import winsound
from pathlib import Path

from fastapi import APIRouter, Request
from fastapi.responses import FileResponse, HTMLResponse, Response

# Serializes all history-file writes (append/delete/clear) so the app's appends
# never race the panel's edits — the server is the single writer.
HISTORY_LOCK = asyncio.Lock()

APPDATA = os.environ.get("APPDATA", ".")
CFG_DIR = Path(APPDATA) / "freeflow"
CFG_PATH = CFG_DIR / "config.json"
HISTORY_PATH = CFG_DIR / "history.jsonl"
HTML_PATH = Path(__file__).parent / "dashboard.html"
ROOT = Path(__file__).resolve().parent.parent  # FreeFlow/
SOUNDS_DIR = ROOT / "assets" / "sounds"
FONTS_DIR = ROOT / "assets" / "fonts"

router = APIRouter()


def resolve_sound(pack: str, which: str) -> Path | None:
    """Mirror src/sound.rs resolution: chosen pack, then root, then notifv2 for error."""
    base = SOUNDS_DIR if pack in ("", "default") else SOUNDS_DIR / pack
    names = {"start": "dictation-start.wav", "stop": "dictation-stop.wav", "error": "error.wav"}
    fname = names.get(which)
    if not fname:
        return None
    cands = [base / fname, SOUNDS_DIR / fname]
    if which == "error":
        cands += [SOUNDS_DIR / "notifv2" / "error.wav", SOUNDS_DIR / "Notification.wav"]
    return next((c for c in cands if c.exists()), None)


def read_config() -> dict:
    try:
        return json.loads(CFG_PATH.read_text(encoding="utf-8"))
    except Exception:
        return {}


def write_config(cfg: dict) -> None:
    CFG_DIR.mkdir(parents=True, exist_ok=True)
    CFG_PATH.write_text(json.dumps(cfg, ensure_ascii=False, indent=2), encoding="utf-8")


def deep_merge(base: dict, patch: dict) -> dict:
    for k, v in patch.items():
        if isinstance(v, dict) and isinstance(base.get(k), dict):
            deep_merge(base[k], v)
        else:
            base[k] = v
    return base


def read_history() -> list:
    entries = []
    if HISTORY_PATH.exists():
        for line in HISTORY_PATH.read_text(encoding="utf-8").splitlines():
            line = line.strip()
            if not line:
                continue
            try:
                entries.append(json.loads(line))
            except Exception:
                pass
    return entries


@router.get("/", response_class=HTMLResponse)
def dashboard():
    return HTML_PATH.read_text(encoding="utf-8")


@router.get("/api/history")
def api_history():
    entries = read_history()
    words = sum(len((e.get("clean") or "").split()) for e in entries)
    entries.reverse()  # newest first
    return {"entries": entries, "count": len(entries), "words": words}


@router.post("/api/history/append")
async def api_history_append(req: Request):
    """Single append path for the Rust app, serialized against panel edits."""
    body = await req.json()
    entry = {
        "ts": body.get("ts") or "",
        "raw": body.get("raw", ""),
        "clean": body.get("clean", ""),
    }
    async with HISTORY_LOCK:
        CFG_DIR.mkdir(parents=True, exist_ok=True)
        with HISTORY_PATH.open("a", encoding="utf-8") as f:
            f.write(json.dumps(entry, ensure_ascii=False) + "\n")
    return {"ok": True}


@router.post("/api/history/delete")
async def api_history_delete(req: Request):
    body = await req.json()
    ts, clean = body.get("ts"), body.get("clean")
    async with HISTORY_LOCK:
        kept, removed = [], False
        for e in read_history():
            if not removed and e.get("ts") == ts and e.get("clean") == clean:
                removed = True
                continue
            kept.append(json.dumps(e, ensure_ascii=False))
        HISTORY_PATH.write_text(("\n".join(kept) + "\n") if kept else "", encoding="utf-8")
    return {"ok": True, "removed": removed}


@router.post("/api/history/clear")
async def api_history_clear():
    async with HISTORY_LOCK:
        if HISTORY_PATH.exists():
            HISTORY_PATH.write_text("", encoding="utf-8")
    return {"ok": True}


@router.get("/api/config")
def api_config_get():
    return read_config()


@router.put("/api/config")
async def api_config_put(req: Request):
    patch = await req.json()
    cfg = read_config()
    deep_merge(cfg, patch)
    write_config(cfg)
    return {"ok": True}


@router.get("/api/sound-packs")
def api_sound_packs():
    packs = ["default"]
    if SOUNDS_DIR.exists():
        packs += sorted(d.name for d in SOUNDS_DIR.iterdir() if d.is_dir())
    return {"packs": packs}


@router.post("/api/test-sound")
async def api_test_sound(req: Request):
    body = await req.json()
    path = resolve_sound(body.get("pack", "default"), body.get("which", "start"))
    if not path:
        return {"ok": False}
    winsound.PlaySound(str(path), winsound.SND_FILENAME | winsound.SND_ASYNC)
    return {"ok": True}


@router.get("/assets/fonts/{name}")
def api_font(name: str):
    p = FONTS_DIR / name
    if p.suffix == ".ttf" and p.exists():
        return FileResponse(p, media_type="font/ttf")
    return Response(status_code=404)


@router.get("/api/ollama-models")
def api_ollama_models():
    try:
        with urllib.request.urlopen("http://127.0.0.1:11434/api/tags", timeout=3) as r:
            data = json.loads(r.read())
        return {"models": [m["name"] for m in data.get("models", [])]}
    except Exception:
        return {"models": []}


STARTUP_DIR = Path(APPDATA) / "Microsoft" / "Windows" / "Start Menu" / "Programs" / "Startup"
STARTUP_LNK = STARTUP_DIR / "FreeFlow.lnk"


@router.get("/api/autostart")
def api_autostart_get():
    return {"enabled": STARTUP_LNK.exists()}


@router.post("/api/autostart")
async def api_autostart_set(req: Request):
    """Toggle the Startup-folder shortcut so FreeFlow launches at login."""
    body = await req.json()
    enable = bool(body.get("enabled"))
    if enable:
        if not STARTUP_LNK.exists():
            launcher = ROOT / "launch-freeflow.vbs"
            ps = (
                "$w=New-Object -ComObject WScript.Shell;"
                f"$s=$w.CreateShortcut('{STARTUP_LNK}');"
                "$s.TargetPath='wscript.exe';"
                f"$s.Arguments='\"{launcher}\"';"
                f"$s.WorkingDirectory='{ROOT}';"
                "$s.Save()"
            )
            subprocess.run(["powershell", "-NoProfile", "-Command", ps], capture_output=True)
    else:
        try:
            STARTUP_LNK.unlink(missing_ok=True)
        except Exception:
            pass
    return {"ok": True, "enabled": STARTUP_LNK.exists()}


@router.post("/api/restart")
def api_restart():
    try:
        subprocess.run(["taskkill", "/IM", "freeflow.exe", "/F"], capture_output=True)
    except Exception:
        pass
    try:
        subprocess.Popen(["wscript", str(ROOT / "launch-freeflow.vbs")])
    except Exception as e:  # noqa: BLE001
        return {"ok": False, "error": str(e)}
    return {"ok": True}


def _app_version() -> str:
    cargo = ROOT / "Cargo.toml"
    if cargo.exists():
        for line in cargo.read_text(encoding="utf-8", errors="ignore").splitlines():
            s = line.strip()
            if s.startswith("version") and "=" in s:
                return s.split("=", 1)[1].strip().strip('"').strip("'")
    return "1.1.0"


def _trigger_freeflow(flag: str) -> dict:
    exe = ROOT / "freeflow.exe"
    if not exe.exists():
        return {"ok": False, "error": "freeflow.exe не найден"}
    try:
        subprocess.Popen([str(exe), flag])
        return {"ok": True}
    except Exception as e:  # noqa: BLE001
        return {"ok": False, "error": str(e)}


@router.get("/api/update")
def api_update_get():
    state_path = CFG_DIR / "update_state.json"
    if state_path.exists():
        try:
            data = json.loads(state_path.read_text(encoding="utf-8"))
            if isinstance(data, dict) and "status" in data:
                return data
        except Exception:
            pass
    return {
        "current_version": _app_version(),
        "status": "idle",
        "available_version": None,
        "download_url": None,
        "error": None,
        "checked_at": None,
    }


@router.post("/api/update/check")
def api_update_check():
    return _trigger_freeflow("--update-check")


@router.post("/api/update/install")
def api_update_install():
    return _trigger_freeflow("--update-install")
