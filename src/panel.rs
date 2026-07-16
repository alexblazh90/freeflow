// Native settings window: a normal resizable app window (title bar, taskbar
// entry) that hosts the dashboard via WebView2 — no browser, no Edge chrome.
// Lives on the main thread's message loop, created lazily on first open and
// hidden (not destroyed) on close so reopening is instant.
use std::cell::RefCell;
use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
};
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{E_POINTER, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, GetClientRect, LoadCursorW, RegisterClassW, SetForegroundWindow,
    ShowWindow, SystemParametersInfoW, CW_USEDEFAULT, IDC_ARROW, SPI_GETWORKAREA,
    SW_HIDE, SW_RESTORE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_CLOSE, WM_SIZE,
    WNDCLASSW, WS_OVERLAPPEDWINDOW,
};

const URL: PCWSTR = w!("http://127.0.0.1:8123/");

struct Panel {
    hwnd: HWND,
    controller: ICoreWebView2Controller,
    _webview: ICoreWebView2,
}

thread_local! {
    static PANEL: RefCell<Option<Panel>> = const { RefCell::new(None) };
    static REGISTERED: RefCell<bool> = const { RefCell::new(false) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Open (or focus) the settings window. Ensures the local server is up first so
/// the page has data to load. Runs on the main/UI thread.
pub fn open() {
    // Kick the server if it's not answering (non-blocking).
    let cfg = crate::config::load();
    std::thread::spawn(move || {
        crate::whisper::ensure_running(&cfg);
    });

    let already = PANEL.with(|c| c.borrow().is_some());
    if already {
        PANEL.with(|c| {
            if let Some(p) = c.borrow().as_ref() {
                unsafe {
                    let _ = ShowWindow(p.hwnd, SW_RESTORE);
                    let _ = SetForegroundWindow(p.hwnd);
                }
            }
        });
        return;
    }
    if let Err(e) = create() {
        log::error!("панель: не удалось открыть окно ({e}) — открываю в браузере");
        // Fallback to the browser launcher if the native window fails.
        let vbs = crate::config::app_root().join("open-panel.vbs");
        if vbs.exists() {
            let _ = std::process::Command::new("wscript").arg(vbs).spawn();
        }
    }
}

fn create() -> Result<(), String> {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;

        REGISTERED.with(|r| {
            if !*r.borrow() {
                let wc = WNDCLASSW {
                    lpfnWndProc: Some(wndproc),
                    hInstance: hinst.into(),
                    lpszClassName: w!("FreeFlowPanel"),
                    hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
                    // Light sand #fcfcfb (BGR) so the pre-WebView flash matches the page.
                    hbrBackground: HBRUSH(CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00fbfcfc)).0),
                    ..Default::default()
                };
                RegisterClassW(&wc);
                *r.borrow_mut() = true;
            }
        });

        // Centre a 1100x780 window on the work area.
        let (ww, wh) = (1100i32, 780i32);
        let mut wa = RECT::default();
        let _ = SystemParametersInfoW(
            SPI_GETWORKAREA, 0,
            Some(&mut wa as *mut RECT as *mut core::ffi::c_void),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let x = wa.left + ((wa.right - wa.left) - ww).max(0) / 2;
        let y = wa.top + ((wa.bottom - wa.top) - wh).max(0) / 2;

        let hwnd = CreateWindowExW(
            Default::default(),
            w!("FreeFlowPanel"),
            w!("FreeFlow"),
            WS_OVERLAPPEDWINDOW,
            if x > 0 { x } else { CW_USEDEFAULT },
            if y > 0 { y } else { CW_USEDEFAULT },
            ww, wh,
            None, None, hinst, None,
        )
        .map_err(|e| e.to_string())?;

        // Title bar in the page's sand palette (Wispr hub is light): caption
        // #fcfcfb, text #4d4a42. COLORREF is 0x00BBGGRR. Win11+; on Win10 the
        // attributes are simply ignored and the bar stays default light.
        {
            use windows::Win32::Graphics::Dwm::{
                DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR,
            };
            let caption: u32 = 0x00fbfcfc;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_CAPTION_COLOR,
                &caption as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );
            let text: u32 = 0x00424a4d;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_TEXT_COLOR,
                &text as *const u32 as *const core::ffi::c_void,
                std::mem::size_of::<u32>() as u32,
            );
        }

        let (controller, webview) = init_webview(hwnd)?;
        controller.SetIsVisible(true).map_err(|e| e.to_string())?;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        controller.SetBounds(rc).map_err(|e| e.to_string())?;
        webview.Navigate(URL).map_err(|e| e.to_string())?;

        PANEL.with(|c| *c.borrow_mut() = Some(Panel { hwnd, controller, _webview: webview }));

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        Ok(())
    }
}

fn init_webview(hwnd: HWND) -> Result<(ICoreWebView2Controller, ICoreWebView2), String> {
    let user_data = wide(&crate::config::config_dir().join("webview2-panel").to_string_lossy());

    let environment = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(), PCWSTR(user_data.as_ptr()), None, &handler,
                )
                .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |code, env| {
                code?;
                let env = env.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                tx.send(env).map_err(|_| windows::core::Error::from(E_POINTER))?;
                Ok(())
            }),
        )
        .map_err(|e| format!("env: {e:?}"))?;
        rx.recv().map_err(|e| format!("env recv: {e}"))?
    };

    let controller = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2ControllerCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                environment
                    .CreateCoreWebView2Controller(hwnd, &handler)
                    .map_err(webview2_com::Error::WindowsError)
            }),
            Box::new(move |code, ctrl| {
                code?;
                let ctrl = ctrl.ok_or_else(|| windows::core::Error::from(E_POINTER))?;
                tx.send(ctrl).map_err(|_| windows::core::Error::from(E_POINTER))?;
                Ok(())
            }),
        )
        .map_err(|e| format!("controller: {e:?}"))?;
        rx.recv().map_err(|e| format!("controller recv: {e}"))?
    };

    let webview = unsafe { controller.CoreWebView2().map_err(|e| e.to_string())? };
    unsafe {
        if let Ok(s) = webview.Settings() {
            let _ = s.SetAreDevToolsEnabled(false);
            let _ = s.SetIsStatusBarEnabled(false);
        }
    }
    Ok((controller, webview))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_SIZE => {
            PANEL.with(|c| {
                if let Some(p) = c.borrow().as_ref() {
                    let mut rc = RECT::default();
                    if GetClientRect(hwnd, &mut rc).is_ok() {
                        let _ = p.controller.SetBounds(rc);
                    }
                }
            });
            LRESULT(0)
        }
        WM_CLOSE => {
            // Hide instead of destroy so reopening is instant and keeps state.
            let _ = ShowWindow(hwnd, SW_HIDE);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
