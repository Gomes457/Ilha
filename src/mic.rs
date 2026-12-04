#![allow(non_snake_case)] // IPolicyConfig keeps the Windows method names.
//! "Música no microfone": mixes the player's audio (only that app, so voice-chat friends never hear
//! themselves back) with the real microphone into VB-CABLE. Apps that use "CABLE Output" as their
//! microphone then hear the song. Optionally the real mic is muted while the song is audible.

use std::sync::atomic::{AtomicBool, AtomicU32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Sender};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use windows::core::{implement, interface, IUnknown, IUnknown_Vtbl, Interface, Ref, Result, GUID, HRESULT, PCWSTR};
use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, IAgileObject, BLOB, CLSCTX_ALL, COINIT_MULTITHREADED, STGM_READ};
use windows::Win32::System::Diagnostics::ToolHelp::*;
use windows::Win32::System::Variant::VT_BLOB;

pub static ENABLED: AtomicBool = AtomicBool::new(false);
/// Mute the real microphone while the song is audible.
pub static MUTE_MIC: AtomicBool = AtomicBool::new(true);
/// Song volume sent to the mic, in percent (only the call hears it; your headphones are untouched).
pub static GAIN: AtomicU32 = AtomicU32::new(300);
/// The steps the tray menu cycles through.
pub const GAINS: [u32; 8] = [100, 200, 300, 400, 600, 800, 1000, 1500];
/// Effect on the song: 0 none, 1 "estourado" (distorted), 2 bass boost, 3 radio, 4 echo.
pub static FILTER: AtomicU32 = AtomicU32::new(0);
pub const FILTERS: [&str; 5] = ["Nenhum", "Estourado", "Grave forte", "Rádio", "Eco"];
/// Media session app id of the player ("spotifast.exe", "Spotify.exe", "chrome"...).
static PLAYER: Mutex<String> = Mutex::new(String::new());

const RATE: u32 = 48_000;
/// 100 ms of stereo samples: buffers never queue more than this, so the voice stays in sync.
const MAX_QUEUE: usize = (RATE as usize / 10) * 2;

fn settings_path() -> Option<std::path::PathBuf> {
    Some(std::path::PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("mic.txt"))
}

pub fn load() {
    let s = settings_path().and_then(|p| std::fs::read_to_string(p).ok()).unwrap_or_default();
    ENABLED.store(s.contains("enabled=1"), Relaxed);
    MUTE_MIC.store(!s.contains("mute=0"), Relaxed);
    if let Some(v) = s.lines().find_map(|l| l.strip_prefix("voice=")) {
        *VOICE.lock().unwrap() = v.trim().to_string();
    }
    if let Some(g) = s.lines().find_map(|l| l.strip_prefix("gain=")?.trim().parse::<u32>().ok()) {
        GAIN.store(g.clamp(100, 1500), Relaxed);
    }
    if let Some(f) = s.lines().find_map(|l| l.strip_prefix("filter=")?.trim().parse::<u32>().ok()) {
        FILTER.store(f.min(FILTERS.len() as u32 - 1), Relaxed);
    }
}

fn save() {
    let Some(p) = settings_path() else { return };
    if let Some(d) = p.parent() {
        let _ = std::fs::create_dir_all(d);
    }
    let _ = std::fs::write(p, format!("enabled={}\nmute={}\ngain={}\nfilter={}\nvoice={}\n", ENABLED.load(Relaxed) as u8, MUTE_MIC.load(Relaxed) as u8, GAIN.load(Relaxed), FILTER.load(Relaxed), VOICE.lock().unwrap()));
}

/// Windows' (undocumented but stable since Vista) interface to change the default audio device,
/// the same one the Sound settings page uses.
#[interface("f8679f50-850a-41cf-9c72-430f290290c8")]
unsafe trait IPolicyConfig: IUnknown {
    fn GetMixFormat(&self) -> HRESULT;
    fn GetDeviceFormat(&self) -> HRESULT;
    fn ResetDeviceFormat(&self) -> HRESULT;
    fn SetDeviceFormat(&self) -> HRESULT;
    fn GetProcessingPeriod(&self) -> HRESULT;
    fn SetProcessingPeriod(&self) -> HRESULT;
    fn GetShareMode(&self) -> HRESULT;
    fn SetShareMode(&self) -> HRESULT;
    fn GetPropertyValue(&self) -> HRESULT;
    fn SetPropertyValue(&self) -> HRESULT;
    fn SetDefaultEndpoint(&self, id: PCWSTR, role: ERole) -> HRESULT;
}

const POLICY_CONFIG_CLIENT: GUID = GUID::from_u128(0x870af99c_171d_4f9e_af0d_e63df40c2bc9);

/// Makes the recording device named like `pattern` the Windows default (all roles).
fn set_default_mic(pattern: &str) -> bool {
    unsafe {
        let Ok(devices) = CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) else { return false };
        let Some((d, _)) = endpoints(&devices, eCapture).into_iter().find(|(_, n)| n == pattern || n.contains(pattern)) else { return false };
        let (Ok(id), Ok(policy)) = (d.GetId(), CoCreateInstance::<_, IPolicyConfig>(&POLICY_CONFIG_CLIENT, None, CLSCTX_ALL)) else { return false };
        [eConsole, eMultimedia, eCommunications].into_iter().all(|role| policy.SetDefaultEndpoint(PCWSTR(id.0), role).is_ok())
    }
}

/// The real microphone the voice comes from (the default one before Ilha switched to the cable).
static VOICE: Mutex<String> = Mutex::new(String::new());

/// Turning it on makes "CABLE Output" the default microphone, so any app or site that just uses
/// "the default mic" (Instagram, Discord on Default...) gets the mix; turning it off puts the real mic back.
pub fn set_enabled(on: bool) {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    if on {
        if let Ok(devices) = unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) } {
            if let Ok(d) = unsafe { devices.GetDefaultAudioEndpoint(eCapture, eConsole) } {
                let n = name(&d);
                if !is_cable(&n) {
                    *VOICE.lock().unwrap() = n;
                }
            }
        }
        set_default_mic("CABLE Output");
    } else {
        let voice = VOICE.lock().unwrap().clone();
        if !voice.is_empty() {
            set_default_mic(&voice);
        }
    }
    ENABLED.store(on, Relaxed);
    save();
}

pub fn set_mute_mic(on: bool) {
    MUTE_MIC.store(on, Relaxed);
    save();
}

pub fn set_filter(f: u32) {
    FILTER.store(f, Relaxed);
    save();
}

/// Next volume step (wraps from the top back to 100%).
pub fn next_gain() {
    let g = GAIN.load(Relaxed);
    let next = GAINS.iter().copied().find(|s| *s > g).unwrap_or(GAINS[0]);
    GAIN.store(next, Relaxed);
    save();
}

pub fn set_player(app: &str) {
    let mut p = PLAYER.lock().unwrap();
    if *p != app {
        *p = app.to_string();
    }
}

fn format() -> WAVEFORMATEX {
    WAVEFORMATEX {
        wFormatTag: 3, // WAVE_FORMAT_IEEE_FLOAT
        nChannels: 2,
        nSamplesPerSec: RATE,
        nAvgBytesPerSec: RATE * 8,
        nBlockAlign: 8,
        wBitsPerSample: 32,
        cbSize: 0,
    }
}

fn name(d: &IMMDevice) -> String {
    unsafe {
        d.OpenPropertyStore(STGM_READ)
            .and_then(|s| s.GetValue(&PKEY_Device_FriendlyName))
            .ok()
            .and_then(|v| v.Anonymous.Anonymous.Anonymous.pwszVal.to_string().ok())
            .unwrap_or_default()
    }
}

pub fn endpoints(devices: &IMMDeviceEnumerator, flow: EDataFlow) -> Vec<(IMMDevice, String)> {
    let mut out = Vec::new();
    unsafe {
        if let Ok(list) = devices.EnumAudioEndpoints(flow, DEVICE_STATE_ACTIVE) {
            for i in 0..list.GetCount().unwrap_or(0) {
                if let Ok(d) = list.Item(i) {
                    let n = name(&d);
                    out.push((d, n));
                }
            }
        }
    }
    out
}

/// VB-CABLE is installed (its playback side, "CABLE Input", exists).
pub fn cable_installed() -> bool {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    unsafe { CoCreateInstance::<_, IMMDeviceEnumerator>(&MMDeviceEnumerator, None, CLSCTX_ALL) }
        .map(|d| endpoints(&d, eRender).iter().any(|(_, n)| is_cable(n)))
        .unwrap_or(false)
}

pub fn is_cable(name: &str) -> bool {
    name.to_ascii_uppercase().contains("CABLE")
}

/// The player's main process (the one whose parent is not the same program), from its app id.
fn player_pid(app: &str) -> Option<u32> {
    let a = app.to_ascii_lowercase();
    let exe = a.rsplit(['\\', '/']).next()?.split('!').next()?.trim_end_matches(".exe").to_string();
    if exe.is_empty() {
        return None;
    }
    let mut procs = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W { dwSize: size_of::<PROCESSENTRY32W>() as u32, ..Default::default() };
        let mut ok = Process32FirstW(snap, &mut e).is_ok();
        while ok {
            let len = e.szExeFile.iter().position(|c| *c == 0).unwrap_or(e.szExeFile.len());
            procs.push((e.th32ProcessID, e.th32ParentProcessID, String::from_utf16_lossy(&e.szExeFile[..len]).to_ascii_lowercase()));
            ok = Process32NextW(snap, &mut e).is_ok();
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    pick_root(&procs, &format!("{exe}.exe"))
}

fn pick_root(procs: &[(u32, u32, String)], exe: &str) -> Option<u32> {
    let mine: Vec<_> = procs.iter().filter(|p| p.2 == exe).collect();
    mine.iter().find(|p| !mine.iter().any(|q| q.0 == p.1)).map(|p| p.0)
}

#[implement(IActivateAudioInterfaceCompletionHandler, IAgileObject)]
struct Activated(Mutex<Option<Sender<()>>>);

impl windows::Win32::System::Com::IAgileObject_Impl for Activated_Impl {}

impl IActivateAudioInterfaceCompletionHandler_Impl for Activated_Impl {
    fn ActivateCompleted(&self, _op: Ref<IActivateAudioInterfaceAsyncOperation>) -> Result<()> {
        if let Some(tx) = self.0.lock().unwrap().take() {
            let _ = tx.send(());
        }
        Ok(())
    }
}

/// Capture client for the audio of one process and its children (Windows 10 2004+).
fn process_loopback(pid: u32) -> Result<IAudioClient> {
    let params = AUDIOCLIENT_ACTIVATION_PARAMS {
        ActivationType: AUDIOCLIENT_ACTIVATION_TYPE_PROCESS_LOOPBACK,
        Anonymous: AUDIOCLIENT_ACTIVATION_PARAMS_0 {
            ProcessLoopbackParams: AUDIOCLIENT_PROCESS_LOOPBACK_PARAMS {
                TargetProcessId: pid,
                ProcessLoopbackMode: PROCESS_LOOPBACK_MODE_INCLUDE_TARGET_PROCESS_TREE,
            },
        },
    };
    // The blob points at `params` on the stack: never let PropVariantClear free it.
    let mut pv = std::mem::ManuallyDrop::new(PROPVARIANT::default());
    unsafe {
        let inner = &mut *pv.Anonymous.Anonymous;
        inner.vt = VT_BLOB;
        inner.Anonymous.blob = BLOB { cbSize: size_of::<AUDIOCLIENT_ACTIVATION_PARAMS>() as u32, pBlobData: &params as *const _ as *mut u8 };
    }
    let (tx, rx) = channel();
    let handler: IActivateAudioInterfaceCompletionHandler = Activated(Mutex::new(Some(tx))).into();
    let op = unsafe { ActivateAudioInterfaceAsync(VIRTUAL_AUDIO_DEVICE_PROCESS_LOOPBACK, &IAudioClient::IID, Some(&*pv as *const _), &handler)? };
    rx.recv_timeout(Duration::from_secs(5)).map_err(|_| windows::core::Error::from(HRESULT(0x8000_000Au32 as i32)))?;
    let (mut hr, mut unk) = (HRESULT(0), None);
    unsafe { op.GetActivateResult(&mut hr, &mut unk)? };
    hr.ok()?;
    unk.ok_or_else(|| windows::core::Error::from(HRESULT(0x8000_4005u32 as i32)))?.cast()
}

const FLAGS: u32 = AUDCLNT_STREAMFLAGS_AUTOCONVERTPCM | AUDCLNT_STREAMFLAGS_SRC_DEFAULT_QUALITY;

fn capture_from(client: &IAudioClient, extra: u32) -> Result<IAudioCaptureClient> {
    unsafe {
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, FLAGS | extra, 2_000_000, 0, &format(), None)?;
        let c = client.GetService::<IAudioCaptureClient>()?;
        client.Start()?;
        Ok(c)
    }
}

/// Appends every captured packet (stereo f32) to `out`, keeping at most MAX_QUEUE samples.
fn drain(c: &IAudioCaptureClient, out: &mut Vec<f32>) -> Result<()> {
    unsafe {
        while c.GetNextPacketSize()? > 0 {
            let (mut data, mut frames, mut flags) = (std::ptr::null_mut(), 0u32, 0u32);
            c.GetBuffer(&mut data, &mut frames, &mut flags, None, None)?;
            let n = frames as usize * 2;
            if flags & AUDCLNT_BUFFERFLAGS_SILENT.0 as u32 != 0 || data.is_null() {
                out.extend(std::iter::repeat_n(0.0, n));
            } else {
                out.extend_from_slice(std::slice::from_raw_parts(data as *const f32, n));
            }
            c.ReleaseBuffer(frames)?;
        }
    }
    if out.len() > MAX_QUEUE {
        out.drain(..out.len() - MAX_QUEUE);
    }
    Ok(())
}

/// State that carries across blocks: limiter envelope, filter memories (per channel) and the echo line.
struct Fx {
    env: f32,
    low: [f32; 2],
    band: [f32; 2],
    echo: Vec<f32>,
    pos: usize,
}

impl Fx {
    fn new() -> Self {
        Fx { env: 0.0, low: [0.0; 2], band: [0.0; 2], echo: vec![0.0; RATE as usize / 4 * 2], pos: 0 }
    }
}

const CEILING: f32 = 0.95;

/// Mixes the next `n` stereo samples: the song (times `gain`, through the chosen filter), plus the voice
/// unless it is muted while the song plays. A peak limiter (instant attack, ~100 ms release) turns the
/// whole mix down on loud peaks instead of clipping, so even 1500% stays clean.
fn mix(fx: &mut Fx, music: &[f32], voice: &[f32], n: usize, gain: f32, filter: u32, mute_voice: bool) -> Vec<f32> {
    (0..n)
        .map(|i| {
            let ch = i & 1;
            let mut m = music.get(i).copied().unwrap_or(0.0) * gain;
            match filter {
                1 => m = (m * 4.0).tanh(),
                2 => {
                    fx.low[ch] += 0.01 * (m - fx.low[ch]);
                    m += fx.low[ch] * 3.0;
                }
                3 => {
                    fx.low[ch] += 0.03 * (m - fx.low[ch]); // drop the bass
                    fx.band[ch] += 0.3 * ((m - fx.low[ch]) - fx.band[ch]); // and the treble
                    m = fx.band[ch] * 2.0;
                }
                4 => {
                    m += fx.echo[fx.pos] * 0.45;
                    fx.echo[fx.pos] = m;
                    fx.pos = (fx.pos + 1) % fx.echo.len();
                }
                _ => {}
            }
            let v = if mute_voice { 0.0 } else { voice.get(i).copied().unwrap_or(0.0) };
            let x = m + v;
            fx.env = x.abs().max(fx.env * 0.9999);
            if fx.env > CEILING { x * CEILING / fx.env } else { x }
        })
        .collect()
}

fn session() -> Result<()> {
    unsafe {
        let devices: IMMDeviceEnumerator = CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL)?;
        let Some((cable, _)) = endpoints(&devices, eRender).into_iter().find(|(_, n)| is_cable(n)) else {
            return Err(windows::core::Error::from(HRESULT(0x8007_0490u32 as i32))); // not found
        };
        // The real mic: the default one, unless that is the cable itself (that would echo forever).
        // The voice: the mic chosen before the switch, else the default if it isn't the cable, else any real one.
        let voice = VOICE.lock().unwrap().clone();
        let all = endpoints(&devices, eCapture);
        let mic = all
            .iter()
            .find(|(_, n)| !voice.is_empty() && *n == voice)
            .map(|(d, _)| d.clone())
            .or_else(|| devices.GetDefaultAudioEndpoint(eCapture, eCommunications).ok().filter(|d| !is_cable(&name(d))))
            .or_else(|| all.iter().find(|(_, n)| !is_cable(n)).map(|(d, _)| d.clone()));

        let out: IAudioClient = cable.Activate(CLSCTX_ALL, None)?;
        out.Initialize(AUDCLNT_SHAREMODE_SHARED, FLAGS, 2_000_000, 0, &format(), None)?;
        let render = out.GetService::<IAudioRenderClient>()?;
        let out_frames = out.GetBufferSize()?;
        out.Start()?;

        let voice_cap = match &mic {
            Some(d) => d.Activate::<IAudioClient>(CLSCTX_ALL, None).and_then(|c| capture_from(&c, 0).map(|cap| (c, cap))).ok(),
            None => None,
        };
        let player = PLAYER.lock().unwrap().clone();
        let pid = player_pid(&player);
        let music_cap = pid.and_then(|p| process_loopback(p).and_then(|c| capture_from(&c, AUDCLNT_STREAMFLAGS_LOOPBACK).map(|cap| (c, cap))).ok());

        let (mut music, mut voice) = (Vec::new(), Vec::new());
        let mut fx = Fx::new();
        // Keep ~10 ms queued in the cable: if a source is late, fill with silence rather than let the call crackle.
        let low = RATE as usize / 100;
        let (mut last_song, mut checked) = (Instant::now() - Duration::from_secs(10), Instant::now());
        while ENABLED.load(Relaxed) {
            // Follow the player: a new song in another app restarts the session.
            if checked.elapsed() > Duration::from_secs(2) {
                checked = Instant::now();
                let now = PLAYER.lock().unwrap().clone();
                if now != player || player_pid(&now) != pid {
                    return Ok(());
                }
            }
            if let Some((_, c)) = &music_cap {
                drain(c, &mut music)?;
            }
            if let Some((_, c)) = &voice_cap {
                drain(c, &mut voice)?;
            }
            // "Song audible" with a short hold, so the mic doesn't pop open between quiet notes.
            if music.iter().any(|s| s.abs() > 0.004) {
                last_song = Instant::now();
            }
            let song_on = last_song.elapsed() < Duration::from_millis(600);
            // The voice is the clock when there is a mic; otherwise the song alone.
            let ready = if voice_cap.is_some() { voice.len() } else { music.len() };
            let padding = out.GetCurrentPadding()? as usize;
            let free = (out_frames as usize - padding) * 2;
            let n = if padding < low { (low * 2 - padding * 2).max(ready) } else { ready }.min(free) & !1;
            if n > 0 {
                let block = mix(&mut fx, &music, &voice, n, GAIN.load(Relaxed) as f32 / 100.0, FILTER.load(Relaxed), MUTE_MIC.load(Relaxed) && song_on);
                let buf = render.GetBuffer((n / 2) as u32)?;
                std::ptr::copy_nonoverlapping(block.as_ptr(), buf as *mut f32, n);
                render.ReleaseBuffer((n / 2) as u32, 0)?;
                music.drain(..n.min(music.len()));
                voice.drain(..n.min(voice.len()));
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = out.Stop();
        Ok(())
    }
}

/// Runs in the background for the whole app; idle while the feature is off.
pub fn start() {
    // Re-apply the cable as default mic if the feature was left on (Windows or a game may have reset it).
    if ENABLED.load(Relaxed) {
        set_enabled(true);
    }
    std::thread::spawn(|| {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        loop {
            if !ENABLED.load(Relaxed) {
                std::thread::sleep(Duration::from_millis(300));
                continue;
            }
            if session().is_err() {
                // No cable yet, a device went away... try again shortly.
                std::thread::sleep(Duration::from_secs(2));
            }
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mixing() {
        // Voice passes through when allowed, is dropped while the song is on, and the sum is clamped.
        let f = &mut Fx::new();
        assert_eq!(mix(f, &[0.5], &[0.25], 1, 1.0, 0, false), vec![0.75]);
        assert_eq!(mix(f, &[0.5], &[0.25], 1, 1.0, 0, true), vec![0.5]);
        assert!((mix(&mut Fx::new(), &[0.1], &[], 1, 3.0, 0, false)[0] - 0.3).abs() < 1e-6);
        // 1500% of a loud song never goes past the ceiling, and the limiter recovers afterwards.
        let f = &mut Fx::new();
        let loud = mix(f, &[0.5, -0.5, 0.9, -0.9], &[], 4, 15.0, 0, false);
        assert!(loud.iter().all(|x| x.abs() <= CEILING + 1e-6));
        let quiet = mix(f, &vec![0.01; 200_000], &[], 200_000, 1.0, 0, false);
        assert!((quiet[199_999] - 0.01).abs() < 1e-3);
        for filter in 1..5 {
            assert!(mix(&mut Fx::new(), &[0.9; 64], &[], 64, 15.0, filter, false).iter().all(|x| x.is_finite() && x.abs() <= CEILING + 1e-6));
        }
    }

    #[test]
    fn root_process() {
        let procs = vec![(10, 1, "spotifast.exe".into()), (11, 10, "spotifast.exe".into()), (12, 10, "soloist.exe".into())];
        assert_eq!(pick_root(&procs, "spotifast.exe"), Some(10));
        assert_eq!(pick_root(&procs, "chrome.exe"), None);
        assert!(is_cable("CABLE Input (VB-Audio Virtual Cable)") && !is_cable("Mic (MCHOSE V9 PRO)"));
    }
}
