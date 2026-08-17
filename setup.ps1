# FreeFlow — one-shot setup for a new Windows machine.
# Creates the Python venv, installs the transcription server, downloads the model,
# builds (or uses the shipped) exe, and adds desktop + autostart shortcuts.
#
# Run:  powershell -ExecutionPolicy Bypass -File setup.ps1
$ErrorActionPreference = "Stop"
$root = $PSScriptRoot
Write-Host "FreeFlow setup — $root" -ForegroundColor Cyan

# 1) Python
$py = (Get-Command python -ErrorAction SilentlyContinue).Source
if (-not $py) { Write-Host "Python 3.10+ не найден. Установи с python.org и повтори." -ForegroundColor Red; exit 1 }
$ver = & python -c "import sys;print('%d.%d'%sys.version_info[:2])"
Write-Host "Python $ver"

# 2) venv + deps
$venv = Join-Path $root "server\.venv"
if (-not (Test-Path $venv)) { Write-Host "Создаю venv…"; & python -m venv $venv }
$vpy = Join-Path $venv "Scripts\python.exe"
Write-Host "Ставлю зависимости (faster-whisper, fastapi…)…"
& $vpy -m pip install --quiet --upgrade pip
& $vpy -m pip install --quiet -r (Join-Path $root "server\requirements.txt")

# 3) download + warm the model (auto-picks large-v3-turbo on GPU, small on CPU)
Write-Host "Скачиваю и прогреваю модель (в первый раз это долго)…" -ForegroundColor Yellow
$warm = Join-Path $root "server\_warm.py"
@'
import glob, os, site, ctypes, ctranslate2
for r in site.getsitepackages()+[site.getusersitepackages()]:
    for p in glob.glob(os.path.join(r,"nvidia","*","bin")):
        if os.path.isdir(p): os.add_dll_directory(p)
for _dll in ("cudart64_12.dll","cublasLt64_12.dll","cublas64_12.dll"):
    try: ctypes.WinDLL(_dll)
    except OSError: pass
from faster_whisper import WhisperModel
has=ctranslate2.get_cuda_device_count()>0
name=os.environ.get("FF_WHISPER_MODEL") or ("large-v3-turbo" if has else "small")
dev="cuda" if has else "cpu"; ct="float16" if has else "int8"
print(f"  модель {name} на {dev}")
m=WhisperModel(name,device=dev,compute_type=ct)
import numpy as np; seg,_=m.transcribe(np.zeros(16000,dtype=np.float32),language="ru",beam_size=1); list(seg)
print("  готово")
'@ | Set-Content -Path $warm -Encoding UTF8
& $vpy $warm
Remove-Item $warm -ErrorAction SilentlyContinue

# 4) exe: build with cargo if available, else use the shipped dist copy
$exe = Join-Path $root "target\release\freeflow.exe"
if (Get-Command cargo -ErrorAction SilentlyContinue) {
    Write-Host "Собираю freeflow.exe (cargo)…"
    Push-Location $root; & cargo build --release; Pop-Location
} elseif (Test-Path (Join-Path $root "dist\freeflow.exe")) {
    $exe = Join-Path $root "dist\freeflow.exe"
    Write-Host "Rust не найден — использую готовый dist\freeflow.exe"
} else {
    Write-Host "Нет ни cargo, ни dist\freeflow.exe — собери на машине с Rust." -ForegroundColor Red; exit 1
}

# 5) shortcuts: desktop + autostart
$sh = New-Object -ComObject WScript.Shell
$launch = Join-Path $root "launch-freeflow.vbs"
function Make-Shortcut($path, $target, $arg) {
    $lnk = $sh.CreateShortcut($path); $lnk.TargetPath = $target; $lnk.Arguments = $arg
    $lnk.WorkingDirectory = $root; $lnk.Save()
}
$desktop = [Environment]::GetFolderPath("Desktop")
$startup = [Environment]::GetFolderPath("Startup")
Make-Shortcut (Join-Path $desktop "FreeFlow.lnk") "wscript.exe" "`"$launch`""
Make-Shortcut (Join-Path $startup "FreeFlow.lnk") "wscript.exe" "`"$launch`""
Make-Shortcut (Join-Path $desktop "FreeFlow — панель.lnk") "wscript.exe" "`"$(Join-Path $root 'open-panel.vbs')`""

Write-Host "`nГотово. FreeFlow запустится сам при входе в Windows, или ярлыком с рабочего стола." -ForegroundColor Green
Write-Host "Причёсыватель текста (по желанию): установи Ollama и модель qwen2.5." -ForegroundColor Gray
& wscript.exe $launch
