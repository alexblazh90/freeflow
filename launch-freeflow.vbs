' FreeFlow launcher — starts the local Whisper server (hidden) and FreeFlow,
' both with no visible window. Used for autostart and for the desktop shortcut.
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
root = fso.GetParentFolderName(WScript.ScriptFullName)

' 1) Local Whisper server — start only if it isn't already answering, so
' relaunching never spawns a duplicate server.
serverCmd = "cmd /c cd /d """ & root & "\server"" && set FF_WHISPER_MODEL=turbo&& " & _
            "python -m uvicorn whisper_server:app --host 127.0.0.1 --port 8123 --log-level warning"
If Not ServerUp() Then sh.Run serverCmd, 0, False   ' 0 = hidden window

Function ServerUp()
  On Error Resume Next
  Dim http
  Set http = CreateObject("MSXML2.XMLHTTP")
  http.Open "GET", "http://127.0.0.1:8123/health", False
  http.Send
  ServerUp = (Err.Number = 0) And (http.Status = 200)
  On Error GoTo 0
End Function

' 2) FreeFlow itself (release build).
exe = root & "\target\release\freeflow.exe"
If fso.FileExists(exe) Then
  sh.Run """" & exe & """", 0, False
Else
  sh.Run """" & root & "\target\debug\freeflow.exe""", 0, False
End If
