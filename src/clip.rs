//! Clipboard history: the last texts copied, newest first, saved encrypted (DPAPI, only this Windows
//! user can read it) in %APPDATA%\Ilha\clipboard.bin.
use std::path::PathBuf;
use windows::core::w;
use windows::Win32::System::DataExchange::{IsClipboardFormatAvailable, RegisterClipboardFormatW};

pub const MAX: usize = 50;
/// Longer copies are kept whole up to this many characters (a page of text, not a whole book).
const MAX_CHARS: usize = 20_000;

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("clipboard.bin"))
}

pub fn load() -> Vec<String> {
    let Some(bytes) = path().and_then(|p| std::fs::read(p).ok()) else { return Vec::new() };
    let Some(plain) = crate::spotify::dpapi(&bytes, false) else { return Vec::new() };
    String::from_utf8_lossy(&plain).split('\0').filter(|s| !s.is_empty()).take(MAX).map(str::to_string).collect()
}

pub fn save(v: &[String]) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    if let Some(data) = crate::spotify::dpapi(v.join("\0").as_bytes(), true) {
        let _ = std::fs::write(p, data);
    }
}

/// Puts `text` on top (moving it up if it was already there); false if nothing changed.
pub fn push(v: &mut Vec<String>, text: String) -> bool {
    let text: String = text.replace('\0', "").chars().take(MAX_CHARS).collect();
    if text.trim().is_empty() || v.first() == Some(&text) {
        return false;
    }
    v.retain(|s| *s != text);
    v.insert(0, text);
    v.truncate(MAX);
    true
}

/// Password managers and private windows mark their copies as "don't record"; respect that.
pub fn excluded() -> bool {
    unsafe {
        [w!("ExcludeClipboardContentFromMonitorProcessing"), w!("CanIncludeInClipboardHistory")]
            .into_iter()
            .any(|f| IsClipboardFormatAvailable(RegisterClipboardFormatW(f)).is_ok())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history() {
        let mut v = Vec::new();
        assert!(push(&mut v, "a".into()));
        assert!(push(&mut v, "b".into()));
        assert!(!push(&mut v, "b".into()) && !push(&mut v, "  ".into()));
        assert!(push(&mut v, "a".into()));
        assert_eq!(v, vec!["a", "b"]);
        for i in 0..60 {
            push(&mut v, i.to_string());
        }
        assert_eq!(v.len(), MAX);
        assert_eq!(v[0], "59");
    }
}
