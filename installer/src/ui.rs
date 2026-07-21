// Installer window: a plain Win32 frame hosting WebView2, same trick the app's
// settings panel uses. The page is served straight from memory (NavigateToString),
// so the installer is a single self-contained exe.
use std::cell::RefCell;
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2WebMessageReceivedEventArgs,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    WebMessageReceivedEventHandler,
};
use windows::core::{w, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, HWND, LPARAM, LRESULT, RECT, WPARAM};
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_CAPTION_COLOR, DWMWA_TEXT_COLOR};
use windows::Win32::Graphics::Gdi::{CreateSolidBrush, HBRUSH};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, GetClientRect, GetMessageW, LoadCursorW,
    PostMessageW, PostQuitMessage, RegisterClassW, SetForegroundWindow, ShowWindow,
    SystemParametersInfoW, TranslateMessage, CW_USEDEFAULT, IDC_ARROW, MSG, SPI_GETWORKAREA,
    SW_MINIMIZE, SW_SHOW, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, WM_APP, WM_DESTROY, WM_SIZE, WNDCLASSW,
    WS_CAPTION, WS_MINIMIZEBOX, WS_SYSMENU, WS_VISIBLE,
};

const WM_EVAL: u32 = WM_APP + 1;

struct View {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

thread_local! {
    static VIEW: RefCell<Option<View>> = const { RefCell::new(None) };
}

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static QUEUE: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static ON_MSG: OnceLock<Box<dyn Fn(&str) + Send + Sync>> = OnceLock::new();

fn queue() -> &'static Mutex<Vec<String>> {
    QUEUE.get_or_init(|| Mutex::new(Vec::new()))
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Queue a JS snippet for the UI thread. Safe to call from worker threads.
pub fn eval(js: String) {
    queue().lock().unwrap().push(js);
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd as _), WM_EVAL, WPARAM(0), LPARAM(0));
        }
    }
}

pub fn minimize() {
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            let _ = ShowWindow(HWND(hwnd as _), SW_MINIMIZE);
        }
    }
}

pub fn close() {
    let hwnd = HWND_MAIN.load(Ordering::SeqCst);
    if hwnd != 0 {
        unsafe {
            let _ = PostMessageW(HWND(hwnd as _), WM_DESTROY, WPARAM(0), LPARAM(0));
        }
    }
}

/// Open the window, pump messages until it closes. `on_msg` receives strings
/// posted by the page (window.chrome.webview.postMessage).
pub fn run(html: &str, title: &str, on_msg: Box<dyn Fn(&str) + Send + Sync>) -> Result<(), String> {
    let _ = ON_MSG.set(on_msg);
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: w!("FreeFlowSetup"),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH(CreateSolidBrush(windows::Win32::Foundation::COLORREF(0x00fbfcfc)).0),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let dpi = GetDpiForSystem().max(96) as i32;
        let (ww, wh) = (660 * dpi / 96, 590 * dpi / 96);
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
            w!("FreeFlowSetup"),
            PCWSTR(wide(title).as_ptr()),
            // Fixed-size dialog: no resize grip, no maximise.
            WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX | WS_VISIBLE,
            if x > 0 { x } else { CW_USEDEFAULT },
            if y > 0 { y } else { CW_USEDEFAULT },
            ww, wh,
            None, None, hinst, None,
        )
        .map_err(|e| e.to_string())?;
        HWND_MAIN.store(hwnd.0 as isize, Ordering::SeqCst);

        // Title bar in the page's sand palette (Win11; ignored on Win10).
        let caption: u32 = 0x00fbfcfc;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_CAPTION_COLOR, &caption as *const u32 as *const _, 4);
        let text: u32 = 0x00424a4d;
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_TEXT_COLOR, &text as *const u32 as *const _, 4);

        let (controller, webview) = init_webview(hwnd)?;
        controller.SetIsVisible(true).map_err(|e| e.to_string())?;
        let mut rc = RECT::default();
        let _ = GetClientRect(hwnd, &mut rc);
        controller.SetBounds(rc).map_err(|e| e.to_string())?;

        // Page → installer messages.
        let mut token = Default::default();
        let handler = WebMessageReceivedEventHandler::create(Box::new(
            |_wv, args: Option<ICoreWebView2WebMessageReceivedEventArgs>| {
                if let Some(args) = args {
                    let mut raw = PWSTR::null();
                    if args.TryGetWebMessageAsString(&mut raw).is_ok() && !raw.is_null() {
                        let msg = raw.to_string().unwrap_or_default();
                        if let Some(f) = ON_MSG.get() {
                            f(&msg);
                        }
                    }
                }
                Ok(())
            },
        ));
        webview.add_WebMessageReceived(&handler, &mut token).map_err(|e| e.to_string())?;

        webview
            .NavigateToString(PCWSTR(wide(html).as_ptr()))
            .map_err(|e| e.to_string())?;

        VIEW.with(|v| *v.borrow_mut() = Some(View { controller, webview }));
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        Ok(())
    }
}

fn init_webview(hwnd: HWND) -> Result<(ICoreWebView2Controller, ICoreWebView2), String> {
    let user_data = wide(&std::env::temp_dir().join("freeflow-setup").join("wv2").to_string_lossy());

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
        .map_err(|e| format!("WebView2: {e:?}"))?;
        rx.recv().map_err(|e| e.to_string())?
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
        .map_err(|e| format!("WebView2 controller: {e:?}"))?;
        rx.recv().map_err(|e| e.to_string())?
    };

    let webview = unsafe { controller.CoreWebView2().map_err(|e| e.to_string())? };
    unsafe {
        if let Ok(s) = webview.Settings() {
            let _ = s.SetAreDevToolsEnabled(false);
            let _ = s.SetIsStatusBarEnabled(false);
            let _ = s.SetAreDefaultContextMenusEnabled(false);
        }
    }
    Ok((controller, webview))
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_EVAL => {
            let pending: Vec<String> = std::mem::take(&mut *queue().lock().unwrap());
            VIEW.with(|v| {
                if let Some(view) = v.borrow().as_ref() {
                    for js in pending {
                        let _ = view.webview.ExecuteScript(PCWSTR(wide(&js).as_ptr()), None);
                    }
                }
            });
            LRESULT(0)
        }
        WM_SIZE => {
            VIEW.with(|v| {
                if let Some(view) = v.borrow().as_ref() {
                    let mut rc = RECT::default();
                    if GetClientRect(hwnd, &mut rc).is_ok() {
                        let _ = view.controller.SetBounds(rc);
                    }
                }
            });
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}
