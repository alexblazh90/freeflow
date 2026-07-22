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
import site
import tempfile

# --- keep model weights inside the install folder when the installer made one,
# so the whole app is one self-contained directory (dev checkouts use the
# default per-user cache) ---
_models = os.path.join(os.path.dirname(os.path.dirname(os.path.abspath(__file__))), "models")
if os.path.isdir(_models):
    os.environ.setdefault("HF_HOME", _models)

# --- make bundled NVIDIA CUDA DLLs discoverable (Windows GPU), then preload the
# ones ctranslate2 opens by bare name — newer cuBLAS/cuDNN wheels aren't resolved
# through the search path alone, so we load them into the process first. cuBLAS
# needs the CUDA runtime (cudart), so cover every nvidia/*/bin, not just two. ---
import ctypes  # noqa: E402
for _root in site.getsitepackages() + [site.getusersitepackages()]:
    for _p in glob.glob(os.path.join(_root, "nvidia", "*", "bin")):
        if os.path.isdir(_p):
            os.add_dll_directory(_p)
            os.environ["PATH"] = _p + os.pathsep + os.environ["PATH"]
for _dll in ("cudart64_12.dll", "cublasLt64_12.dll", "cublas64_12.dll"):
    try:
        ctypes.WinDLL(_dll)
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

print(f"[freeflow-whisper] loading '{MODEL_NAME}' on {DEVICE} ({COMPUTE_TYPE}) …", flush=True)
try:
    MODEL = WhisperModel(MODEL_NAME, device=DEVICE, compute_type=COMPUTE_TYPE)
    # Warm up so the first real dictation isn't slow.
    import numpy as np
    segs, _ = MODEL.transcribe(np.zeros(16000, dtype=np.float32), language="ru", beam_size=1)
    list(segs)
    STATUS["state"] = "ready"
    print("[freeflow-whisper] model ready", flush=True)
except Exception as e:  # noqa: BLE001
    # GPU path can fail on a machine without the NVIDIA runtime (or with a
    # broken driver) — fall back to the CPU instead of leaving FreeFlow dead.
    if DEVICE == "cuda":
        print(f"[freeflow-whisper] GPU failed ({e}) — falling back to CPU", flush=True)
        try:
            MODEL_NAME = os.environ.get("FF_WHISPER_MODEL", "").strip() or "small"
            DEVICE, COMPUTE_TYPE = "cpu", "int8"
            STATUS.update(model=MODEL_NAME, device=DEVICE)
            MODEL = WhisperModel(MODEL_NAME, device=DEVICE, compute_type=COMPUTE_TYPE)
            import numpy as np
            segs, _ = MODEL.transcribe(np.zeros(16000, dtype=np.float32), language="ru", beam_size=1)
            list(segs)
            STATUS["state"] = "ready"
            print("[freeflow-whisper] model ready (CPU)", flush=True)
        except Exception as e2:  # noqa: BLE001
            STATUS["state"] = "error"
            STATUS["error"] = str(e2)
            print(f"[freeflow-whisper] MODEL LOAD FAILED: {e2}", flush=True)
    else:
        STATUS["state"] = "error"
        STATUS["error"] = str(e)
        print(f"[freeflow-whisper] MODEL LOAD FAILED: {e}", flush=True)

app = FastAPI(title="FreeFlow Whisper")

# History + settings + dictionary dashboard at http://127.0.0.1:8123/
from dashboard import router as dashboard_router  # noqa: E402

app.include_router(dashboard_router)


@app.get("/health")
def health():
    return {"ok": STATUS["state"] == "ready", **STATUS}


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
        segments, _ = MODEL.transcribe(
            path,
            language=None if language in ("", "auto") else language,
            beam_size=1,
            vad_filter=True,  # Silero VAD trims silence, curbs hallucinations
        )
        text = "".join(s.text for s in segments).strip()
    finally:
        try:
            os.remove(path)
        except OSError:
            pass

    if response_format == "text":
        return PlainTextResponse(text)
    return JSONResponse({"text": text})
