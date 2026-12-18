//! Central: a tiny Windows tray menu that starts your local projects.
//!
//! Plain Win32, no UI framework. Nothing runs while the menu is closed: `projects.json` is read
//! each time the menu opens, and there are no timers or file watchers.
#![windows_subsystem = "windows"]

mod config;
mod icons;
mod launch;
mod menu;

use config::{Project, State};
use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::process::Child;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::{CreateMutexW, GetCurrentProcess};
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const APP: &str = "Central";
const WM_TRAY: u32 = WM_APP + 1;
const WM_OPEN_URL: u32 = WM_APP + 2;
const RETRY_TIMER: usize = 1;
const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";

struct App {
    base: PathBuf, // folder holding projects.json and state.json
    root: PathBuf, // folder holding the projects
    state: State,
    running: HashMap<String, Child>,
    shown: Vec<Project>, // projects in menu order, for the open menu
}

thread_local! {
    static STATE: RefCell<Option<App>> = const { RefCell::new(None) };
    static MAIN: Cell<HWND> = const { Cell::new(null_mut()) };
    static TASKBAR_CREATED: Cell<u32> = const { Cell::new(0) };
    static RETRIES: Cell<u32> = const { Cell::new(0) };
}

/// Borrow the app state. Returns None if it is already borrowed (re-entrant message), never panics.
fn with<R>(f: impl FnOnce(&mut App) -> R) -> Option<R> {
    STATE.with(|s| s.try_borrow_mut().ok().and_then(|mut a| a.as_mut().map(f)))
}

/// A null-terminated UTF-16 string for Win32.
fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn message(text: &str, flags: u32) -> i32 {
    unsafe {
        MessageBoxW(
            MAIN.get(),
            w(text).as_ptr(),
            w(APP).as_ptr(),
            flags | MB_SETFOREGROUND,
        )
    }
}

fn confirm(text: &str) -> bool {
    message(text, MB_YESNO | MB_ICONQUESTION) == IDYES
}

/// Open a file, folder or url with its default app.
fn shell_open(target: &str) -> bool {
    let result = unsafe {
        ShellExecuteW(
            null_mut(),
            w("open").as_ptr(),
            w(target).as_ptr(),
            null(),
            null(),
            SW_SHOWNORMAL,
        )
    };
    result as isize > 32
}

// ---------- start with Windows ----------

unsafe fn run_key(access: u32) -> Option<HKEY> {
    let mut key: HKEY = null_mut();
    let opened = RegOpenKeyExW(HKEY_CURRENT_USER, w(RUN_KEY).as_ptr(), 0, access, &mut key);
    (opened == ERROR_SUCCESS).then_some(key)
}

fn autostart_enabled() -> bool {
    unsafe {
        let Some(key) = run_key(KEY_QUERY_VALUE) else {
            return false;
        };
        let name = w(APP);
        let found = RegQueryValueExW(
            key,
            name.as_ptr(),
            null(),
            null_mut(),
            null_mut(),
            null_mut(),
        );
        RegCloseKey(key);
        found == ERROR_SUCCESS
    }
}

fn set_autostart(on: bool) {
    unsafe {
        let Some(key) = run_key(KEY_SET_VALUE) else {
            return;
        };
        let name = w(APP);
        if on {
            let exe = std::env::current_exe().unwrap_or_default();
            let value = w(&format!("\"{}\"", exe.display()));
            let bytes = (value.len() * 2) as u32;
            RegSetValueExW(key, name.as_ptr(), 0, REG_SZ, value.as_ptr().cast(), bytes);
        } else {
            RegDeleteValueW(key, name.as_ptr());
        }
        RegCloseKey(key);
    }
}

// ---------- tray icon ----------

unsafe fn notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = 1;
    nid
}

fn copy_text(to: &mut [u16], text: &str) {
    let last = to.len() - 1; // leave the terminating zero
    for (slot, c) in to[..last].iter_mut().zip(text.encode_utf16()) {
        *slot = c;
    }
}

/// Returns false if the shell refused (at login the taskbar is sometimes not ready yet).
unsafe fn add_tray_icon(hwnd: HWND) -> bool {
    let mut nid = notify_data(hwnd);
    nid.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    nid.uCallbackMessage = WM_TRAY;
    nid.hIcon = icons::app_icon();
    copy_text(&mut nid.szTip, APP);
    // Windows hides new tray icons, so on the first run say where to look.
    if with(|a| !config::exists(&a.base)).unwrap_or(false) {
        nid.uFlags |= NIF_INFO;
        copy_text(&mut nid.szInfoTitle, "Central is running");
        copy_text(
            &mut nid.szInfo,
            "Click its tray icon to add your first project. Don't see it? Look under the ^ arrow.",
        );
    }
    let ok = Shell_NotifyIconW(NIM_ADD, &nid) != 0;
    DestroyIcon(nid.hIcon); // the shell keeps its own copy
    ok
}

/// Add the icon, retrying every 2 s for up to 2 minutes if the taskbar isn't ready.
unsafe fn ensure_tray_icon(hwnd: HWND) {
    if add_tray_icon(hwnd) {
        RETRIES.set(0);
        KillTimer(hwnd, RETRY_TIMER);
    } else if RETRIES.get() < 60 {
        RETRIES.set(RETRIES.get() + 1);
        SetTimer(hwnd, RETRY_TIMER, 2000, None);
    } else {
        KillTimer(hwnd, RETRY_TIMER);
    }
}

// ---------- window ----------

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => {
            let event = (lparam as u32) & 0xFFFF;
            if matches!(event, WM_LBUTTONUP | WM_RBUTTONUP | NIN_BALLOONUSERCLICK) {
                menu::show(hwnd);
            }
            0
        }
        WM_MENURBUTTONUP => {
            menu::show_actions(hwnd, lparam as HMENU, wparam);
            0
        }
        WM_OPEN_URL => {
            let url = Box::from_raw(wparam as *mut String);
            shell_open(&url);
            0
        }
        WM_DESTROY => {
            Shell_NotifyIconW(NIM_DELETE, &notify_data(hwnd));
            PostQuitMessage(0);
            0
        }
        WM_TIMER if wparam == RETRY_TIMER => {
            ensure_tray_icon(hwnd);
            0
        }
        m if m != 0 && m == TASKBAR_CREATED.get() => {
            RETRIES.set(0);
            ensure_tray_icon(hwnd); // Explorer (re)started
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

fn main() {
    unsafe {
        let mutex = CreateMutexW(null(), FALSE, w("Local\\CentralTrayLauncher").as_ptr());
        if !mutex.is_null() && GetLastError() == ERROR_ALREADY_EXISTS {
            message(
                "Central is already running. Look for its icon in the tray.",
                MB_ICONINFORMATION,
            );
            return;
        }
        if autostart_enabled() {
            set_autostart(true); // keep the path current if the exe moved
        }

        let base = config::find_base();
        STATE.set(Some(App {
            root: base.clone(),
            state: State::load(&base),
            base,
            running: HashMap::new(),
            shown: Vec::new(),
        }));

        let instance = GetModuleHandleW(null());
        let class = w("CentralTray");
        let mut wc: WNDCLASSW = std::mem::zeroed();
        wc.lpfnWndProc = Some(wndproc);
        wc.hInstance = instance;
        wc.lpszClassName = class.as_ptr();
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            0,
            class.as_ptr(),
            w(APP).as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            null_mut(),
            null_mut(),
            instance,
            null(),
        );
        MAIN.set(hwnd);
        TASKBAR_CREATED.set(RegisterWindowMessageW(w("TaskbarCreated").as_ptr()));
        ensure_tray_icon(hwnd);
        K32EmptyWorkingSet(GetCurrentProcess());

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
    }
}
