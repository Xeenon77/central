//! Menu and tray icons. Projects without an `.ico` get a coloured letter, drawn in code.

use crate::config::Project;
use crate::sys::{join, w};
use core::ffi::c_void;
use core::ptr::null_mut;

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
    let mut bi: BITMAPINFO = core::mem::zeroed();
    bi.bmiHeader.biSize = size_of::<BITMAPINFOHEADER>() as u32;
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
unsafe fn badge(letter: u16, rgb: u32, size: i32) -> HBITMAP {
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
    let mut text = [letter];
    DrawTextW(
        dc,
        text.as_mut_ptr(),
        text.len() as i32,
        &mut rc,
        DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
    );
    GdiFlush();

    let px = core::slice::from_raw_parts_mut(bits, (size * size) as usize);
    // Distances are in 1/256 of a pixel, so this needs no floating point.
    let half = size * 128;
    let radius = size * 72; // 28% of the size
    for (i, pixel) in px.iter_mut().enumerate() {
        // how far the pixel's center is into the rounded corner, if it is in one
        let outside = |i: i32| ((i * 256 + 128 - half).abs() - (half - 128 - radius)).max(0) as u32;
        let (x, y) = (outside(i as i32 % size), outside(i as i32 / size));
        let distance = (x * x + y * y).isqrt() as i32;
        let alpha = (radius - distance + 128).clamp(0, 256) as u32;
        let text = *pixel & 255; // how much of the pixel the letter covers
        let mix = |shift: u32| {
            let c = rgb >> shift & 255;
            ((c + (255 - c) * text / 255) * alpha / 256) << shift
        };
        *pixel = (255 * alpha / 256) << 24 | mix(16) | mix(8) | mix(0);
    }
    SelectObject(dc, old_font);
    DeleteObject(font);
    DeleteDC(dc);
    bmp
}

/// A project's own .ico file, drawn into a 32-bit bitmap.
unsafe fn icon_file(path: &str, size: i32) -> Option<HBITMAP> {
    let h = LoadImageW(
        null_mut(),
        w(path).as_ptr(),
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
    let px = core::slice::from_raw_parts_mut(bits, (size * size) as usize);
    if px.iter().all(|p| p >> 24 == 0) {
        for p in px.iter_mut().filter(|p| **p != 0) {
            *p |= 0xFF00_0000; // icon without alpha channel
        }
    }
    DeleteDC(dc);
    Some(bmp)
}

/// The bitmap for a project's menu row. Gray means not installed.
pub unsafe fn project(p: &Project, dir: &str, installed: bool, size: i32) -> HBITMAP {
    if installed {
        if let Some(bmp) = p
            .icon
            .as_deref()
            .and_then(|i| icon_file(&join(dir, i), size))
        {
            return bmp;
        }
    }
    let letter = p.name.encode_utf16().find(|c| IsCharAlphaNumericW(*c) != 0);
    let letter = match letter.unwrap_or(b'?' as u16) {
        c @ 97..=122 => c - 32, // a-z to A-Z
        c => c,
    };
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
    let instance = GetModuleHandleW(core::ptr::null());
    LoadImageW(
        instance,
        core::ptr::without_provenance(ICON_ID),
        IMAGE_ICON,
        size,
        size,
        LR_DEFAULTCOLOR,
    )
}
