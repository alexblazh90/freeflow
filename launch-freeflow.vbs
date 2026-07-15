' FreeFlow launcher — starts the local Whisper server (hidden) and FreeFlow,
' both with no visible window. Used for autostart and for the desktop shortcut.
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
root = fso.GetParentFolderName(WScript.ScriptFullName)

' 1) Local Whisper server (only if not already up on port 8123).
serverCmd = "cmd /c cd /d """ & root & "\server"" && set FF_WHISPER_MODEL=large-v3&& " & _
            "python -m uvicorn whisper_server:app --host 127.0.0.1 --port 8123 --log-level warning"
sh.Run serverCmd, 0, False   ' 0 = hidden window

' 2) FreeFlow itself (release build).
exe = root & "\target\release\freeflow.exe"
If fso.FileExists(exe) Then
  sh.Run """" & exe & """", 0, False
Else
  sh.Run """" & root & "\target\debug\freeflow.exe""", 0, False
End If
