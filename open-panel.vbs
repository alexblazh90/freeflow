' FreeFlow panel — ensures the local server is up, then opens the dashboard as a
' standalone app window (Chromium --app mode: no tabs, no address bar).
Set sh = CreateObject("WScript.Shell")
Set fso = CreateObject("Scripting.FileSystemObject")
root = fso.GetParentFolderName(WScript.ScriptFullName)

If Not ServerUp() Then
  Dim pyExe
  pyExe = PickPython()
  sh.Run "cmd /c cd /d """ & root & "\server"" && " & pyExe & _
         " -m uvicorn whisper_server:app --host 127.0.0.1 --port 8123 --log-level warning", 0, False
  Dim i
  For i = 1 To 40
    If ServerUp() Then Exit For
    WScript.Sleep 500
  Next
End If

Dim browser, profile, args
browser = FindBrowser()
profile = sh.ExpandEnvironmentStrings("%LOCALAPPDATA%") & "\FreeFlow\panel-profile"
args = " --app=http://127.0.0.1:8123/ --window-size=1040,760 --user-data-dir=""" & profile & _
       """ --no-first-run --no-default-browser-check"
sh.Run """" & browser & """" & args, 1, False   ' 1 = normal window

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

Function FindBrowser()
  Dim c, arr
  arr = Array( _
    sh.ExpandEnvironmentStrings("%ProgramFiles(x86)%") & "\Microsoft\Edge\Application\msedge.exe", _
    sh.ExpandEnvironmentStrings("%ProgramFiles%") & "\Microsoft\Edge\Application\msedge.exe", _
    sh.ExpandEnvironmentStrings("%ProgramFiles%") & "\Google\Chrome\Application\chrome.exe", _
    sh.ExpandEnvironmentStrings("%ProgramFiles(x86)%") & "\Google\Chrome\Application\chrome.exe")
  For Each c In arr
    If fso.FileExists(c) Then
      FindBrowser = c
      Exit Function
    End If
  Next
  FindBrowser = "msedge.exe"
End Function
