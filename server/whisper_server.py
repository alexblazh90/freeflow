"""Local OpenAI-compatible Whisper server for FreeFlow.

Runs Whisper on the local GPU so transcription works from Russia without a VPN,
without a foreign card, and without sending audio to anyone. FreeFlow points its
ASR base_url at http://127.0.0.1:<port>/v1 and the same client code works.
"""
import os
import tempfile

import torch
import whisper
from fastapi import FastAPI, File, Form, UploadFile
from fastapi.responses import JSONResponse, PlainTextResponse

MODEL_NAME = os.environ.get("FF_WHISPER_MODEL", "turbo")
DEVICE = "cuda" if torch.cuda.is_available() else "cpu"

print(f"[freeflow-whisper] loading model '{MODEL_NAME}' on {DEVICE} ...", flush=True)
MODEL = whisper.load_model(MODEL_NAME, device=DEVICE)

# Warm up CUDA/cuDNN so the FIRST real dictation isn't slow.
try:
    import numpy as np
    MODEL.transcribe(np.zeros(16000, dtype=np.float32), fp16=(DEVICE == "cuda"))
    print("[freeflow-whisper] warmup done", flush=True)
except Exception as e:  # noqa: BLE001
    print(f"[freeflow-whisper] warmup skipped: {e}", flush=True)

print("[freeflow-whisper] model ready", flush=True)

app = FastAPI(title="FreeFlow Whisper")

# History + settings + dictionary dashboard at http://127.0.0.1:8123/
from dashboard import router as dashboard_router  # noqa: E402

app.include_router(dashboard_router)


@app.get("/health")
def health():
    return {"ok": True, "model": MODEL_NAME, "device": DEVICE}


@app.post("/v1/audio/transcriptions")
async def transcribe(
    file: UploadFile = File(...),
    model: str = Form(None),          # accepted for OpenAI compatibility, ignored
    language: str = Form("ru"),
    response_format: str = Form("json"),
):
    data = await file.read()
    with tempfile.NamedTemporaryFile(suffix=".wav", delete=False) as tmp:
        tmp.write(data)
        path = tmp.name
    try:
        result = MODEL.transcribe(
            path,
            language=None if language in ("", "auto") else language,
            fp16=(DEVICE == "cuda"),
        )
        text = (result.get("text") or "").strip()
    finally:
        try:
            os.remove(path)
        except OSError:
            pass

    if response_format == "text":
        return PlainTextResponse(text)
    return JSONResponse({"text": text})
