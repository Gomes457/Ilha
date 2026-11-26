use windows::core::{implement, Interface, Result, GUID};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Media::Audio::Endpoints::*;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_ALL};
use windows::Win32::System::Power::{RegisterPowerSettingNotification, POWERBROADCAST_SETTING};
use windows::Win32::System::Threading::{OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::WindowsAndMessaging::*;

/// Current brightness of the internal display, in percent (laptops only).
const GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS: GUID = GUID::from_u128(0x8ffee2c6_2d01_46be_adb9_398addc5b4ff);

pub const KIND_VOLUME: usize = 0;
pub const KIND_BRIGHTNESS: usize = 1;

/// Packs a HUD level into the LPARAM posted to the window: percent in the low byte, mute in bit 8.
pub fn pack(percent: f32, muted: bool) -> LPARAM {
    LPARAM((percent.clamp(0.0, 100.0).round() as isize) | ((muted as isize) << 8))
}

pub fn unpack(lp: LPARAM) -> (f32, bool) {
    ((lp.0 & 0xff) as f32 / 100.0, lp.0 & 0x100 != 0)
}

#[implement(IAudioEndpointVolumeCallback)]
struct VolumeWatcher {
    hwnd: isize,
    msg: u32,
}

impl IAudioEndpointVolumeCallback_Impl for VolumeWatcher_Impl {
    fn OnNotify(&self, data: *mut AUDIO_VOLUME_NOTIFICATION_DATA) -> Result<()> {
        if let Some(d) = unsafe { data.as_ref() } {
            let lp = pack(d.fMasterVolume * 100.0, d.bMuted.as_bool());
            let _ = unsafe { PostMessageW(Some(HWND(self.hwnd as _)), self.msg, WPARAM(KIND_VOLUME), lp) };
        }
        Ok(())
    }
}

/// Keep both values alive: dropping them unregisters the callback.
pub struct Volume {
    endpoint: IAudioEndpointVolume,
    callback: IAudioEndpointVolumeCallback,
}

impl Drop for Volume {
    fn drop(&mut self) {
        let _ = unsafe { self.endpoint.UnregisterControlChangeNotify(&self.callback) };
    }
}

// shortcut: follows the default output device at startup only; re-register on IMMNotificationClient::OnDefaultDeviceChanged if users switch outputs often.
pub fn watch_volume(hwnd: HWND, msg: u32) -> Result<Volume> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let device = devices.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let endpoint: IAudioEndpointVolume = device.Activate(CLSCTX_ALL, None)?;
        let callback: IAudioEndpointVolumeCallback = VolumeWatcher { hwnd: hwnd.0 as isize, msg }.into();
        endpoint.RegisterControlChangeNotify(&callback)?;
        Ok(Volume { endpoint, callback })
    }
}

thread_local! {
    static KEY_ENDPOINT: std::cell::RefCell<Option<IAudioEndpointVolume>> = const { std::cell::RefCell::new(None) };
}

thread_local! {
    static APP_VOL: std::cell::RefCell<(String, Option<std::time::Instant>, Vec<ISimpleAudioVolume>)> = std::cell::RefCell::new((String::new(), None, Vec::new()));
}

/// "Spotify.exe" / "Microsoft.ZuneMusic_8wekyb3d8bbwe!App" / "Chrome" -> lowercase stem to match an exe name.
fn app_stem(app: &str) -> String {
    let s = app.to_ascii_lowercase();
    let s = s.split(['!', '_']).next().unwrap_or("");
    let s = s.rsplit(['\\', '/']).next().unwrap_or("");
    s.trim_end_matches(".exe").rsplit('.').next().unwrap_or("").to_string()
}

fn exe_stem(pid: u32) -> Option<String> {
    unsafe {
        let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 260];
        let mut len = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(h, PROCESS_NAME_WIN32, windows::core::PWSTR(buf.as_mut_ptr()), &mut len);
        let _ = CloseHandle(h);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..len as usize]).to_ascii_lowercase();
        Some(path.rsplit('\\').next()?.trim_end_matches(".exe").to_string())
    }
}

/// Volume controls of every audio session the player app owns (Spotify has a few).
fn app_sessions(app: &str) -> Vec<ISimpleAudioVolume> {
    let stem = app_stem(app);
    if stem.is_empty() {
        return Vec::new();
    }
    let find = || -> Result<Vec<ISimpleAudioVolume>> {
        unsafe {
            let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
            let mgr: IAudioSessionManager2 = devices.GetDefaultAudioEndpoint(eRender, eConsole)?.Activate(CLSCTX_ALL, None)?;
            let list = mgr.GetSessionEnumerator()?;
            let mut out = Vec::new();
            for i in 0..list.GetCount()? {
                let Ok(c) = list.GetSession(i) else { continue };
                let Ok(c2) = c.cast::<IAudioSessionControl2>() else { continue };
                let pid = c2.GetProcessId().unwrap_or(0);
                if pid != 0 && exe_stem(pid).is_some_and(|e| e == stem || (e.len() >= 4 && stem.contains(&e))) {
                    if let Ok(v) = c.cast::<ISimpleAudioVolume>() {
                        out.push(v);
                    }
                }
            }
            Ok(out)
        }
    };
    APP_VOL.with(|c| {
        let mut c = c.borrow_mut();
        // Sessions come and go (a new song can open one), so look again every couple of seconds.
        if c.0 != app || c.1.is_none_or(|t| t.elapsed().as_secs() >= 2) {
            *c = (app.to_string(), Some(std::time::Instant::now()), find().unwrap_or_default());
        }
        c.2.clone()
    })
}

/// Volume (0..1) and mute of the player app when Windows has its audio session, else of the whole output.
/// Spotifast plays through its own Spotify Connect device: its slider follows the Spotify volume,
/// not Windows' per-app mixer, so the notch drives that one.
fn connect_volume(app: &str) -> bool {
    app.to_ascii_lowercase().contains("spotifast") && crate::spotify::is_connected()
}

thread_local! {
    /// Level before muting a Connect device (it has no mute of its own).
    static UNMUTED: std::cell::Cell<f32> = const { std::cell::Cell::new(0.5) };
}

pub fn level(app: &str) -> Option<(f32, bool)> {
    if connect_volume(app) {
        if let Some(v) = crate::spotify::volume() {
            return Some((v, v <= 0.0));
        }
    }
    if let Some(v) = app_sessions(app).first() {
        unsafe { return Some((v.GetMasterVolume().ok()?, v.GetMute().ok()?.as_bool())) };
    }
    master_level()
}

pub fn set_level(app: &str, v: f32) {
    if connect_volume(app) {
        return crate::spotify::set_volume(v);
    }
    let s = app_sessions(app);
    if s.is_empty() {
        return set_master(v);
    }
    for x in s {
        unsafe {
            let _ = x.SetMute(false, std::ptr::null());
            let _ = x.SetMasterVolume(v.clamp(0.0, 1.0), std::ptr::null());
        }
    }
}

pub fn toggle_mute(app: &str) {
    let Some((lvl, muted)) = level(app) else { return };
    if connect_volume(app) {
        if muted {
            crate::spotify::set_volume(UNMUTED.get());
        } else {
            UNMUTED.set(lvl);
            crate::spotify::set_volume(0.0);
        }
        return;
    }
    let s = app_sessions(app);
    if s.is_empty() {
        return KEY_ENDPOINT.with(|e| {
            if let Some(ep) = e.borrow().as_ref() {
                let _ = unsafe { ep.SetMute(!muted, std::ptr::null()) };
            }
        });
    }
    for x in s {
        let _ = unsafe { x.SetMute(!muted, std::ptr::null()) };
    }
}

fn master_level() -> Option<(f32, bool)> {
    KEY_ENDPOINT.with(|e| {
        let ep = e.borrow().clone()?;
        unsafe { Some((ep.GetMasterVolumeLevelScalar().ok()?, ep.GetMute().ok()?.as_bool())) }
    })
}

/// Sets the master volume (unmuting, like Windows does when the level changes).
fn set_master(v: f32) {
    KEY_ENDPOINT.with(|e| {
        if let Some(ep) = e.borrow().as_ref() {
            unsafe {
                let _ = ep.SetMute(false, std::ptr::null());
                let _ = ep.SetMasterVolumeLevelScalar(v.clamp(0.0, 1.0), std::ptr::null());
            }
        }
    });
}

/// Takes over the volume keys so Windows never opens its own volume flyout; our HUD shows instead.
/// The low-level hook runs on the calling thread, which must pump messages.
pub fn take_volume_keys(v: &Volume) -> Result<HHOOK> {
    KEY_ENDPOINT.with(|e| *e.borrow_mut() = Some(v.endpoint.clone()));
    unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(key_proc), None, 0) }
}

unsafe extern "system" fn key_proc(code: i32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        let k = &*(lp.0 as *const KBDLLHOOKSTRUCT);
        let vk = VIRTUAL_KEY(k.vkCode as u16);
        if matches!(vk, VK_VOLUME_UP | VK_VOLUME_DOWN | VK_VOLUME_MUTE) {
            let down = matches!(wp.0 as u32, WM_KEYDOWN | WM_SYSKEYDOWN);
            let took = KEY_ENDPOINT.with(|e| {
                let Some(ep) = e.borrow().clone() else { return false };
                if down {
                    let muted = ep.GetMute().map(|m| m.as_bool()).unwrap_or(false);
                    let _ = match vk {
                        VK_VOLUME_MUTE => ep.SetMute(!muted, std::ptr::null()),
                        // Like Windows: changing the level also unmutes.
                        VK_VOLUME_UP => ep.SetMute(false, std::ptr::null()).and(ep.VolumeStepUp(std::ptr::null())),
                        _ => ep.SetMute(false, std::ptr::null()).and(ep.VolumeStepDown(std::ptr::null())),
                    };
                }
                true
            });
            if took {
                return LRESULT(1);
            }
        }
    }
    CallNextHookEx(None, code, wp, lp)
}

/// Windows answers the registration with the current value, then sends WM_POWERBROADCAST on each change.
pub fn watch_brightness(hwnd: HWND) {
    let _ = unsafe {
        RegisterPowerSettingNotification(HANDLE(hwnd.0), &GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS, DEVICE_NOTIFY_WINDOW_HANDLE)
    };
}

/// Brightness percent from a WM_POWERBROADCAST/PBT_POWERSETTINGCHANGE payload, if it is ours.
pub fn brightness_from(lp: LPARAM) -> Option<f32> {
    let s = unsafe { (lp.0 as *const POWERBROADCAST_SETTING).as_ref()? };
    if s.PowerSetting != GUID_VIDEO_CURRENT_MONITOR_BRIGHTNESS || s.DataLength < 4 {
        return None;
    }
    let v = unsafe { std::ptr::read_unaligned(s.Data.as_ptr() as *const u32) };
    Some(v.min(100) as f32 / 100.0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stems() {
        assert_eq!(app_stem("Spotify.exe"), "spotify");
        assert_eq!(app_stem("Chrome"), "chrome");
        assert_eq!(app_stem("SpotifyAB.SpotifyMusic_zpdnekdrzrea0!Spotify"), "spotifymusic");
    }

    #[test]
    fn pack_roundtrip() {
        assert_eq!(unpack(pack(37.4, false)), (0.37, false));
        assert_eq!(unpack(pack(100.0, true)), (1.0, true));
        assert_eq!(unpack(pack(-5.0, false)), (0.0, false));
    }
}
