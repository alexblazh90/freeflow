"""Local Whisper server for FreeFlow, powered by faster-whisper (CTranslate2).

Runs on the local GPU (or CPU) so transcription works offline, without a VPN or
a foreign card, and without sending audio anywhere. FreeFlow POSTs 16 kHz mono
WAV to /v1/audio/transcriptions and reads {"text": ...} back.

faster-whisper replaces openai-whisper+torch: a fraction of the install size and
faster inference. On Windows the bundled NVIDIA cuDNN/cuBLAS DLLs must be put on
the DLL search path before importing the model — done first, below.
"""
import glob
import os
import re
import site
import subprocess
import sys
import tempfile
import threading
import time

# --- keep model weights inside the install folder when the installer made one,
# so the whole app is one self-contained directory (dev checkouts use the
# default per-user cache) ---
_models = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "models")
if os.path.isdir(_models):
    os.environ.setdefault("HF_HOME", _models)

# --- make bundled NVIDIA CUDA DLLs discoverable (Windows GPU), then preload
# the ones ctranslate2 opens by bare name — newer cuBLAS/cuDNN wheels aren't
# resolved through the search path alone, so we load them into the process
# first (needs cudart too) to keep GPU transcription working ---
import ctypes as _ctypes  # noqa: E402
for _root in site.getsitepackages() + [site.getusersitepackages()]:
    for _p in glob.glob(os.path.join(_root, "nvidia", "*", "bin")):
        if os.path.isdir(_p):
            os.add_dll_directory(_p)
            os.environ["PATH"] = _p + os.pathsep + os.environ["PATH"]
for _dll in ("cudart64_12.dll", "cublasLt64_12.dll", "cublas64_12.dll"):
    try:
        _ctypes.WinDLL(_dll)
    except OSError:
        pass

import ctranslate2  # noqa: E402
from faster_whisper import WhisperModel  # noqa: E402
from fastapi import FastAPI, File, Form, UploadFile  # noqa: E402
from fastapi.responses import JSONResponse, PlainTextResponse  # noqa: E402


def pick_model() -> tuple[str, str]:
    """(model, device). FF_WHISPER_MODEL overrides; else auto by hardware:
    CUDA → large-v3-turbo, CPU-only → small. FF_FORCE_CPU (or the cpu.flag file
    the installer drops when it did not install the NVIDIA runtime) pins it to
    the CPU."""
    forced_cpu = bool(os.environ.get("FF_FORCE_CPU")) or os.path.exists(
        os.path.join(os.path.dirname(os.path.abspath(__file__)), "cpu.flag")
    )
    has_cuda = ctranslate2.get_cuda_device_count() > 0 and not forced_cpu
    device = "cuda" if has_cuda else "cpu"
    env = os.environ.get("FF_WHISPER_MODEL", "").strip()
    if env:
        return env, device
    return ("large-v3-turbo" if has_cuda else "small"), device


MODEL_NAME, DEVICE = pick_model()
COMPUTE_TYPE = "float16" if DEVICE == "cuda" else "int8"
STATUS = {"state": "loading", "model": MODEL_NAME, "device": DEVICE, "error": None}
MODEL = None
PORT = os.environ.get("FF_PORT", "8123")
LOG_PATH = os.path.join(
    os.environ.get("APPDATA", os.path.dirname(os.path.abspath(__file__))), "freeflow", "server.log"
)


def log(msg: str) -> None:
    print(f"[freeflow-whisper] {msg}", flush=True)
    try:
        os.makedirs(os.path.dirname(LOG_PATH), exist_ok=True)
        with open(LOG_PATH, "a", encoding="utf-8") as f:
            f.write(f"[{time.strftime('%Y-%m-%d %H:%M:%S')}] {msg}\n")
    except OSError:
        pass


def load_model(name: str, device: str, compute: str) -> WhisperModel:
    """Build the model and decode one second of silence, so a dead GPU context
    surfaces here rather than on the user's next dictation."""
    import numpy as np
    m = WhisperModel(name, device=device, compute_type=compute)
    segs, _ = m.transcribe(np.zeros(16000, dtype=np.float32), language="ru", beam_size=1)
    list(segs)
    return m


log(f"loading '{MODEL_NAME}' on {DEVICE} ({COMPUTE_TYPE}) …")
try:
    MODEL = load_model(MODEL_NAME, DEVICE, COMPUTE_TYPE)
    STATUS["state"] = "ready"
    log("model ready")
except Exception as e:  # noqa: BLE001
    # GPU path can fail on a machine without the NVIDIA runtime (or with a
    # broken driver) — fall back to the CPU instead of leaving FreeFlow dead.
    if DEVICE == "cuda":
        log(f"GPU failed ({e}) — falling back to CPU")
        try:
            MODEL_NAME = os.environ.get("FF_WHISPER_MODEL", "").strip() or "small"
            DEVICE, COMPUTE_TYPE = "cpu", "int8"
            STATUS.update(model=MODEL_NAME, device=DEVICE)
            MODEL = load_model(MODEL_NAME, DEVICE, COMPUTE_TYPE)
            STATUS["state"] = "ready"
            log("model ready (CPU)")
        except Exception as e2:  # noqa: BLE001
            STATUS.update(state="error", error=str(e2))
            log(f"MODEL LOAD FAILED: {e2}")
    else:
        STATUS.update(state="error", error=str(e))
        log(f"MODEL LOAD FAILED: {e}")

# --- hallucination guard ---
# Whisper picked these up from YouTube subtitles and emits them over music or
# room noise once speech has stopped — the "спасибо / субтитры сделал …" tail.
# Real dictation never looks like this, so such segments are dropped instead of
# being pasted into the user's text.
JUNK_ANYWHERE = (
    "субтитры сделал",
    "субтитры создал",
    "субтитры создавал",
    "субтитры подготовил",
    "редактор субтитров",
    "субтитры и перевод",
    "dimatorzok",
    "спасибо за просмотр",
    "подписывайтесь на канал",
    "ставьте лайк",
    "subtitles by",
    "thanks for watching",
    "amara org",
)
# Short polite tails — junk only when they are the whole result, or the trailing
# segment the model produced where it heard no speech.
JUNK_TAIL = (
    "спасибо",
    "спасибо большое",
    "спасибо за внимание",
    "продолжение следует",
    "музыка",
    "аплодисменты",
)


def normalize(text: str) -> str:
    return re.sub(r"[^a-zа-я0-9 ]+", " ", text.lower().replace("ё", "е")).strip()


def keep_real_speech(segments) -> list:
    """Drop hallucinated segments, keep everything the user actually said."""
    segs = list(segments)
    kept = []
    for i, s in enumerate(segs):
        norm = re.sub(r"\s+", " ", normalize(s.text))
        if not norm:
            continue
        tail = i == len(segs) - 1
        junk = any(j in norm for j in JUNK_ANYWHERE) or (
            norm in JUNK_TAIL and (len(segs) == 1 or (tail and s.no_speech_prob > 0.5))
        )
        if junk:
            print(f"[freeflow-whisper] dropped hallucination: {s.text.strip()!r}", flush=True)
            continue
        kept.append(s)
    return kept


app = FastAPI(title="FreeFlow Whisper")

# History + settings + dictionary dashboard at http://127.0.0.1:8123/
from dashboard import router as dashboard_router  # noqa: E402

app.include_router(dashboard_router)


@app.get("/health")
def health():
    return {"ok": STATUS["state"] == "ready", **STATUS}


# One decode at a time: dictations and the self-check share a single model.
MODEL_LOCK = threading.Lock()
RESTARTING = False


def reload_model() -> bool:
    """Rebuild the model in place; False when the hardware itself is gone."""
    global MODEL
    try:
        with MODEL_LOCK:
            MODEL = load_model(MODEL_NAME, DEVICE, COMPUTE_TYPE)
        log("model reloaded")
        return True
    except Exception as e:  # noqa: BLE001
        log(f"model reload failed: {e}")
        return False


def restart_process() -> None:
    """A CUDA context killed by a driver update or a suspend cannot be revived
    inside the process that owns it — hand the port to a fresh server and quit.
    The helper waits a few seconds so this process is gone (and the port free)
    before the new uvicorn binds it."""
    global RESTARTING
    if RESTARTING:
        return
    RESTARTING = True
    STATUS.update(state="restarting")
    log("restarting server process")
    cmd = (
        f'ping -n 6 127.0.0.1 >nul & "{sys.executable}" -m uvicorn whisper_server:app '
        f"--host 127.0.0.1 --port {PORT} --log-level warning"
    )
    # one command string, not a list: a list would escape the quotes cmd needs
    subprocess.Popen(
        f'cmd /c "{cmd}"',
        cwd=os.path.dirname(os.path.abspath(__file__)),
        creationflags=subprocess.DETACHED_PROCESS,  # survives our exit, no window
    )
    threading.Timer(1.5, lambda: os._exit(1)).start()  # let the pending reply flush


SELF_CHECK_EVERY_S = int(os.environ.get("FF_SELF_CHECK_S", "600"))


def self_check_loop() -> None:
    """Decode silence every few minutes. This server stays up for weeks, so a
    driver update or a suspend can break the GPU long before the next dictation —
    catch it here and restart while nobody is waiting on a result."""
    import numpy as np
    while True:
        time.sleep(SELF_CHECK_EVERY_S)
        if MODEL is None or STATUS["state"] != "ready":
            continue
        try:
            with MODEL_LOCK:
                segs, _ = MODEL.transcribe(
                    np.zeros(16000, dtype=np.float32), language="ru", beam_size=1
                )
                list(segs)
        except Exception as e:  # noqa: BLE001
            log(f"self-check failed: {e}")
            if not reload_model():
                restart_process()


threading.Thread(target=self_check_loop, daemon=True).start()


def run_transcribe(path: str, language: str) -> str:
    with MODEL_LOCK:
        segments, _ = MODEL.transcribe(
            path,
            language=None if language in ("", "auto") else language,
            beam_size=1,
            temperature=0,                     # no random retries → nothing invented
            condition_on_previous_text=False,  # don't let the model prime itself into loops
            vad_filter=True,                   # Silero VAD trims silence, curbs hallucinations
            vad_parameters={"min_silence_duration_ms": 400, "speech_pad_ms": 200},
        )
        return "".join(s.text for s in keep_real_speech(segments)).strip()


@app.post("/v1/audio/transcriptions")
async def transcribe(
    file: UploadFile = File(...),
    model: str = Form(None),          # accepted for OpenAI compatibility, ignored
    language: str = Form("ru"),
    response_format: str = Form("json"),
):
    if MODEL is None:
        return JSONResponse(
            {"error": STATUS["error"] or "model not loaded"}, status_code=503
        )
    data = await file.read()
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
        tmp.write(data)
        path = tmp.name
    try:
        try:
            text = run_transcribe(path, language)
        except Exception as e:  # noqa: BLE001
            # Either the GPU died under us or this one file is bad — a successful
            # reload tells the two apart.
            log(f"transcription failed: {e}")
            if not reload_model():
                restart_process()
                return JSONResponse(
                    {"error": "recognition backend lost, server restarting"}, status_code=503
                )
            try:
                text = run_transcribe(path, language)
            except Exception as e2:  # noqa: BLE001
                log(f"retry failed too: {e2}")
                return JSONResponse({"error": str(e2)}, status_code=500)
    finally:
        try:
            os.remove(path)
        except OSError:
            pass

    if response_format == "text":
        return PlainTextResponse(text)
    return JSONResponse({"text": text})
