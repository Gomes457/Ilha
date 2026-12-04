//! "Copiar texto da tela": freezes the screen, the user drags a box, Windows OCR reads it into the clipboard.
use std::cell::RefCell;
use windows::core::*;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::DataWriter;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::DataExchange::{CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::UI::Input::KeyboardAndMouse::{ReleaseCapture, SetCapture, VK_ESCAPE};
use windows::Win32::UI::WindowsAndMessaging::*;

const CF_UNICODETEXT: u32 = 13;

struct Shot {
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    w: i32,
    h: i32,
    from: Option<POINT>,
    to: POINT,
    notify: (isize, u32),
}

thread_local! {
    static SHOT: RefCell<Option<Shot>> = const { RefCell::new(None) };
}

/// Captures the screen and opens the selection overlay. When done, posts `msg` to `notify` with
/// WPARAM 1 if text was copied, 0 if none was found (nothing is posted on Esc).
pub unsafe fn start(notify: HWND, msg: u32) {
    if SHOT.with(|s| s.borrow().is_some()) {
        return;
    }
    // shortcut: primary monitor only; use SM_XVIRTUALSCREEN & co. if multi-monitor users ask.
    let (w, h) = (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN));
    let screen = GetDC(None);
    let dc = CreateCompatibleDC(Some(screen));
    let bmp = CreateCompatibleBitmap(screen, w, h);
    let old = SelectObject(dc, bmp.into());
    let _ = BitBlt(dc, 0, 0, w, h, Some(screen), 0, 0, SRCCOPY);
    ReleaseDC(None, screen);
    SHOT.with(|s| *s.borrow_mut() = Some(Shot { dc, bmp, old, w, h, from: None, to: POINT::default(), notify: (notify.0 as isize, msg) }));

    let hinst: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
    let class = w!("IlhaOcr");
    RegisterClassW(&WNDCLASSW {
        lpfnWndProc: Some(proc_),
        hInstance: hinst,
        lpszClassName: class,
        hCursor: LoadCursorW(None, IDC_CROSS).unwrap_or_default(),
        ..Default::default()
    }); // fails harmlessly when already registered
    if let Ok(hwnd) = CreateWindowExW(WS_EX_TOPMOST | WS_EX_TOOLWINDOW, class, w!("Ilha"), WS_POPUP | WS_VISIBLE, 0, 0, w, h, None, None, Some(hinst), None) {
        let _ = SetForegroundWindow(hwnd);
    } else {
        finish(HWND::default(), None);
    }
}

fn sel(a: POINT, b: POINT) -> RECT {
    RECT { left: a.x.min(b.x), top: a.y.min(b.y), right: a.x.max(b.x), bottom: a.y.max(b.y) }
}

unsafe fn paint(hwnd: HWND) {
    let mut ps = PAINTSTRUCT::default();
    let hdc = BeginPaint(hwnd, &mut ps);
    SHOT.with(|s| {
        let Some(s) = s.borrow().as_ref().map(|s| (s.dc, s.w, s.h, s.from.map(|f| sel(f, s.to)))) else { return };
        let (src, w, h, r) = s;
        // Drawn off-screen first so dragging does not flicker.
        let back = CreateCompatibleDC(Some(hdc));
        let bb = CreateCompatibleBitmap(hdc, w, h);
        let old = SelectObject(back, bb.into());
        let _ = BitBlt(back, 0, 0, w, h, Some(src), 0, 0, SRCCOPY);
        if let Some(r) = r {
            let brush = LOGBRUSH { lbStyle: BS_SOLID, lbColor: COLORREF(0x001F8AFF), lbHatch: 0 };
            let pen = ExtCreatePen(PS_GEOMETRIC | PS_SOLID, 3, &brush, None);
            let op = SelectObject(back, pen.into());
            let ob = SelectObject(back, GetStockObject(NULL_BRUSH));
            let _ = Rectangle(back, r.left, r.top, r.right, r.bottom);
            SelectObject(back, op);
            SelectObject(back, ob);
            let _ = DeleteObject(pen.into());
        }
        let _ = BitBlt(hdc, 0, 0, w, h, Some(back), 0, 0, SRCCOPY);
        SelectObject(back, old);
        let _ = DeleteObject(bb.into());
        let _ = DeleteDC(back);
    });
    let _ = EndPaint(hwnd, &ps);
}

/// Closes the overlay; with a selection, reads its pixels and runs OCR on a worker thread.
unsafe fn finish(hwnd: HWND, r: Option<RECT>) {
    let Some(s) = SHOT.with(|s| s.borrow_mut().take()) else { return };
    let r = r.filter(|r| r.right - r.left > 4 && r.bottom - r.top > 4);
    let pixels = r.map(|r| {
        let (w, h) = (r.right - r.left, r.bottom - r.top);
        let dc = CreateCompatibleDC(Some(s.dc));
        let bmp = CreateCompatibleBitmap(s.dc, w, h);
        let old = SelectObject(dc, bmp.into());
        let _ = BitBlt(dc, 0, 0, w, h, Some(s.dc), r.left, r.top, SRCCOPY);
        SelectObject(dc, old);
        let mut info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
            ..Default::default()
        };
        let mut px = vec![0u8; (w * h * 4) as usize];
        GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
        let _ = DeleteObject(bmp.into());
        let _ = DeleteDC(dc);
        for a in px.iter_mut().skip(3).step_by(4) {
            *a = 255;
        }
        (px, w, h)
    });
    SelectObject(s.dc, s.old);
    let _ = DeleteObject(s.bmp.into());
    let _ = DeleteDC(s.dc);
    if !hwnd.is_invalid() {
        let _ = DestroyWindow(hwnd);
    }
    let Some((px, w, h)) = pixels else { return };
    let (notify, msg) = s.notify;
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let text = read(px, w, h).unwrap_or_default();
        let ok = !text.trim().is_empty() && unsafe { copy(&text) };
        let _ = unsafe { PostMessageW(Some(HWND(notify as _)), msg, WPARAM(ok as usize), LPARAM(0)) };
    });
}

fn read(px: Vec<u8>, w: i32, h: i32) -> Result<String> {
    let writer = DataWriter::new()?;
    writer.WriteBytes(&px)?;
    let bmp = SoftwareBitmap::CreateCopyFromBuffer(&writer.DetachBuffer()?, BitmapPixelFormat::Bgra8, w, h)?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()?;
    let result = engine.RecognizeAsync(&bmp)?.join()?;
    let lines: Vec<String> = result.Lines()?.into_iter().filter_map(|l| l.Text().ok().map(|t| t.to_string())).collect();
    Ok(lines.join("\n"))
}

pub unsafe fn copy(text: &str) -> bool {
    let w: Vec<u16> = text.encode_utf16().chain([0]).collect();
    if OpenClipboard(None).is_err() {
        return false;
    }
    let _ = EmptyClipboard();
    let ok = (|| -> Option<()> {
        let mem = GlobalAlloc(GMEM_MOVEABLE, w.len() * 2).ok()?;
        let p = GlobalLock(mem) as *mut u16;
        if p.is_null() {
            return None;
        }
        std::ptr::copy_nonoverlapping(w.as_ptr(), p, w.len());
        let _ = GlobalUnlock(mem);
        SetClipboardData(CF_UNICODETEXT, Some(HANDLE(mem.0))).ok().map(|_| ())
    })()
    .is_some();
    let _ = CloseClipboard();
    ok
}

extern "system" fn proc_(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let pt = POINT { x: (lp.0 & 0xffff) as i16 as i32, y: ((lp.0 >> 16) & 0xffff) as i16 as i32 };
    unsafe {
        match msg {
            WM_PAINT => paint(hwnd),
            WM_ERASEBKGND => return LRESULT(1),
            WM_LBUTTONDOWN => {
                SHOT.with(|s| {
                    if let Some(s) = s.borrow_mut().as_mut() {
                        (s.from, s.to) = (Some(pt), pt);
                    }
                });
                SetCapture(hwnd);
            }
            WM_MOUSEMOVE => {
                let dragging = SHOT.with(|s| s.borrow_mut().as_mut().filter(|s| s.from.is_some()).map(|s| s.to = pt).is_some());
                if dragging {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
            }
            WM_LBUTTONUP => {
                let _ = ReleaseCapture();
                let r = SHOT.with(|s| s.borrow().as_ref().and_then(|s| s.from.map(|f| sel(f, pt))));
                finish(hwnd, r);
            }
            WM_RBUTTONUP => finish(hwnd, None),
            WM_KEYDOWN if wp.0 == VK_ESCAPE.0 as usize => finish(hwnd, None),
            _ => return DefWindowProcW(hwnd, msg, wp, lp),
        }
    }
    LRESULT(0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn selection_any_direction() {
        let r = sel(POINT { x: 50, y: 10 }, POINT { x: 20, y: 40 });
        assert_eq!((r.left, r.top, r.right, r.bottom), (20, 10, 50, 40));
    }

    /// Renders text with GDI and reads it back through Windows OCR (needs an OCR language installed).
    #[test]
    fn reads_rendered_text() {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let (w, h) = (420, 60);
            let screen = GetDC(None);
            let dc = CreateCompatibleDC(Some(screen));
            let bmp = CreateCompatibleBitmap(screen, w, h);
            ReleaseDC(None, screen);
            let old = SelectObject(dc, bmp.into());
            let white = CreateSolidBrush(COLORREF(0xFFFFFF));
            FillRect(dc, &RECT { left: 0, top: 0, right: w, bottom: h }, white);
            let font = CreateFontW(-32, 0, 0, 0, 700, 0, 0, 0, DEFAULT_CHARSET, OUT_DEFAULT_PRECIS, CLIP_DEFAULT_PRECIS, CLEARTYPE_QUALITY, 0, w!("Segoe UI"));
            SelectObject(dc, font.into());
            let text: Vec<u16> = "Ilha copia texto 123".encode_utf16().collect();
            let _ = TextOutW(dc, 10, 10, &text);
            SelectObject(dc, old);
            let mut info = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, ..Default::default() },
                ..Default::default()
            };
            let mut px = vec![0u8; (w * h * 4) as usize];
            GetDIBits(dc, bmp, 0, h as u32, Some(px.as_mut_ptr() as _), &mut info, DIB_RGB_COLORS);
            for a in px.iter_mut().skip(3).step_by(4) {
                *a = 255;
            }
            let got = read(px, w, h).unwrap();
            assert!(got.contains("copia") && got.contains("123"), "{got}");
        }
    }
}
