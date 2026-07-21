' FreeFlow launcher — starts the local Whisper server (hidden) and FreeFlow,
' both with no visible window. Used for autostart and for the desktop shortcut.
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
root = fso.GetParentFolderName(WScript.ScriptFullName)

' 1) Local Whisper server — start only if it isn't already answering, so
' relaunching never spawns a duplicate server. Prefers the private python the
' installer puts in server\python, then a dev venv, then a system python.
pyExe = PickPython()
serverCmd = "cmd /c cd /d """ & root & "\server"" && " & pyExe & _
            " -m uvicorn whisper_server:app --host 127.0.0.1 --port 8123 --log-level warning"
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

Function PickPython()
  Dim c, arr
  arr = Array(root & "\server\python\python.exe", root & "\server\.venv\Scripts\python.exe")
  For Each c In arr
    If fso.FileExists(c) Then
      PickPython = """" & c & """"
      Exit Function
    End If
  Next
  PickPython = "python"
End Function

' 2) FreeFlow itself — installed layout first, then a dev build.
Dim exes, e
exes = Array(root & "\freeflow.exe", root & "\target\release\freeflow.exe", root & "\target\debug\freeflow.exe")
For Each e In exes
  If fso.FileExists(e) Then
    sh.Run """" & e & """", 0, False
    Exit For
  End If
Next
