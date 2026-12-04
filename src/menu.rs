//! The tray menu, owner-drawn in the app's own look: black, rounded, orange accents, chunky title font.

use std::cell::Cell;
use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_BORDER_COLOR, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::DataExchange::*;
use windows::Win32::System::LibraryLoader::GetModuleFileNameW;
use windows::Win32::System::Memory::{GlobalLock, GlobalUnlock};
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Controls::{DRAWITEMSTRUCT, MEASUREITEMSTRUCT, ODS_SELECTED, ODT_MENU};
use windows::Win32::UI::WindowsAndMessaging::*;

pub const QUIT: u32 = 1;
pub const SPOTIFY_CONNECT: u32 = 10;
pub const SPOTIFY_DISCONNECT: u32 = 11;
pub const STARTUP: u32 = 12;
pub const OCR: u32 = 13;
pub const MIC: u32 = 14;
pub const MIC_MUTE: u32 = 15;
pub const MIC_GAIN: u32 = 16;
const MIC_FILTERS: u32 = 17;
/// "Filtros" submenu items: FILTER_BASE + index into mic::FILTERS.
pub const FILTER_BASE: u32 = 30;
const SEPARATOR: u32 = 101;

// GDI colours are 0x00BBGGRR.
const BG: COLORREF = COLORREF(0x000C0D0E);
const HOVER: COLORREF = COLORREF(0x00142636);
const TEXT: COLORREF = COLORREF(0x00F4F4F4);
const LINE: COLORREF = COLORREF(0x00222222);
const ORANGE: COLORREF = COLORREF(0x001F8AFF);
const GOLD: COLORREF = COLORREF(0x003DC2FF);
const BORDER: COLORREF = COLORREF(0x00143A66);

thread_local! {
    /// Spotify connected / start with Windows, read while the menu draws itself.
    static STATE: Cell<(bool, bool)> = const { Cell::new((false, false)) };
}

/// Shows the menu at the cursor and returns the chosen command (0 if none).
/// Runs a modal loop: call it while no App borrow is held so the notch keeps animating.
pub unsafe fn show(hwnd: HWND, spotify_on: bool) -> u32 {
    STATE.set((spotify_on, startup_enabled()));
    let Ok(menu) = CreatePopupMenu() else { return 0 };
    let back = CreateSolidBrush(BG);
    let info = MENUINFO { cbSize: size_of::<MENUINFO>() as u32, fMask: MIM_BACKGROUND, hbrBack: back, ..Default::default() };
    let _ = SetMenuInfo(menu, &info);
    let spotify = if spotify_on { SPOTIFY_DISCONNECT } else { SPOTIFY_CONNECT };
    let filters = CreatePopupMenu().unwrap_or_default();
    let _ = SetMenuInfo(filters, &info);
    for i in 0..crate::mic::FILTERS.len() as u32 {
        let id = FILTER_BASE + i;
        let _ = AppendMenuW(filters, MF_OWNERDRAW, id as usize, PCWSTR(id as usize as *const u16));
    }
    for id in [OCR, MIC, MIC_MUTE, MIC_GAIN, MIC_FILTERS, spotify, STARTUP, SEPARATOR, QUIT] {
        let (flags, item) = match id {
            SEPARATOR => (MF_OWNERDRAW | MF_DISABLED, id as usize),
            MIC_FILTERS => (MF_OWNERDRAW | MF_POPUP, filters.0 as usize),
            _ => (MF_OWNERDRAW, id as usize),
        };
        // Owner-drawn items carry their id as item data; the text pointer is not read.
        let _ = AppendMenuW(menu, flags, item, PCWSTR(id as usize as *const u16));
    }
    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN, pt.x, pt.y, None, hwnd, None);
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);
    let _ = DeleteObject(back.into());
    cmd.0 as u32
}

/// WM_ENTERIDLE while the menu is up: round its window and give it an orange edge, like the notch.
pub unsafe fn style_window(wp: WPARAM, lp: LPARAM) {
    if wp.0 as u32 != MSGF_MENU {
        return;
    }
    let menu_wnd = HWND(lp.0 as _);
    let round = DWMWCP_ROUND;
    let _ = DwmSetWindowAttribute(menu_wnd, DWMWA_WINDOW_CORNER_PREFERENCE, &round as *const _ as _, size_of_val(&round) as u32);
    let _ = DwmSetWindowAttribute(menu_wnd, DWMWA_BORDER_COLOR, &BORDER as *const _ as _, size_of::<COLORREF>() as u32);
}

fn label(id: u32) -> String {
    if let Some(f) = id.checked_sub(FILTER_BASE).and_then(|i| crate::mic::FILTERS.get(i as usize)) {
        return f.to_string();
    }
    match id {
        SPOTIFY_CONNECT => "Conectar Spotify",
        SPOTIFY_DISCONNECT => "Desconectar Spotify",
        OCR => "Copiar texto da tela",
        MIC => "Música no microfone",
        MIC_MUTE => "Mutar mic na música",
        MIC_GAIN => return format!("Volume no mic: {}%", crate::mic::GAIN.load(std::sync::atomic::Ordering::Relaxed)),
        MIC_FILTERS => "Filtros",
        STARTUP => "Iniciar com o Windows",
        QUIT => "Sair",
        _ => "",
    }
    .to_string()
}

/// WM_MEASUREITEM for the tray menu; false if the message is not for a menu.
pub unsafe fn measure(lp: LPARAM, scale: f32) -> bool {
    let m = &mut *(lp.0 as *mut MEASUREITEMSTRUCT);
    if m.CtlType != ODT_MENU {
        return false;
    }
    let px = |v: f32| (v * scale).round() as u32;
    m.itemWidth = px(214.0);
    m.itemHeight = if m.itemData as u32 == SEPARATOR { px(11.0) } else { px(40.0) };
    true
}

unsafe fn with_brush(hdc: HDC, c: COLORREF, f: impl FnOnce()) {
    let brush = CreateSolidBrush(c);
    let old_b = SelectObject(hdc, brush.into());
    let old_p = SelectObject(hdc, GetStockObject(NULL_PEN));
    f();
    SelectObject(hdc, old_b);
    SelectObject(hdc, old_p);
    let _ = DeleteObject(brush.into());
}

unsafe fn round_rect(hdc: HDC, r: RECT, radius: i32, c: COLORREF) {
    with_brush(hdc, c, || {
        let _ = RoundRect(hdc, r.left, r.top, r.right, r.bottom, radius, radius);
    });
}

/// Thick round-capped strokes, for icons drawn as lines.
unsafe fn with_pen(hdc: HDC, width: i32, c: COLORREF, f: impl FnOnce()) {
    let brush = LOGBRUSH { lbStyle: BS_SOLID, lbColor: c, lbHatch: 0 };
    let pen = ExtCreatePen(PS_GEOMETRIC | PS_SOLID | PS_ENDCAP_ROUND | PS_JOIN_ROUND, width as u32, &brush, None);
    let old = SelectObject(hdc, pen.into());
    let old_b = SelectObject(hdc, GetStockObject(NULL_BRUSH));
    f();
    SelectObject(hdc, old);
    SelectObject(hdc, old_b);
    let _ = DeleteObject(pen.into());
}

/// Bold filled icons in the app's colours (same family as the notch icons).
unsafe fn draw_icon(hdc: HDC, id: u32, cx: i32, cy: i32, s: f32, on: bool) {
    let p = |x: f32, y: f32| POINT { x: cx + (x * s) as i32, y: cy + (y * s) as i32 };
    let c = if on { GOLD } else { ORANGE };
    match id {
        SPOTIFY_CONNECT | SPOTIFY_DISCONNECT => with_brush(hdc, c, || {
            let _ = Ellipse(hdc, p(-0.95, 0.0).x, p(0.0, 0.15).y, p(-0.05, 0.0).x, p(0.0, 0.95).y);
            let _ = Rectangle(hdc, p(-0.3, 0.0).x, p(0.0, -0.95).y, p(-0.05, 0.0).x, p(0.0, 0.55).y);
            let _ = Polygon(hdc, &[p(-0.3, -0.95), p(0.75, -0.6), p(0.75, -0.2), p(-0.3, -0.5)]);
        }),
        STARTUP => with_pen(hdc, (0.32 * s) as i32, c, || {
            let r = RECT { left: cx - (0.8 * s) as i32, top: cy - (0.75 * s) as i32, right: cx + (0.8 * s) as i32, bottom: cy + (0.85 * s) as i32 };
            let _ = Arc(hdc, r.left, r.top, r.right, r.bottom, p(0.5, -0.9).x, p(0.5, -0.9).y, p(-0.5, -0.9).x, p(-0.5, -0.9).y);
            let _ = MoveToEx(hdc, cx, cy - (0.95 * s) as i32, None);
            let _ = LineTo(hdc, cx, cy - (0.15 * s) as i32);
        }),
        OCR => with_pen(hdc, (0.3 * s) as i32, c, || {
            // Selection corners around a bold "T".
            for (x, y, dx, dy) in [(-0.9, -0.9, 1.0, 1.0), (0.9, -0.9, -1.0, 1.0), (-0.9, 0.9, 1.0, -1.0), (0.9, 0.9, -1.0, -1.0)] {
                let _ = MoveToEx(hdc, p(x, y + 0.45 * dy).x, p(x, y + 0.45 * dy).y, None);
                let _ = LineTo(hdc, p(x, y).x, p(x, y).y);
                let _ = LineTo(hdc, p(x + 0.45 * dx, y).x, p(x + 0.45 * dx, y).y);
            }
            let _ = MoveToEx(hdc, p(-0.35, -0.4).x, p(-0.35, -0.4).y, None);
            let _ = LineTo(hdc, p(0.35, -0.4).x, p(0.35, -0.4).y);
            let _ = MoveToEx(hdc, p(0.0, -0.4).x, p(0.0, -0.4).y, None);
            let _ = LineTo(hdc, p(0.0, 0.45).x, p(0.0, 0.45).y);
        }),
        MIC | MIC_MUTE | MIC_GAIN | MIC_FILTERS => {
            // A microphone: capsule, cradle and stand (struck through for "mute").
            with_brush(hdc, c, || {
                let _ = RoundRect(hdc, p(-0.32, 0.0).x, p(0.0, -0.95).y, p(0.32, 0.0).x, p(0.0, 0.2).y, (0.64 * s) as i32, (0.64 * s) as i32);
            });
            with_pen(hdc, (0.2 * s) as i32, c, || {
                let r = RECT { left: p(-0.62, 0.0).x, top: p(0.0, -0.45).y, right: p(0.62, 0.0).x, bottom: p(0.0, 0.5).y };
                let _ = Arc(hdc, r.left, r.top, r.right, r.bottom, p(-0.62, 0.0).x, p(0.0, 0.05).y, p(0.62, 0.0).x, p(0.0, 0.05).y);
                let _ = MoveToEx(hdc, cx, p(0.0, 0.5).y, None);
                let _ = LineTo(hdc, cx, p(0.0, 0.9).y);
                if id == MIC_MUTE {
                    let _ = MoveToEx(hdc, p(-0.8, -0.85).x, p(-0.8, -0.85).y, None);
                    let _ = LineTo(hdc, p(0.8, 0.85).x, p(0.8, 0.85).y);
                }
            });
        }
        QUIT => with_pen(hdc, (0.34 * s) as i32, c, || {
            let _ = MoveToEx(hdc, p(-0.6, -0.6).x, p(-0.6, -0.6).y, None);
            let _ = LineTo(hdc, p(0.6, 0.6).x, p(0.6, 0.6).y);
            let _ = MoveToEx(hdc, p(0.6, -0.6).x, p(0.6, -0.6).y, None);
            let _ = LineTo(hdc, p(-0.6, 0.6).x, p(-0.6, 0.6).y);
        }),
        _ => {}
    }
}

unsafe fn font(px: i32, weight: i32, face: PCWSTR) -> HFONT {
    CreateFontW(-px, 0, 0, 0, weight, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, face)
}

unsafe fn text(hdc: HDC, s: &str, mut r: RECT, f: HFONT, c: COLORREF) {
    let old = SelectObject(hdc, f.into());
    SetTextColor(hdc, c);
    let mut w: Vec<u16> = s.encode_utf16().collect();
    DrawTextW(hdc, &mut w, &mut r, DT_LEFT | DT_SINGLELINE | DT_VCENTER | DT_NOPREFIX);
    SelectObject(hdc, old);
}

/// WM_DRAWITEM for the tray menu; false if the message is not for a menu.
pub unsafe fn draw(lp: LPARAM, scale: f32) -> bool {
    let d = &*(lp.0 as *const DRAWITEMSTRUCT);
    if d.CtlType != ODT_MENU {
        return false;
    }
    let px = |v: f32| (v * scale).round() as i32;
    let (hdc, rc, id) = (d.hDC, d.rcItem, d.itemData as u32);
    let back = CreateSolidBrush(BG);
    FillRect(hdc, &rc, back);
    let _ = DeleteObject(back.into());
    SetBkMode(hdc, TRANSPARENT);
    if id == SEPARATOR {
        let mid = (rc.top + rc.bottom) / 2;
        round_rect(hdc, RECT { left: rc.left + px(14.0), top: mid, right: rc.right - px(14.0), bottom: mid + px(1.5).max(1) }, 0, LINE);
        return true;
    }
    let selected = d.itemState.0 & ODS_SELECTED.0 != 0;
    if selected {
        let r = RECT { left: rc.left + px(6.0), top: rc.top + px(3.0), right: rc.right - px(6.0), bottom: rc.bottom - px(3.0) };
        round_rect(hdc, r, px(14.0), HOVER);
    }
    let cy = (rc.top + rc.bottom) / 2;
    draw_icon(hdc, id, rc.left + px(28.0), cy, 8.0 * scale, selected);
    let f = font(px(14.0), 400, w!("GROBOLD"));
    text(hdc, &label(id), RECT { left: rc.left + px(48.0), ..rc }, f, TEXT);
    let _ = DeleteObject(f.into());
    if id >= FILTER_BASE && id - FILTER_BASE == crate::mic::FILTER.load(std::sync::atomic::Ordering::Relaxed) {
        // Dot on the chosen filter.
        let k = px(10.0);
        round_rect(hdc, RECT { left: rc.right - px(26.0), top: cy - k / 2, right: rc.right - px(26.0) + k, bottom: cy + k / 2 }, k, ORANGE);
    }
    if matches!(id, STARTUP | MIC | MIC_MUTE) {
        // Pill switch, orange when on.
        let on = match id {
            MIC => crate::mic::ENABLED.load(std::sync::atomic::Ordering::Relaxed),
            MIC_MUTE => crate::mic::MUTE_MIC.load(std::sync::atomic::Ordering::Relaxed),
            _ => STATE.get().1,
        };
        let sw = RECT { left: rc.right - px(48.0), top: cy - px(9.0), right: rc.right - px(16.0), bottom: cy + px(9.0) };
        round_rect(hdc, sw, px(18.0), if on { ORANGE } else { LINE });
        let k = px(14.0);
        let kx = if on { sw.right - px(2.0) - k } else { sw.left + px(2.0) };
        round_rect(hdc, RECT { left: kx, top: cy - k / 2, right: kx + k, bottom: cy + k / 2 }, k, TEXT);
    }
    true
}

const RUN: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

pub fn startup_enabled() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, RUN, w!("Ilha"), RRF_RT_REG_SZ, None, None, None).is_ok() }
}

pub fn set_startup(on: bool) {
    unsafe {
        if on {
            let mut buf = [0u16; 1024];
            let n = GetModuleFileNameW(None, &mut buf) as usize;
            let value: Vec<u16> = format!("\"{}\"", String::from_utf16_lossy(&buf[..n])).encode_utf16().chain([0]).collect();
            let _ = RegSetKeyValueW(HKEY_CURRENT_USER, RUN, w!("Ilha"), REG_SZ.0, Some(value.as_ptr() as _), (value.len() * 2) as u32);
        } else {
            let _ = RegDeleteKeyValueW(HKEY_CURRENT_USER, RUN, w!("Ilha"));
        }
    }
}

/// Plain text currently on the clipboard.
pub fn clipboard_text(hwnd: HWND) -> Option<String> {
    unsafe {
        OpenClipboard(Some(hwnd)).ok()?;
        let text = GetClipboardData(13 /* CF_UNICODETEXT */).ok().and_then(|h| {
            let p = GlobalLock(HGLOBAL(h.0)) as *const u16;
            if p.is_null() {
                return None;
            }
            let len = (0..).take_while(|&i| *p.add(i) != 0).count();
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p, len));
            let _ = GlobalUnlock(HGLOBAL(h.0));
            Some(s)
        });
        let _ = CloseClipboard();
        text
    }
}
