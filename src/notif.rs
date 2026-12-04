//! Windows notifications in the notch: every new toast another app shows is posted as "App: title".
//! Windows asks the user once for permission (Privacy > Notifications).
use std::collections::HashSet;
use std::sync::Mutex;
use std::time::Duration;
use windows::core::Result;
use windows::UI::Notifications::Management::{UserNotificationListener, UserNotificationListenerAccessStatus};
use windows::UI::Notifications::{KnownNotificationBindings, NotificationKinds, UserNotification};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Text of the newest notification and its app's logo (image bytes), read by the window when it gets `msg`.
pub static LAST: Mutex<(String, Option<Vec<u8>>)> = Mutex::new((String::new(), None));

pub fn spawn(hwnd: HWND, msg: u32) {
    let h = hwnd.0 as isize;
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        if let Err(e) = run(HWND(h as _), msg) {
            // No permission, or Windows refused the listener: the rest of the app keeps working.
            if let Some(p) = std::env::var_os("APPDATA").map(|a| std::path::PathBuf::from(a).join("Ilha").join("notif.log")) {
                let _ = std::fs::write(p, format!("{e:?}"));
            }
        }
    });
}

/// The app's logo as image bytes (PNG), when Windows has one for it.
fn logo(n: &UserNotification) -> Result<Vec<u8>> {
    let stream = n.AppInfo()?.DisplayInfo()?.GetLogo(windows::Foundation::Size { Width: 48.0, Height: 48.0 })?.OpenReadAsync()?.join()?;
    let len = stream.Size()? as u32;
    let reader = windows::Storage::Streams::DataReader::CreateDataReader(&stream)?;
    reader.LoadAsync(len)?.join()?;
    let mut buf = vec![0u8; len as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
}

/// Title and body of the notification ("Maria · chegando em 5 min").
fn describe(n: &UserNotification) -> Result<String> {
    let texts = n.Notification()?.Visual()?.GetBinding(&KnownNotificationBindings::ToastGeneric()?)?.GetTextElements()?;
    let lines: Vec<String> = texts.into_iter().filter_map(|t| t.Text().ok()).map(|t| t.to_string().split_whitespace().collect::<Vec<_>>().join(" ")).filter(|t| !t.is_empty()).take(2).collect();
    if lines.is_empty() {
        return Ok(n.AppInfo()?.DisplayInfo()?.DisplayName()?.to_string());
    }
    Ok(lines.join(" · "))
}

fn run(hwnd: HWND, msg: u32) -> Result<()> {
    let listener = UserNotificationListener::Current()?;
    if listener.RequestAccessAsync()?.join()? != UserNotificationListenerAccessStatus::Allowed {
        return Err(windows::Win32::Foundation::E_ACCESSDENIED.into());
    }
    let mut seen = HashSet::new();
    let mut first = true;
    loop {
        for n in listener.GetNotificationsAsync(NotificationKinds::Toast)?.join()? {
            // The ones already in the Action Center when the app starts are old news.
            if !seen.insert(n.Id()?) || first {
                continue;
            }
            if let Ok(text) = describe(&n) {
                *LAST.lock().unwrap() = (text, logo(&n).ok().filter(|b| !b.is_empty()));
                let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) };
            }
        }
        first = false;
        std::thread::sleep(Duration::from_secs(2));
    }
}
