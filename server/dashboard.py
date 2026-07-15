"""FreeFlow dashboard: history + settings + dictionary in one local web page.

Mounted onto the same local server as Whisper, so http://127.0.0.1:8123/ opens
everything in one place — no config files by hand.
"""
import json
import os
import subprocess
import urllib.request
from pathlib import Path

from fastapi import APIRouter, Request
from fastapi.responses import HTMLResponse

APPDATA = os.environ.get("APPDATA", ".")
CFG_DIR = Path(APPDATA) / "freeflow"
CFG_PATH = CFG_DIR / "config.json"
HISTORY_PATH = CFG_DIR / "history.jsonl"
HTML_PATH = Path(__file__).parent / "dashboard.html"
ROOT = Path(__file__).resolve().parent.parent  # FreeFlow/

router = APIRouter()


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


@router.post("/api/history/delete")
async def api_history_delete(req: Request):
    body = await req.json()
    ts, clean = body.get("ts"), body.get("clean")
    kept, removed = [], False
    for e in read_history():
        if not removed and e.get("ts") == ts and e.get("clean") == clean:
            removed = True
            continue
        kept.append(json.dumps(e, ensure_ascii=False))
    HISTORY_PATH.write_text(("\n".join(kept) + "\n") if kept else "", encoding="utf-8")
    return {"ok": True, "removed": removed}


@router.post("/api/history/clear")
def api_history_clear():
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


@router.get("/api/ollama-models")
def api_ollama_models():
    try:
        with urllib.request.urlopen("http://127.0.0.1:11434/api/tags", timeout=3) as r:
            data = json.loads(r.read())
        return {"models": [m["name"] for m in data.get("models", [])]}
    except Exception:
        return {"models": []}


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
