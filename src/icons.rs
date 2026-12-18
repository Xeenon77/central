//! Menu and tray icons. Projects without an `.ico` get a coloured letter, drawn in code.

use crate::config::Project;
use crate::w;
use std::ffi::c_void;
use std::path::Path;
use std::ptr::null_mut;

use windows_sys::Win32::Foundation::RECT;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const PALETTE: [u32; 10] = [
    0x2563EB, 0x16A34A, 0xDC2626, 0x9333EA, 0xEA580C, 0x0891B2, 0xDB2777, 0x4F46E5, 0x65A30D,
    0xB45309,
];

fn color_for(name: &str) -> u32 {
    let mut h: u32 = 2166136261;
    for b in name.bytes() {
        h = (h ^ b as u32).wrapping_mul(16777619);
    }
    PALETTE[(h % PALETTE.len() as u32) as usize]
}

unsafe fn dib(size: i32) -> (HDC, HBITMAP, *mut u32) {
    let mut bi: BITMAPINFO = std::mem::zeroed();
    bi.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bi.bmiHeader.biWidth = size;
    bi.bmiHeader.biHeight = -size; // top-down
    bi.bmiHeader.biPlanes = 1;
    bi.bmiHeader.biBitCount = 32;
    bi.bmiHeader.biCompression = BI_RGB as _;
    let dc = CreateCompatibleDC(null_mut());
    let mut bits: *mut c_void = null_mut();
    let bmp = CreateDIBSection(dc, &bi, DIB_RGB_COLORS, &mut bits, null_mut(), 0);
    SelectObject(dc, bmp);
    (dc, bmp, bits as *mut u32)
}

/// Rounded square in `rgb` with a white letter, as a premultiplied 32-bit bitmap.
unsafe fn badge(letter: char, rgb: u32, size: i32) -> HBITMAP {
    let (dc, bmp, bits) = dib(size);
    let font = CreateFontW(
        -(size * 3 / 4),
        0,
        0,
        0,
        FW_BOLD as _,
        0,
        0,
        0,
        DEFAULT_CHARSET as _,
        OUT_DEFAULT_PRECIS as _,
        CLIP_DEFAULT_PRECIS as _,
        ANTIALIASED_QUALITY as _,
        (DEFAULT_PITCH | FF_DONTCARE) as _,
        w("Segoe UI").as_ptr(),
    );
    let old_font = SelectObject(dc, font);
    SetBkMode(dc, TRANSPARENT as _);
    SetTextColor(dc, 0x00FF_FFFF);
    let mut rc = RECT {
        left: 0,
        top: 0,
        right: size,
        bottom: size,
    };
    let mut text: Vec<u16> = letter.to_string().encode_utf16().collect();
    DrawTextW(
        dc,
        text.as_mut_ptr(),
        text.len() as i32,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    GdiFlush();

    let px = std::slice::from_raw_parts_mut(bits, (size * size) as usize);
    let (r, g, b) = (
        ((rgb >> 16) & 255) as f32,
        ((rgb >> 8) & 255) as f32,
        (rgb & 255) as f32,
    );
    let half = size as f32 / 2.0;
    let radius = size as f32 * 0.28;
    for y in 0..size {
        for x in 0..size {
            let i = (y * size + x) as usize;
            // signed distance to a rounded square filling the icon
            let qx = ((x as f32 + 0.5 - half).abs() - (half - 0.5 - radius)).max(0.0);
            let qy = ((y as f32 + 0.5 - half).abs() - (half - 0.5 - radius)).max(0.0);
            let a = (radius - (qx * qx + qy * qy).sqrt() + 0.5).clamp(0.0, 1.0);
            let t = (px[i] & 255) as f32 / 255.0; // text coverage
            let mix = |c: f32| ((c + (255.0 - c) * t) * a) as u32;
            px[i] = ((a * 255.0) as u32) << 24 | mix(r) << 16 | mix(g) << 8 | mix(b);
        }
    }
    SelectObject(dc, old_font);
    DeleteObject(font);
    DeleteDC(dc);
    bmp
}

/// A project's own .ico file, drawn into a 32-bit bitmap.
unsafe fn icon_file(path: &Path, size: i32) -> Option<HBITMAP> {
    let h = LoadImageW(
        null_mut(),
        w(&path.to_string_lossy()).as_ptr(),
        IMAGE_ICON,
        size,
        size,
        LR_LOADFROMFILE,
    );
    if h.is_null() {
        return None;
    }
    let (dc, bmp, bits) = dib(size);
    DrawIconEx(dc, 0, 0, h as HICON, size, size, 0, null_mut(), DI_NORMAL);
    DestroyIcon(h as HICON);
    let px = std::slice::from_raw_parts_mut(bits, (size * size) as usize);
    if px.iter().all(|p| p >> 24 == 0) {
        for p in px.iter_mut().filter(|p| **p != 0) {
            *p |= 0xFF00_0000; // icon without alpha channel
        }
    }
    DeleteDC(dc);
    Some(bmp)
}

/// The bitmap for a project's menu row. Gray means not installed.
pub unsafe fn project(p: &Project, dir: &Path, installed: bool, size: i32) -> HBITMAP {
    if installed {
        if let Some(bmp) = p
            .icon
            .as_deref()
            .and_then(|i| icon_file(&dir.join(i), size))
        {
            return bmp;
        }
    }
    let letter = p
        .name
        .chars()
        .find(|c| c.is_alphanumeric())
        .unwrap_or('?')
        .to_ascii_uppercase();
    badge(
        letter,
        if installed {
            color_for(&p.name)
        } else {
            0x9CA3AF
        },
        size,
    )
}

const ICON_ID: usize = 1; // winresource's default

/// Central's own icon, embedded in the exe by build.rs.
pub unsafe fn app_icon() -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON);
    let instance = GetModuleHandleW(std::ptr::null());
    LoadImageW(
        instance,
        std::ptr::without_provenance(ICON_ID),
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR,
    )
}
