//! Pomodoro: 25 min of focus, 5 min breaks, a 15 min break after every 4th session.
//! Today's finished sessions are kept in %APPDATA%\Ilha\focus.txt ("2026-12-04|3").
use std::path::PathBuf;
use std::time::{Duration, Instant};

const LEN: [u64; 3] = [25 * 60, 5 * 60, 15 * 60];
const LABELS: [&str; 3] = ["Foco", "Pausa curta", "Pausa longa"];

pub struct Focus {
    /// 0 focus, 1 short break, 2 long break.
    pub mode: usize,
    end: Option<Instant>,
    left: Duration,
    pub today: u32,
    day: String,
}

fn path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("focus.txt"))
}

pub fn today() -> String {
    let t = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    format!("{}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay)
}

impl Focus {
    pub fn new(day: &str, today: u32) -> Self {
        Focus { mode: 0, end: None, left: Duration::from_secs(LEN[0]), today, day: day.to_string() }
    }

    pub fn load() -> Self {
        let day = today();
        let saved = path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
        let n = saved.trim().split_once('|').filter(|(d, _)| *d == day).and_then(|(_, n)| n.parse().ok()).unwrap_or(0);
        Focus::new(&day, n)
    }

    fn save(&self) {
        if cfg!(test) {
            return;
        }
        let Some(p) = path() else { return };
        if let Some(d) = p.parent() {
            let _ = std::fs::create_dir_all(d);
        }
        let _ = std::fs::write(p, format!("{}|{}", self.day, self.today));
    }

    pub fn running(&self) -> bool {
        self.end.is_some()
    }

    pub fn label(&self) -> &'static str {
        LABELS[self.mode]
    }

    pub fn remaining(&self, now: Instant) -> Duration {
        self.end.map_or(self.left, |e| e.saturating_duration_since(now))
    }

    /// 0 at the start of the period, 1 when it ends.
    pub fn progress(&self, now: Instant) -> f32 {
        1.0 - self.remaining(now).as_secs_f32() / LEN[self.mode] as f32
    }

    pub fn toggle(&mut self, now: Instant) {
        match self.end.take() {
            Some(e) => self.left = e.saturating_duration_since(now),
            None => self.end = Some(now + self.left),
        }
    }

    pub fn reset(&mut self) {
        self.end = None;
        self.left = Duration::from_secs(LEN[self.mode]);
    }

    /// Call every second: when a period ends, moves to the next one (paused) and says what to do.
    pub fn tick(&mut self, now: Instant, day: &str) -> Option<&'static str> {
        if self.day != day {
            (self.day, self.today) = (day.to_string(), 0);
        }
        if now < self.end? {
            return None;
        }
        if self.mode == 0 {
            self.today += 1;
            self.save();
            self.mode = if self.today % 4 == 0 { 2 } else { 1 };
        } else {
            self.mode = 0;
        }
        self.reset();
        Some(if self.mode == 0 { "Pausa acabou: hora de focar" } else { "Foco concluído: faça uma pausa" })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cycle() {
        let t0 = Instant::now();
        let mut f = Focus::new("d", 3);
        assert_eq!(f.tick(t0, "d"), None);
        f.toggle(t0);
        assert_eq!(f.tick(t0 + Duration::from_secs(60), "d"), None);
        f.toggle(t0 + Duration::from_secs(60)); // pause with 24 min left
        assert_eq!(f.remaining(t0 + Duration::from_secs(999)), Duration::from_secs(24 * 60));
        f.toggle(t0); // resume, then let the period run out
        let end = t0 + Duration::from_secs(24 * 60);
        assert_eq!(f.tick(end, "d"), Some("Foco concluído: faça uma pausa"));
        assert_eq!((f.mode, f.today, f.running()), (2, 4, false)); // 4th session: long break
        f.toggle(end);
        assert!(f.tick(end + Duration::from_secs(15 * 60), "d").is_some());
        assert_eq!(f.mode, 0);
        f.tick(end, "next day");
        assert_eq!(f.today, 0);
    }
}
