//! The tray menu, and the right-click menu of each project.

use crate::config::{self, Project, FREQUENT};
use crate::launch::{self, Mode};
use crate::{confirm, icons, message, set_autostart, shell_open, w, with, APP};
use std::cell::Cell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::ptr::{null, null_mut};

use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Graphics::Gdi::{DeleteObject, HBITMAP};
use windows_sys::Win32::System::LibraryLoader::{GetProcAddress, LoadLibraryW};
use windows_sys::Win32::System::ProcessStatus::K32EmptyWorkingSet;
use windows_sys::Win32::System::Threading::GetCurrentProcess;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const ID_ADD: u32 = 1;
const ID_EDIT: u32 = 2;
const ID_ROOT: u32 = 3;
const ID_AUTOSTART: u32 = 4;
const ID_EXIT: u32 = 5;
const ID_PROJECT: u32 = 1000; // + index into App::shown
const ID_ACTION: u32 = 3000; // + Action as u32

#[derive(Clone, Copy)]
enum Action {
    Start,
    Stop,
    Restart,
    Browser,
    Folder,
    Update,
    Setup,
    Install,
    GitHub,
    Remove,
}

impl Action {
    fn from_id(id: u32) -> Option<Action> {
        use Action::*;
        let all = [
            Start, Stop, Restart, Browser, Folder, Update, Setup, Install, GitHub, Remove,
        ];
        all.get(id.checked_sub(ID_ACTION)? as usize).copied()
    }
}

thread_local! {
    static MENU: Cell<HMENU> = const { Cell::new(null_mut()) };
    /// The action picked in a project's right-click menu, run once the main menu has closed.
    static PICKED: Cell<Option<(usize, Action)>> = const { Cell::new(None) };
}

unsafe fn add_item(menu: HMENU, id: u32, label: &str, flags: u32) {
    let text = w(&label.replace('&', "&&"));
    AppendMenuW(menu, MF_STRING | flags, id as usize, text.as_ptr());
}

unsafe fn add_separator(menu: HMENU) {
    AppendMenuW(menu, MF_SEPARATOR, 0, null());
}

unsafe fn set_bitmap(menu: HMENU, id: u32, bitmap: HBITMAP) {
    let mut info: MENUITEMINFOW = std::mem::zeroed();
    info.cbSize = std::mem::size_of::<MENUITEMINFOW>() as u32;
    info.fMask = MIIM_BITMAP;
    info.hbmpItem = bitmap;
    SetMenuItemInfoW(menu, id, FALSE, &info);
}

/// Show a menu at the cursor and return the id of the clicked item (0 for none).
unsafe fn track(menu: HMENU, hwnd: HWND, extra: u32) -> u32 {
    let mut pt = POINT { x: 0, y: 0 };
    GetCursorPos(&mut pt);
    let flags = TPM_RETURNCMD | TPM_RIGHTALIGN | TPM_BOTTOMALIGN | extra;
    TrackPopupMenuEx(menu, flags, pt.x, pt.y, hwnd, null()) as u32
}

/// Dark menus when Windows is in dark mode. There is no public API for this; these uxtheme
/// functions (known by number only) are what Win32 apps use. Without them menus stay light.
unsafe fn follow_system_theme() {
    const ALLOW_DARK: i32 = 1;
    let uxtheme = LoadLibraryW(w("uxtheme.dll").as_ptr());
    if uxtheme.is_null() {
        return;
    }
    if let Some(f) = GetProcAddress(uxtheme, 135 as *const u8) {
        let set_preferred_app_mode: extern "system" fn(i32) -> i32 = std::mem::transmute(f);
        set_preferred_app_mode(ALLOW_DARK);
    }
    if let Some(f) = GetProcAddress(uxtheme, 136 as *const u8) {
        let flush_menu_themes: extern "system" fn() = std::mem::transmute(f);
        flush_menu_themes();
    }
}

pub unsafe fn show(hwnd: HWND) {
    if !MENU.get().is_null() {
        return; // already open
    }
    let Some(error) = with(|app| {
        app.running.retain(|_, c| matches!(c.try_wait(), Ok(None)));
        app.shown.clear();
        match config::load(&app.base) {
            Ok((root, mut projects)) => {
                app.state.sort(&mut projects);
                app.root = root;
                app.shown = projects;
                None
            }
            Err(e) => Some(e),
        }
    }) else {
        return;
    };

    follow_system_theme();
    let menu = CreatePopupMenu();
    let bitmaps = with(|app| add_projects(menu, app)).unwrap_or_default();
    if let Some(error) = &error {
        add_item(menu, 0, error, MF_GRAYED);
    } else if bitmaps.is_empty() {
        add_item(menu, 0, "No projects yet", MF_GRAYED);
    } else {
        add_separator(menu);
        add_item(menu, 0, "Right-click a project for more", MF_GRAYED);
    }
    add_separator(menu);
    if error.is_none() {
        add_item(menu, ID_ADD, "Add project...", 0);
    }
    add_item(menu, ID_EDIT, "Edit projects.json", 0);
    if !bitmaps.is_empty() {
        add_item(menu, ID_ROOT, "Open projects folder", 0);
    }
    let autostart = crate::autostart_enabled();
    let checked = if autostart { MF_CHECKED } else { 0 };
    add_item(menu, ID_AUTOSTART, "Start with Windows", checked);
    add_item(menu, ID_EXIT, "Exit", 0);

    MENU.set(menu);
    PICKED.set(None);
    SetForegroundWindow(hwnd); // otherwise the menu doesn't close when clicking elsewhere
    let id = track(menu, hwnd, 0);
    PostMessageW(hwnd, WM_NULL, 0, 0);
    MENU.set(null_mut());
    DestroyMenu(menu);
    for bitmap in bitmaps {
        DeleteObject(bitmap);
    }

    match id {
        ID_ADD => add_project(),
        ID_EDIT => edit_config(),
        ID_ROOT => {
            if let Some(root) = with(|a| a.root.clone()) {
                shell_open(&root.to_string_lossy());
            }
        }
        ID_AUTOSTART => set_autostart(!autostart),
        ID_EXIT => {
            DestroyWindow(hwnd);
        }
        id if id >= ID_PROJECT => click((id - ID_PROJECT) as usize),
        _ => {
            if let Some((index, action)) = PICKED.take() {
                if let Some((p, root, _)) = project(index) {
                    run(&p, &root, action);
                }
            }
        }
    }
    K32EmptyWorkingSet(GetCurrentProcess());
}

/// Returns the icons, which must outlive the menu.
unsafe fn add_projects(menu: HMENU, app: &mut crate::App) -> Vec<HBITMAP> {
    let size = GetSystemMetrics(SM_CXSMICON);
    let mut bitmaps = Vec::new();
    let mut after_frequent = false;
    for (i, p) in app.shown.iter().enumerate() {
        let frequent = app.state.uses(&p.name) >= FREQUENT;
        if after_frequent && !frequent {
            add_separator(menu);
        }
        after_frequent = frequent;

        let dir = p.path(&app.root);
        let installed = dir.exists();
        let status = if !installed {
            "   (not installed)"
        } else if app.running.contains_key(&p.name) {
            "   (running)"
        } else {
            ""
        };
        let id = ID_PROJECT + i as u32;
        add_item(menu, id, &format!("{}{status}", p.name), 0);
        let bitmap = icons::project(p, &dir, installed, size);
        set_bitmap(menu, id, bitmap);
        bitmaps.push(bitmap);
    }
    bitmaps
}

/// Right-click on a row while the main menu is open.
pub unsafe fn show_actions(hwnd: HWND, menu: HMENU, position: usize) {
    if menu != MENU.get() {
        return;
    }
    let id = GetMenuItemID(menu, position as i32);
    if !(ID_PROJECT..ID_ACTION).contains(&id) {
        return;
    }
    let index = (id - ID_PROJECT) as usize;
    let Some((p, root, running)) = project(index) else {
        return;
    };

    let actions = CreatePopupMenu();
    let add = |action: Action, label: &str, enabled: bool| {
        let flags = if enabled { 0 } else { MF_GRAYED };
        add_item(actions, ID_ACTION + action as u32, label, flags);
    };
    if p.path(&root).exists() {
        if running {
            add(Action::Stop, "Stop", true);
            add(Action::Restart, "Restart", true);
        } else {
            add(Action::Start, "Start", p.start.is_some());
        }
        if p.url.is_some() {
            add(Action::Browser, "Open in browser", true);
        }
        add(Action::Folder, "Open folder", true);
        add_separator(actions);
        if p.repo.is_some() {
            add(Action::Update, "Update (git pull + setup)", true);
        }
        if !p.install.is_empty() {
            add(Action::Setup, "Run setup", true);
        }
    } else {
        add(Action::Install, "Install", p.repo.is_some());
    }
    if p.repo.is_some() {
        add(Action::GitHub, "Open on GitHub", true);
    }
    add(Action::Remove, "Remove from Central...", true);
    SetMenuDefaultItem(actions, 0, 1);

    let id = track(actions, hwnd, TPM_RECURSE);
    DestroyMenu(actions);
    if let Some(action) = Action::from_id(id) {
        PICKED.set(Some((index, action)));
        EndMenu();
    }
}

// ---------- what the items do ----------

/// A project in the menu, the projects root, and whether it is running.
fn project(index: usize) -> Option<(Project, PathBuf, bool)> {
    with(|a| {
        let p = a.shown.get(index)?.clone();
        let running = a.running.contains_key(&p.name);
        Some((p, a.root.clone(), running))
    })
    .flatten()
}

fn report(result: Result<(), String>) {
    if let Err(e) = result {
        message(&e, MB_ICONERROR);
    }
}

/// Left-click on a project.
fn click(index: usize) {
    let Some((p, root, running)) = project(index) else {
        return;
    };
    let dir = p.path(&root);
    if !dir.exists() {
        let Some(repo) = &p.repo else {
            let text = format!(
                "{} was not found:\n{}\n\nAdd a \"repo\" to it in projects.json to install it from there.",
                p.name,
                dir.display()
            );
            message(&text, MB_ICONINFORMATION);
            return;
        };
        if confirm(&format!(
            "Install {}?\n\nThis clones {repo}\ninto {}\nand runs its setup in a terminal window.",
            p.name,
            dir.display()
        )) {
            run(&p, &root, Action::Install);
        }
    } else if running {
        if confirm(&format!("{} is already running.\n\nRestart it?", p.name)) {
            run(&p, &root, Action::Restart);
        }
    } else if p.start.is_some() {
        run(&p, &root, Action::Start);
    } else {
        run(&p, &root, Action::Folder);
    }
}

fn run(p: &Project, root: &Path, action: Action) {
    match action {
        Action::Start => launch::launch(p, root, Mode::Start),
        Action::Restart => {
            launch::stop(&p.name);
            launch::launch(p, root, Mode::Start);
        }
        Action::Stop => launch::stop(&p.name),
        Action::Install => launch::launch(p, root, Mode::Install),
        Action::Update => launch::launch(p, root, Mode::Update),
        Action::Setup => launch::launch(p, root, Mode::Setup),
        Action::Browser => {
            shell_open(p.url.as_deref().unwrap_or_default());
        }
        Action::Folder => {
            shell_open(&p.path(root).to_string_lossy());
        }
        Action::GitHub => {
            shell_open(&launch::repo_page(p.repo.as_deref().unwrap_or_default()));
        }
        Action::Remove => {
            let text = format!(
                "Remove {} from {APP}?\n\nIts folder stays on your disk.",
                p.name
            );
            if confirm(&text) {
                report(with(|a| config::remove(&a.base, &p.name)).unwrap_or(Ok(())));
            }
        }
    }
}

/// Pick a folder, show what was detected, and add it.
fn add_project() {
    let Some(dir) = rfd::FileDialog::new()
        .set_title("Choose a project folder")
        .pick_folder()
    else {
        return;
    };
    let Some(name) = dir.file_name().map(|n| n.to_string_lossy().into_owned()) else {
        return; // a whole drive
    };
    if with(|a| a.shown.iter().any(|p| p.name.eq_ignore_ascii_case(&name))).unwrap_or(false) {
        message(
            &format!("{name} is already in the list."),
            MB_ICONINFORMATION,
        );
        return;
    }
    let entry = config::describe(&name, &dir);
    let start = entry["start"].as_str().map(str::to_string);
    let text = match &start {
        Some(start) => format!("Add {name}?\n\nIt starts with: {start}"),
        None => format!(
            "Add {name}?\n\nNo start command was recognized. Fill in \"start\" in projects.json, which opens next."
        ),
    };
    if !confirm(&text) {
        return;
    }
    let result = with(|a| config::add(&a.base, entry, &dir)).unwrap_or(Ok(()));
    if result.is_ok() && start.is_none() {
        edit_config();
    }
    report(result);
}

fn edit_config() {
    let Some(base) = with(|a| a.base.clone()) else {
        return;
    };
    if !config::exists(&base) {
        report(config::edit(&base, |_, _| {}));
    }
    let path = config::file(&base);
    if !shell_open(&path.to_string_lossy()) {
        let _ = Command::new("notepad.exe").arg(&path).spawn();
    }
}
