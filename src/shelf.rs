//! The Shelf: files dropped on the notch wait there to be dragged out again.
//! It keeps references to the files, never copies or moves them.

use std::path::{Path, PathBuf};
use windows::core::{implement, Interface, Ref, Result, BOOL, HRESULT, HSTRING};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::{MK_LBUTTON, MODIFIERKEYS_FLAGS};
use windows::Win32::UI::Shell::*;

pub const MAX_VISIBLE: usize = 10;

// Tile grid in canvas DIPs (open notch spans x 20..380).
pub const COLS: usize = 5;
pub const TILE_W: f32 = 60.0;
pub const TILE_H: f32 = 60.0;
const GAP: f32 = 6.0;
const GRID_X: f32 = 20.0 + (360.0 - (COLS as f32 * TILE_W + (COLS - 1) as f32 * GAP)) / 2.0;
pub const GRID_Y: f32 = 42.0;
pub const ROW_H: f32 = TILE_H + 4.0;

/// Top-left corner of tile `i`.
pub fn tile_pos(i: usize) -> (f32, f32) {
    let (col, row) = (i % COLS, i / COLS);
    (GRID_X + col as f32 * (TILE_W + GAP), GRID_Y + row as f32 * ROW_H)
}

/// Index of the visible tile under a point, if any.
pub fn tile_at(x: f32, y: f32, count: usize) -> Option<usize> {
    (0..count.min(MAX_VISIBLE)).find(|&i| {
        let (tx, ty) = tile_pos(i);
        (tx..tx + TILE_W).contains(&x) && (ty..ty + TILE_H).contains(&y)
    })
}

fn store_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("shelf.txt"))
}

/// Paths saved from the last session that still exist.
pub fn load() -> Vec<String> {
    let Some(text) = store_path().and_then(|p| std::fs::read_to_string(p).ok()) else { return Vec::new() };
    text.lines().filter(|l| !l.is_empty() && Path::new(l).exists()).map(String::from).collect()
}

pub fn save(paths: &[String]) {
    let Some(p) = store_path() else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, paths.join("\n"));
}

/// Adds new paths at the front, skipping ones already on the shelf.
pub fn merge(shelf: &mut Vec<String>, dropped: Vec<String>) {
    for p in dropped.into_iter().rev() {
        shelf.retain(|q| !q.eq_ignore_ascii_case(&p));
        shelf.insert(0, p);
    }
}

pub fn file_name(path: &str) -> String {
    Path::new(path).file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| path.to_string())
}

fn hdrop_format() -> FORMATETC {
    FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    }
}

fn has_files(data: &IDataObject) -> bool {
    (unsafe { data.QueryGetData(&hdrop_format()) }) == S_OK
}

fn read_files(data: &IDataObject) -> Vec<String> {
    let mut out = Vec::new();
    unsafe {
        let Ok(mut medium) = data.GetData(&hdrop_format()) else { return out };
        let hdrop = HDROP(medium.u.hGlobal.0);
        for i in 0..DragQueryFileW(hdrop, u32::MAX, None) {
            let len = DragQueryFileW(hdrop, i, None) as usize;
            let mut buf = vec![0u16; len + 1];
            DragQueryFileW(hdrop, i, Some(&mut buf));
            out.push(String::from_utf16_lossy(&buf[..len]));
        }
        ReleaseStgMedium(&mut medium);
    }
    out
}

/// What the drop target reports back to the window.
pub enum DropEvent {
    Enter,
    Leave,
    Drop(Vec<String>),
}

#[implement(IDropTarget)]
struct Target {
    on_event: Box<dyn Fn(DropEvent)>,
    accept: std::cell::Cell<bool>,
}

impl Target_Impl {
    fn effect(&self, out: *mut DROPEFFECT) {
        // COPY tells the source to keep its file; the shelf only remembers where it is.
        let e = if self.accept.get() { DROPEFFECT_COPY } else { DROPEFFECT_NONE };
        if let Some(out) = unsafe { out.as_mut() } {
            *out = e;
        }
    }
}

impl IDropTarget_Impl for Target_Impl {
    fn DragEnter(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.accept.set(data.as_ref().is_some_and(has_files));
        if self.accept.get() {
            (self.on_event)(DropEvent::Enter);
        }
        self.effect(effect);
        Ok(())
    }

    fn DragOver(&self, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.effect(effect);
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        if self.accept.get() {
            (self.on_event)(DropEvent::Leave);
        }
        Ok(())
    }

    fn Drop(&self, data: Ref<IDataObject>, _keys: MODIFIERKEYS_FLAGS, _pt: &POINTL, effect: *mut DROPEFFECT) -> Result<()> {
        self.effect(effect);
        if self.accept.get() {
            let files = data.as_ref().map(read_files).unwrap_or_default();
            (self.on_event)(DropEvent::Drop(files));
        }
        Ok(())
    }
}

/// Registers the window as a file drop target. Needs OleInitialize on this thread.
pub fn register(hwnd: HWND, on_event: impl Fn(DropEvent) + 'static) -> Result<()> {
    let target: IDropTarget = Target { on_event: Box::new(on_event), accept: false.into() }.into();
    unsafe { RegisterDragDrop(hwnd, &target) }
}

#[implement(IDropSource)]
struct Source;

impl IDropSource_Impl for Source_Impl {
    fn QueryContinueDrag(&self, escape: BOOL, keys: MODIFIERKEYS_FLAGS) -> HRESULT {
        if escape.as_bool() {
            DRAGDROP_S_CANCEL
        } else if keys.0 & MK_LBUTTON.0 == 0 {
            DRAGDROP_S_DROP
        } else {
            S_OK
        }
    }

    fn GiveFeedback(&self, _effect: DROPEFFECT) -> HRESULT {
        DRAGDROP_S_USEDEFAULTCURSORS
    }
}

/// Drags a file out of the shelf, exactly like dragging it from Explorer.
/// Only COPY and LINK are offered so the original file is never moved away.
pub fn drag_out(path: &str) -> Result<()> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let data: IDataObject = item.BindToHandler(None, &BHID_DataObject)?;
        let source: IDropSource = Source.into();
        let mut effect = DROPEFFECT_NONE;
        let _ = DoDragDrop(&data, &source, DROPEFFECT_COPY | DROPEFFECT_LINK, &mut effect);
    }
    Ok(())
}

/// Shell icon or thumbnail for a file, as a premultiplied HBITMAP of `px` pixels.
pub fn file_image(path: &str, px: i32) -> Result<windows::Win32::Graphics::Gdi::HBITMAP> {
    unsafe {
        let item: IShellItem = SHCreateItemFromParsingName(&HSTRING::from(path), None)?;
        let factory: IShellItemImageFactory = item.cast()?;
        factory.GetImage(SIZE { cx: px, cy: px }, SIIGBF_RESIZETOFIT)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grid_hits() {
        let (x, y) = tile_pos(0);
        assert_eq!(tile_at(x + 1.0, y + 1.0, 3), Some(0));
        let (x, y) = tile_pos(6);
        assert_eq!(tile_at(x + 10.0, y + 10.0, 7), Some(6));
        assert_eq!(tile_at(x + 10.0, y + 10.0, 6), None);
        assert_eq!(tile_at(0.0, 0.0, 10), None);
        // The grid fits inside the open notch.
        let (lx, ly) = tile_pos(MAX_VISIBLE - 1);
        assert!(lx + TILE_W <= 380.0 && ly + TILE_H <= 196.0);
    }

    #[test]
    fn merge_dedups_newest_first() {
        let mut s = vec!["C:\\a.txt".to_string(), "C:\\b.txt".to_string()];
        merge(&mut s, vec!["C:\\c.txt".into(), "c:\\A.TXT".into()]);
        assert_eq!(s, vec!["C:\\c.txt", "c:\\A.TXT", "C:\\b.txt"]);
    }
}
