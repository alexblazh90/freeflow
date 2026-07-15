// System-tray icon. Left-click / double-click opens the dashboard panel;
// right-click shows a menu (open panel, restart, quit). Lives on the main
// message loop alongside the island window. The icon is drawn at runtime
// (orange waveform) so there's no .ico asset and no extra dependency.
use core::ffi::c_void;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, POINT, TRUE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, BITMAPINFO, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu,
    GetCursorPos, PostQuitMessage, RegisterClassW, SetForegroundWindow, TrackPopupMenu, HICON,
    ICONINFO, MF_CHECKED, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, TPM_BOTTOMALIGN, TPM_RIGHTBUTTON,
    WM_APP, WM_COMMAND, WM_DESTROY, WM_LBUTTONUP, WM_RBUTTONUP, WNDCLASSW, WS_OVERLAPPED,
};

const WM_TRAY: u32 = WM_APP + 1;
const TRAY_UID: u32 = 1;
const ID_OPEN: usize = 1;
const ID_RESTART: usize = 2;
const ID_EXIT: usize = 3;
const ID_PAUSE: usize = 4;

static HWND_TRAY: AtomicIsize = AtomicIsize::new(0);

pub fn create() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap();
        let class = w!("FreeFlowTray");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);

        // Hidden window: never shown, only exists to receive tray callbacks.
        let hwnd = CreateWindowExW(
            Default::default(),
            class,
            w!("FreeFlow"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            hinst,
            None,
        )
        .unwrap_or_default();
        HWND_TRAY.store(hwnd.0 as isize, Ordering::Relaxed);

        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
            uCallbackMessage: WM_TRAY,
            hIcon: make_icon(),
            ..Default::default()
        };
        let tip: Vec<u16> = "FreeFlow".encode_utf16().collect();
        nid.szTip[..tip.len()].copy_from_slice(&tip);

        let _ = Shell_NotifyIconW(NIM_ADD, &nid);
    }
}

/// 32×32 orange waveform on a transparent background, built from an alpha DIB.
unsafe fn make_icon() -> HICON {
    const S: i32 = 32;
    let mut bmi = BITMAPINFO::default();
    bmi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFO>() as u32;
    bmi.bmiHeader.biWidth = S;
    bmi.bmiHeader.biHeight = -S; // top-down
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;

    let mut bits: *mut c_void = std::ptr::null_mut();
    let color = CreateDIBSection(HDC::default(), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)
        .unwrap_or_default();
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (S * S) as usize);
    px.fill(0); // transparent

    // BGRA (little-endian u32 = 0xAARRGGBB); FreeFlow orange 245,145,30.
    let orange: u32 = 0xFF00_0000 | (245 << 16) | (145 << 8) | 30;
    // three bars: (x0..x1, y0..y1)
    for &(x0, x1, y0, y1) in &[(7, 11, 12, 21), (14, 18, 6, 27), (21, 25, 12, 21)] {
        for y in y0..y1 {
            for x in x0..x1 {
                px[(y * S + x) as usize] = orange;
            }
        }
    }

    // Zeroed AND-mask (WORD-aligned rows): transparency comes from the alpha channel.
    let mask_bits = [0u8; (S * S / 8) as usize];
    let mask: HBITMAP = CreateBitmap(S, S, 1, 1, Some(mask_bits.as_ptr() as *const c_void));

    let ii = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&ii).unwrap_or_default();
    let _ = DeleteObject(color);
    let _ = DeleteObject(mask);
    icon
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            match (lp.0 & 0xFFFF) as u32 {
                WM_LBUTTONUP => open_panel(),
                WM_RBUTTONUP => show_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            match wp.0 & 0xFFFF {
                ID_OPEN => open_panel(),
                ID_RESTART => restart(),
                ID_PAUSE => {
                    crate::hotkey::toggle_paused();
                }
                ID_EXIT => {
                    remove_icon();
                    PostQuitMessage(0);
                }
                _ => {}
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_icon();
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

unsafe fn show_menu(hwnd: HWND) {
    let menu = match CreatePopupMenu() {
        Ok(m) => m,
        Err(_) => return,
    };
    let _ = AppendMenuW(menu, MF_STRING, ID_OPEN, w!("Открыть панель"));
    let pause_flag = if crate::hotkey::is_paused() { MF_CHECKED } else { MF_UNCHECKED };
    let _ = AppendMenuW(menu, MF_STRING | pause_flag, ID_PAUSE, w!("Пауза"));
    let _ = AppendMenuW(menu, MF_STRING, ID_RESTART, w!("Перезапустить"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, ID_EXIT, w!("Выход"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    // Required by the shell so the menu dismisses when clicking elsewhere.
    let _ = SetForegroundWindow(hwnd);
    let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, 0, hwnd, None);
    let _ = DestroyMenu(menu);
}

fn remove_icon() {
    let h = HWND_TRAY.load(Ordering::Relaxed);
    if h == 0 {
        return;
    }
    unsafe {
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(h as *mut c_void),
            uID: TRAY_UID,
            ..Default::default()
        };
        let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
    }
    HWND_TRAY.store(0, Ordering::Relaxed);
}

/// FreeFlow/ root — located robustly from the exe (handles relocated installs).
fn root_dir() -> Option<PathBuf> {
    Some(crate::config::app_root())
}

fn open_panel() {
    let Some(root) = root_dir() else { return };
    let vbs = root.join("open-panel.vbs");
    if vbs.exists() {
        let _ = Command::new("wscript").arg(vbs).spawn();
    } else {
        // Fallback: open the dashboard URL in the default browser.
        let _ = Command::new("cmd")
            .args(["/c", "start", "", "http://127.0.0.1:8123/"])
            .spawn();
    }
}

/// Kill this instance and relaunch — same flow the dashboard's Restart uses.
/// The spawned cmd outlives us, so taskkill removing this process is fine.
fn restart() {
    remove_icon();
    let Some(root) = root_dir() else { return };
    let vbs = root.join("launch-freeflow.vbs");
    let _ = Command::new("cmd")
        .arg("/c")
        .arg(format!(
            "taskkill /IM freeflow.exe /F & wscript \"{}\"",
            vbs.display()
        ))
        .spawn();
}
