//! Windows: the tray icon (`Shell_NotifyIconW` on a hidden message window, `TrackPopupMenu`
//! for its menu), Windows Terminal, reduced motion, and start at login under
//! `HKCU\...\Run`. Only `windows` features GPUI already turns on are used.
//!
//! The message window is made on the main thread, so GPUI's own message loop delivers its
//! messages; there is no second loop.

// Calls into the system: every unsafe block says why it is sound.
#![allow(unsafe_code)]

use std::cell::RefCell;
use std::io;
use std::process::Command;

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY, NOTIFYICONDATAW,
    Shell_NotifyIconW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DestroyWindow,
    GetCursorPos, HWND_MESSAGE, IDI_APPLICATION, LoadIconW, MF_GRAYED, MF_SEPARATOR, MF_STRING,
    RegisterClassW, SPI_GETCLIENTAREAANIMATION, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS,
    SetForegroundWindow, SystemParametersInfoW, TPM_NONOTIFY, TPM_RETURNCMD, TPM_RIGHTBUTTON,
    TrackPopupMenu, WINDOW_EX_STYLE, WINDOW_STYLE, WM_APP, WM_CONTEXTMENU, WM_LBUTTONUP,
    WM_RBUTTONUP, WNDCLASSW,
};
use windows::core::{BOOL, PCWSTR, w};

use crate::{MenuLine, Tray};

/// The message the icon sends to the window.
const TRAY_MESSAGE: u32 = WM_APP + 1;
/// Menu ids start here, so 0 stays "nothing chosen".
const FIRST_ID: usize = 1;

thread_local! {
    static PICK: RefCell<Option<Box<dyn Fn(usize) + Send>>> = const { RefCell::new(None) };
    static LINES: RefCell<Vec<MenuLine>> = const { RefCell::new(Vec::new()) };
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

fn tip(text: &str) -> [u16; 128] {
    let mut out = [0u16; 128];
    for (o, c) in out.iter_mut().zip(text.encode_utf16().take(127)) {
        *o = c;
    }
    out
}

fn show_menu(hwnd: HWND) {
    let lines = LINES.with(|l| l.borrow().clone());
    // SAFETY: plain Win32 calls on a window and a menu this function owns.
    let chosen = unsafe {
        let Ok(menu) = CreatePopupMenu() else { return };
        for (i, line) in lines.iter().enumerate() {
            if line.separated && i > 0 {
                let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
            }
            let text = wide(&line.text);
            let flags = if line.enabled {
                MF_STRING
            } else {
                MF_STRING | MF_GRAYED
            };
            let _ = AppendMenuW(menu, flags, FIRST_ID + i, PCWSTR(text.as_ptr()));
        }
        let mut at = POINT::default();
        let _ = GetCursorPos(&mut at);
        // The menu closes when the person clicks elsewhere only if our window is in front.
        let _ = SetForegroundWindow(hwnd);
        let chosen = TrackPopupMenu(
            menu,
            TPM_RETURNCMD | TPM_NONOTIFY | TPM_RIGHTBUTTON,
            at.x,
            at.y,
            None,
            hwnd,
            None,
        );
        let _ = DestroyMenu(menu);
        chosen.0 as usize
    };
    if chosen >= FIRST_ID {
        PICK.with(|p| {
            if let Some(pick) = p.borrow().as_ref() {
                pick(chosen - FIRST_ID);
            }
        });
    }
}

extern "system" fn window_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == TRAY_MESSAGE {
        let event = (lparam.0 as u32) & 0xffff;
        if event == WM_RBUTTONUP || event == WM_LBUTTONUP || event == WM_CONTEXTMENU {
            show_menu(hwnd);
        }
        return LRESULT(0);
    }
    // SAFETY: the default handling of every other message.
    unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) }
}

pub struct StatusItem {
    hwnd: HWND,
    data: NOTIFYICONDATAW,
}

impl StatusItem {
    pub fn new(on_pick: Box<dyn Fn(usize) + Send>) -> io::Result<StatusItem> {
        PICK.with(|p| *p.borrow_mut() = Some(on_pick));
        // SAFETY: registers a window class and makes a message-only window on this thread.
        unsafe {
            let module = GetModuleHandleW(PCWSTR::null()).map_err(io::Error::other)?;
            let instance = HINSTANCE(module.0);
            let class = w!("AgentSyncTray");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(window_proc),
                hInstance: instance,
                lpszClassName: class,
                ..Default::default()
            };
            // A second registration fails harmlessly; the window below says whether it worked.
            RegisterClassW(&wc);
            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                class,
                w!(""),
                WINDOW_STYLE(0),
                0,
                0,
                0,
                0,
                Some(HWND_MESSAGE),
                None,
                Some(instance),
                None,
            )
            .map_err(io::Error::other)?;
            let data = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
                uCallbackMessage: TRAY_MESSAGE,
                // The app's own icon comes with the installer's resources (desktop/packaging).
                hIcon: LoadIconW(None, IDI_APPLICATION).unwrap_or_default(),
                szTip: tip(desktop_model::PRODUCT),
                ..Default::default()
            };
            if !Shell_NotifyIconW(NIM_ADD, &data).as_bool() {
                let _ = DestroyWindow(hwnd);
                return Err(io::Error::other("the tray icon could not be added"));
            }
            Ok(StatusItem { hwnd, data })
        }
    }

    pub fn set(&mut self, lines: &[MenuLine], badge: &str) {
        LINES.with(|l| *l.borrow_mut() = lines.to_vec());
        let text = if badge.is_empty() {
            desktop_model::PRODUCT.to_owned()
        } else {
            format!("{}: {badge} need you", desktop_model::PRODUCT)
        };
        self.data.szTip = tip(&text);
        // SAFETY: updates the icon this item added.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &self.data);
        }
    }
}

impl Drop for StatusItem {
    fn drop(&mut self) {
        // SAFETY: removes the icon and the window this item made.
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.data);
            let _ = DestroyWindow(self.hwnd);
        }
        PICK.with(|p| *p.borrow_mut() = None);
    }
}

pub fn open_terminal(folder: &str, command: &str) -> io::Result<()> {
    let mut last = io::Error::new(io::ErrorKind::NotFound, "no terminal found");
    for argv in crate::windows_terminals(folder, command) {
        match Command::new(&argv[0]).args(&argv[1..]).spawn() {
            Ok(_) => return Ok(()),
            Err(e) => last = e,
        }
    }
    Err(last)
}

pub fn reduce_motion() -> bool {
    let mut animate = BOOL(1);
    // SAFETY: SPI_GETCLIENTAREAANIMATION writes one BOOL.
    let read = unsafe {
        SystemParametersInfoW(
            SPI_GETCLIENTAREAANIMATION,
            0,
            Some(std::ptr::from_mut(&mut animate).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        )
    };
    read.is_ok() && !animate.as_bool()
}

const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

pub fn start_at_login() -> bool {
    windows_registry::CURRENT_USER
        .open(RUN_KEY)
        .and_then(|k| k.get_string(desktop_model::PRODUCT))
        .is_ok()
}

pub fn set_start_at_login(on: bool) -> io::Result<()> {
    let key = windows_registry::CURRENT_USER
        .create(RUN_KEY)
        .map_err(io::Error::other)?;
    if on {
        let exe = std::env::current_exe()?;
        key.set_string(desktop_model::PRODUCT, format!("\"{}\"", exe.display()))
            .map_err(io::Error::other)
    } else {
        match key.remove_value(desktop_model::PRODUCT) {
            Ok(()) => Ok(()),
            // Already off.
            Err(_) if !start_at_login() => Ok(()),
            Err(e) => Err(io::Error::other(e)),
        }
    }
}

pub fn tray() -> Tray {
    Tray::Shown
}
