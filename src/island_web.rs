// WebView2 renderer for the island: hosts assets/island/index.html inside the
// island HWND with a transparent background, pushes state via ExecuteScript, and
// forwards drag gestures back to Rust. Falls back to GDI if any of this fails.
use std::cell::RefCell;
use std::sync::mpsc;

use webview2_com::Microsoft::Web::WebView2::Win32::{
    CreateCoreWebView2EnvironmentWithOptions, ICoreWebView2, ICoreWebView2Controller,
    ICoreWebView2Controller2, ICoreWebView2_3, COREWEBVIEW2_COLOR,
    COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
};
use webview2_com::{
    CreateCoreWebView2ControllerCompletedHandler, CreateCoreWebView2EnvironmentCompletedHandler,
    WebMessageReceivedEventHandler,
};
use windows::core::{w, Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_POINTER, HWND, RECT};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::UI::WindowsAndMessaging::GetClientRect;

struct WebIsland {
    controller: ICoreWebView2Controller,
    webview: ICoreWebView2,
}

thread_local! {
    static WEB: RefCell<Option<WebIsland>> = const { RefCell::new(None) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Initialise the webview inside `hwnd`. Returns true on success; on any failure
/// the caller keeps the GDI renderer. Runs on the UI thread (COM STA + pump).
pub fn init(hwnd: HWND) -> bool {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
    }
    match try_init(hwnd) {
        Ok(()) => {
            log::info!("island: WebView2 renderer active");
            true
        }
        Err(e) => {
            log::warn!("island: WebView2 unavailable ({e}), using GDI fallback");
            false
        }
    }
}

fn try_init(hwnd: HWND) -> Result<(), String> {
    let user_data = wide(
        &crate::config::config_dir()
            .join("webview2")
            .to_string_lossy(),
    );
    let assets = wide(&crate::config::assets_dir().to_string_lossy());

    // 1) environment
    let environment = {
        let (tx, rx) = mpsc::channel();
        CreateCoreWebView2EnvironmentCompletedHandler::wait_for_async_operation(
            Box::new(move |handler| unsafe {
                CreateCoreWebView2EnvironmentWithOptions(
                    PCWSTR::null(),
                    PCWSTR(user_data.as_ptr()),
                    None,
                    &handler,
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

    // 2) controller bound to our HWND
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

    unsafe {
        let mut rc = RECT::default();
        GetClientRect(hwnd, &mut rc).map_err(|e| e.to_string())?;
        controller.SetBounds(rc).map_err(|e| e.to_string())?;

        // transparent background so only the CSS pill is visible
        let c2: ICoreWebView2Controller2 = controller.cast().map_err(|e| e.to_string())?;
        c2.SetDefaultBackgroundColor(COREWEBVIEW2_COLOR { A: 0, R: 0, G: 0, B: 0 })
            .map_err(|e| e.to_string())?;

        let webview = controller.CoreWebView2().map_err(|e| e.to_string())?;

        if let Ok(settings) = webview.Settings() {
            let _ = settings.SetAreDevToolsEnabled(false);
            let _ = settings.SetAreDefaultContextMenusEnabled(false);
            let _ = settings.SetIsZoomControlEnabled(false);
            let _ = settings.SetIsStatusBarEnabled(false);
        }

        // serve assets/ under a real https origin so fetch()/Lottie work
        let wv3: ICoreWebView2_3 = webview.cast().map_err(|e| e.to_string())?;
        wv3.SetVirtualHostNameToFolderMapping(
            w!("freeflow.assets"),
            PCWSTR(assets.as_ptr()),
            COREWEBVIEW2_HOST_RESOURCE_ACCESS_KIND_ALLOW,
        )
        .map_err(|e| e.to_string())?;

        // drag messages from island.js
        let handler = WebMessageReceivedEventHandler::create(Box::new(move |_wv, args| {
            if let Some(args) = args {
                let mut raw = PWSTR::null();
                if args.TryGetWebMessageAsString(&mut raw).is_ok() && !raw.is_null() {
                    let msg = raw.to_string().unwrap_or_default();
                    on_drag_message(hwnd, &msg);
                }
            }
            Ok(())
        }));
        let mut token = Default::default();
        webview
            .add_WebMessageReceived(&handler, &mut token)
            .map_err(|e| e.to_string())?;

        controller.SetIsVisible(true).map_err(|e| e.to_string())?;
        webview
            .Navigate(w!("https://freeflow.assets/island/index.html"))
            .map_err(|e| e.to_string())?;

        WEB.with(|c| *c.borrow_mut() = Some(WebIsland { controller, webview }));
    }
    Ok(())
}

fn on_drag_message(hwnd: HWND, msg: &str) {
    if msg.contains("down") {
        crate::island::drag_begin(hwnd);
    } else if msg.contains("move") {
        crate::island::drag_to(hwnd);
    } else if msg.contains("up") {
        crate::island::drag_end(hwnd);
    }
}

/// Push current state + mic level into the page.
pub fn push(state: u8, level: f32) {
    WEB.with(|c| {
        if let Some(wi) = c.borrow().as_ref() {
            let script = wide(&format!("window.ff&&ff.set({state},{level:.3})"));
            unsafe {
                let _ = wi.webview.ExecuteScript(PCWSTR(script.as_ptr()), None);
            }
        }
    });
}

/// Keep the webview filling the window after a resize / DPI change.
pub fn resize(hwnd: HWND) {
    WEB.with(|c| {
        if let Some(wi) = c.borrow().as_ref() {
            let mut rc = RECT::default();
            unsafe {
                if GetClientRect(hwnd, &mut rc).is_ok() {
                    let _ = wi.controller.SetBounds(rc);
                }
            }
        }
    });
}
