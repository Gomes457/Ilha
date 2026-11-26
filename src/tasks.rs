//! To-do list, saved as plain text in %APPDATA%\Ilha\tasks.txt ("1|done" / "0|to do", one per line).
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Task {
    pub text: String,
    pub done: bool,
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("tasks.txt"))
}

fn parse(s: &str) -> Vec<Task> {
    s.lines()
        .filter_map(|l| {
            let (d, t) = l.split_once('|')?;
            (!t.trim().is_empty()).then(|| Task { text: t.to_string(), done: d == "1" })
        })
        .collect()
}

fn format(v: &[Task]) -> String {
    v.iter().map(|t| format!("{}|{}\n", t.done as u8, t.text.replace(['\n', '\r'], " "))).collect()
}

pub fn load() -> Vec<Task> {
    path().and_then(|p| std::fs::read_to_string(p).ok()).map(|s| parse(&s)).unwrap_or_default()
}

pub fn save(v: &[Task]) {
    let Some(p) = path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, format(v));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let v = vec![Task { text: "comprar pão | leite".into(), done: false }, Task { text: "estudar".into(), done: true }];
        assert_eq!(parse(&format(&v)), v);
        assert_eq!(parse("lixo\n0|  \n1|ok"), vec![Task { text: "ok".into(), done: true }]);
    }
}
