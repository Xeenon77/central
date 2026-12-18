//! What Central needs from the operating system, straight from Win32.
//!
//! Central doesn't use Rust's standard library, which would make the exe several times bigger.
//! The heap, strings and collections come from `alloc`; everything else is here.

use alloc::string::String;
use alloc::vec::Vec;
use core::ffi::c_void;
use core::ptr::{null, null_mut};

use windows_sys::core::GUID;
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::Networking::WinSock::*;
use windows_sys::Win32::Storage::FileSystem::*;
use windows_sys::Win32::System::Com::{
    CoTaskMemFree, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
use windows_sys::Win32::System::Environment::GetEnvironmentVariableW;
use windows_sys::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows_sys::Win32::System::SystemInformation::GetSystemDirectoryW;
use windows_sys::Win32::System::Threading::*;
use windows_sys::Win32::UI::Shell::{FileOpenDialog, SHCreateDirectoryExW, SIGDN_FILESYSPATH};

/// Join strings, like `format!` but without the formatting machinery.
#[macro_export]
macro_rules! cat {
    ($($part:expr),+ $(,)?) => { [$(AsRef::<str>::as_ref(&$part)),+].concat() };
}

// ---------- what a Rust program needs to run at all ----------

#[cfg(not(test))]
mod runtime {
    use core::alloc::{GlobalAlloc, Layout};
    use core::ffi::c_void;
    use windows_sys::Win32::System::Memory::*;
    use windows_sys::Win32::System::Threading::ExitProcess;

    struct ProcessHeap;

    // HeapAlloc aligns to 16 bytes, and nothing here asks for more.
    unsafe impl GlobalAlloc for ProcessHeap {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            HeapAlloc(GetProcessHeap(), 0, layout.size()).cast()
        }
        unsafe fn dealloc(&self, memory: *mut u8, _: Layout) {
            HeapFree(GetProcessHeap(), 0, memory.cast());
        }
        unsafe fn realloc(&self, memory: *mut u8, _: Layout, size: usize) -> *mut u8 {
            HeapReAlloc(GetProcessHeap(), 0, memory.cast(), size).cast()
        }
    }

    #[global_allocator]
    static HEAP: ProcessHeap = ProcessHeap;

    #[panic_handler]
    fn panic(_: &core::panic::PanicInfo) -> ! {
        unsafe { ExitProcess(1) }
    }

    /// Where Windows starts the program.
    #[no_mangle]
    extern "C" fn mainCRTStartup() -> ! {
        crate::run();
        unsafe { ExitProcess(0) }
    }

    // The compiler calls these on its own. ntdll is in every process and has them.
    #[allow(dead_code)]
    #[link(name = "ntdll", kind = "raw-dylib")]
    extern "C" {
        fn memcpy(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void;
        fn memmove(to: *mut c_void, from: *const c_void, n: usize) -> *mut c_void;
        fn memset(to: *mut c_void, byte: i32, n: usize) -> *mut c_void;
        fn memcmp(a: *const c_void, b: *const c_void, n: usize) -> i32;
        fn strlen(s: *const i8) -> usize;
        fn wcslen(s: *const u16) -> usize;
    }

    // Debug builds keep references that the optimizer removes from release builds.
    #[cfg(debug_assertions)]
    #[link(name = "vcruntime")]
    extern "C" {}
}

/// Statics that only the main thread touches.
pub struct MainThread<T>(pub T);

unsafe impl<T> Sync for MainThread<T> {}

impl<T> core::ops::Deref for MainThread<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

// ---------- strings ----------

/// A null-terminated UTF-16 string for Win32.
pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain([0]).collect()
}

/// Read a string from a Win32 function that fills a buffer and returns the length.
fn from_buffer(fill: impl FnOnce(*mut u16, u32) -> u32) -> String {
    let mut buffer = alloc::vec![0u16; 1024];
    let length = fill(buffer.as_mut_ptr(), 1024) as usize;
    String::from_utf16_lossy(buffer.get(..length).unwrap_or_default())
}

pub fn number(mut n: u32) -> String {
    let mut digits = String::new();
    loop {
        digits.insert(0, (b'0' + (n % 10) as u8) as char);
        n /= 10;
        if n == 0 {
            return digits;
        }
    }
}

pub fn env(name: &str) -> String {
    from_buffer(|buffer, size| unsafe { GetEnvironmentVariableW(w(name).as_ptr(), buffer, size) })
}

pub fn exe_path() -> String {
    from_buffer(|buffer, size| unsafe { GetModuleFileNameW(null_mut(), buffer, size) })
}

// ---------- paths and files ----------

/// `path` inside `dir`, or `path` itself if it is absolute.
pub fn join(dir: &str, path: &str) -> String {
    let path = path.replace('/', "\\");
    if path.starts_with('\\') || path.as_bytes().get(1) == Some(&b':') {
        return path;
    }
    cat!(dir.replace('/', "\\").trim_end_matches('\\'), "\\", path)
}

/// The folder that contains `path`. A drive is its own parent.
pub fn parent(path: &str) -> &str {
    let end = match path.rfind('\\') {
        Some(2) => 3, // keep the backslash of `C:\`
        Some(i) => i,
        None => path.len(),
    };
    path.get(..end).unwrap_or(path)
}

pub fn exists(path: &str) -> bool {
    unsafe { GetFileAttributesW(w(path).as_ptr()) != INVALID_FILE_ATTRIBUTES }
}

fn open(path: &str, access: u32, create: u32) -> Option<HANDLE> {
    let share = FILE_SHARE_READ | FILE_SHARE_WRITE | FILE_SHARE_DELETE;
    let path = w(path);
    let file = unsafe {
        CreateFileW(
            path.as_ptr(),
            access,
            share,
            null(),
            create,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        )
    };
    (file != INVALID_HANDLE_VALUE).then_some(file)
}

pub fn read(path: &str) -> Option<String> {
    let file = open(path, GENERIC_READ, OPEN_EXISTING)?;
    let (mut size, mut done) = (0i64, 0u32);
    unsafe {
        GetFileSizeEx(file, &mut size);
        let mut bytes = alloc::vec![0u8; size as usize];
        let ok = ReadFile(file, bytes.as_mut_ptr(), size as u32, &mut done, null_mut());
        CloseHandle(file);
        bytes.truncate(done as usize);
        String::from_utf8(bytes).ok().filter(|_| ok != 0)
    }
}

/// Write a file, creating its folder if needed.
pub fn write(path: &str, text: &str) -> bool {
    create_dir(parent(path));
    let Some(file) = open(path, GENERIC_WRITE, CREATE_ALWAYS) else {
        return false;
    };
    let (size, mut done) = (text.len() as u32, 0u32);
    unsafe {
        let ok = WriteFile(file, text.as_ptr(), size, &mut done, null_mut());
        CloseHandle(file);
        ok != 0 && done == size
    }
}

/// Create a folder and the ones above it.
pub fn create_dir(path: &str) {
    unsafe { SHCreateDirectoryExW(null_mut(), w(path).as_ptr(), null()) };
}

// ---------- processes ----------

pub struct Process {
    handle: HANDLE,
    pub id: u32,
}

impl Process {
    pub fn is_running(&self) -> bool {
        unsafe { WaitForSingleObject(self.handle, 0) == WAIT_TIMEOUT }
    }

    pub fn wait(&self) {
        unsafe { WaitForSingleObject(self.handle, INFINITE) };
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        unsafe { CloseHandle(self.handle) };
    }
}

/// Arguments as one command line, quoted so that the program gets them back unchanged.
pub fn command_line(args: &[&str]) -> String {
    let mut line = String::new();
    for arg in args {
        line.push_str(if line.is_empty() { "\"" } else { " \"" });
        let mut backslashes = 0;
        for c in arg.chars() {
            if c == '"' {
                // double the backslashes before a quote, and add one for the quote itself
                (0..=backslashes).for_each(|_| line.push('\\'));
            }
            backslashes = if c == '\\' { backslashes + 1 } else { 0 };
            line.push(c);
        }
        (0..backslashes).for_each(|_| line.push('\\'));
        line.push('"');
    }
    line
}

/// Run a program from the Windows system folder.
pub fn spawn(program: &str, args: &[&str], dir: Option<&str>, flags: u32) -> Option<Process> {
    let system = from_buffer(|buffer, size| unsafe { GetSystemDirectoryW(buffer, size) });
    let program = join(&system, program);
    let mut line = w(&cat!("\"", program, "\" ", command_line(args)));
    let dir = dir.map(w);
    unsafe {
        let mut startup: STARTUPINFOW = core::mem::zeroed();
        startup.cb = size_of::<STARTUPINFOW>() as u32;
        let mut info: PROCESS_INFORMATION = core::mem::zeroed();
        let ok = CreateProcessW(
            w(&program).as_ptr(),
            line.as_mut_ptr(),
            null(),
            null(),
            FALSE,
            flags,
            null(),
            dir.as_ref().map_or(null(), |d| d.as_ptr()),
            &startup,
            &mut info,
        );
        if ok == 0 {
            return None;
        }
        CloseHandle(info.hThread);
        Some(Process {
            handle: info.hProcess,
            id: info.dwProcessId,
        })
    }
}

// ---------- network ----------

/// Does anything accept connections there? Tries each address for 0.3 s.
pub fn port_open(host: &str, port: &str) -> bool {
    unsafe {
        let mut data: WSADATA = core::mem::zeroed();
        if WSAStartup(0x0202, &mut data) != 0 {
            return false;
        }
        let mut addresses = null_mut();
        GetAddrInfoW(w(host).as_ptr(), w(port).as_ptr(), null(), &mut addresses);
        let mut open = false;
        let mut next = addresses;
        while !open && !next.is_null() {
            let a = &*next;
            let s = socket(a.ai_family, SOCK_STREAM, 0);
            let mut non_blocking = 1;
            ioctlsocket(s, FIONBIO, &mut non_blocking);
            connect(s, a.ai_addr, a.ai_addrlen as i32);
            let mut writable: FD_SET = core::mem::zeroed();
            writable.fd_count = 1;
            writable.fd_array[0] = s;
            let timeout = TIMEVAL {
                tv_sec: 0,
                tv_usec: 300_000,
            };
            open = select(0, null_mut(), &mut writable, null_mut(), &timeout) == 1;
            closesocket(s);
            next = a.ai_next;
        }
        if !addresses.is_null() {
            FreeAddrInfoW(addresses);
        }
        WSACleanup();
        open
    }
}

// ---------- folder picker ----------

// windows-sys gets these from ole32.dll, which would load just for this. combase.dll is always there.
#[link(name = "combase", kind = "raw-dylib")]
extern "system" {
    fn CoInitializeEx(reserved: *const c_void, model: u32) -> i32;
    fn CoUninitialize();
    fn CoCreateInstance(
        class: *const GUID,
        outer: *mut c_void,
        context: u32,
        interface: *const GUID,
        object: *mut *mut c_void,
    ) -> i32;
}

/// Call method number `$index` of a COM object.
macro_rules! com {
    ($object:expr, $index:literal, ($($type:ty),*), $($arg:expr),*) => {{
        let table = *($object as *const *const *const c_void);
        let method: unsafe extern "system" fn(*mut c_void, $($type),*) -> i32 =
            core::mem::transmute(*table.add($index));
        method($object, $($arg),*)
    }};
}

/// The modern Windows folder picker, for a thread of its own. None if cancelled.
pub fn pick_folder(title: &str) -> Option<String> {
    unsafe {
        CoInitializeEx(null(), COINIT_APARTMENTTHREADED as u32);
        let path = run_folder_picker(title);
        CoUninitialize();
        path
    }
}

unsafe fn run_folder_picker(title: &str) -> Option<String> {
    const IID_FILE_OPEN_DIALOG: GUID = GUID::from_u128(0xd57c7288_d4ad_4768_be02_9d969532d960);
    // pick folders, only real ones, that exist, and leave the current directory alone
    const OPTIONS: u32 = 0x20 | 0x40 | 0x800 | 0x8;
    let mut dialog = null_mut();
    CoCreateInstance(
        &FileOpenDialog,
        null_mut(),
        CLSCTX_INPROC_SERVER,
        &IID_FILE_OPEN_DIALOG,
        &mut dialog,
    );
    if dialog.is_null() {
        return None;
    }
    com!(dialog, 9, (u32), OPTIONS); // SetOptions
    com!(dialog, 17, (*const u16), w(title).as_ptr()); // SetTitle
    let mut item: *mut c_void = null_mut();
    if com!(dialog, 3, (HWND), null_mut()) == 0 {
        com!(dialog, 20, (*mut *mut c_void), &mut item); // GetResult
    }
    com!(dialog, 2, (),); // Release
    if item.is_null() {
        return None;
    }
    let mut name: *mut u16 = null_mut();
    com!(item, 5, (i32, *mut *mut u16), SIGDN_FILESYSPATH, &mut name); // GetDisplayName
    com!(item, 2, (),); // Release
    if name.is_null() {
        return None;
    }
    let length = (0..).take_while(|&i| *name.add(i) != 0).count();
    let path = String::from_utf16_lossy(core::slice::from_raw_parts(name, length));
    CoTaskMemFree(name.cast());
    Some(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paths() {
        assert_eq!(join(r"C:\code", "app"), r"C:\code\app");
        assert_eq!(join("C:/code/", "a/b"), r"C:\code\a\b");
        assert_eq!(join(r"C:\code", "D:/app"), r"D:\app");
        assert_eq!(join(r"C:\code", r"\\server\app"), r"\\server\app");
        assert_eq!(parent(r"C:\code\app"), r"C:\code");
        assert_eq!(parent(r"C:\code"), r"C:\");
        assert_eq!(parent(r"C:\"), r"C:\");
    }

    #[test]
    fn numbers() {
        assert_eq!(
            [number(0), number(7), number(u32::MAX)],
            ["0", "7", "4294967295"]
        );
    }

    #[test]
    fn sees_open_and_closed_ports() {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = server.local_addr().unwrap().port().to_string();
        assert!(port_open("localhost", &port));
        drop(server);
        assert!(!port_open("localhost", &port));
        assert!(!port_open("no-such-host.invalid", &port));
    }
}
