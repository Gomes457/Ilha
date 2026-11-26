use std::sync::mpsc::{channel, RecvTimeoutError, Sender};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{Result, HSTRING};
use windows::Foundation::Uri;
use windows::Media::Control::*;
use windows::Storage::Streams::DataReader;
use windows::Web::Http::HttpClient;
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::System::SystemInformation::GetSystemTimePreciseAsFileTime;
use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

/// Timed lyric lines: (start in ms, text), sorted by time.
pub type Lyrics = Vec<(u32, String)>;

#[derive(Default, Clone, PartialEq, Debug)]
pub struct MediaInfo {
    pub present: bool,
    pub playing: bool,
    pub title: String,
    pub artist: String,
    /// Encoded album art (PNG/JPEG) as handed out by the media session.
    pub art: Option<Arc<Vec<u8>>>,
    /// Playback position at `sampled`; add the elapsed time while playing.
    pub position_ms: u32,
    pub sampled: Option<Instant>,
    pub duration_ms: u32,
    pub lyrics: Option<Arc<Lyrics>>,
    /// The lyrics lookup for this track finished (with or without lyrics).
    pub lyrics_checked: bool,
    /// The track comes from the Spotify app, so the Spotify queue applies to it.
    pub spotify: bool,
    /// The player's app id (AUMID), used to find its audio session for the volume bar.
    pub app: String,
    /// Where it plays: a site found in the title (YouTube, TikTok…) or the app/browser name.
    pub source: String,
    /// Whether the player accepts previous/next; many sites (TikTok, Instagram) do not.
    pub can_prev: bool,
    pub can_next: bool,
    /// Up next in Spotify (only when the user connected the Spotify account).
    pub queue: Option<Arc<crate::spotify::Queue>>,
}

impl MediaInfo {
    pub fn position_now(&self) -> u32 {
        let extra = match (self.playing, self.sampled) {
            (true, Some(t)) => t.elapsed().as_millis() as u32,
            _ => 0,
        };
        let pos = self.position_ms.saturating_add(extra);
        if self.duration_ms > 0 { pos.min(self.duration_ms) } else { pos }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum Cmd {
    Prev,
    Toggle,
    Next,
    /// Jump to a position in milliseconds.
    Seek(u32),
}

enum Msg {
    Cmd(Cmd),
    /// Lyrics for a track: official (LRCLIB) or previously transcribed (from the cache, `true`).
    Lyrics(String, Option<(Lyrics, bool)>),
    Queue(Option<crate::spotify::Queue>),
    Playback(u64, Option<crate::spotify::Playback>),
    ApiControl(Cmd, crate::spotify::Control),
    RefreshQueue,
}

/// Handle the UI uses to control playback; commands run on the media thread right away.
#[derive(Clone)]
pub struct Remote(Sender<Msg>);

impl Remote {
    pub fn send(&self, cmd: Cmd) {
        let _ = self.0.send(Msg::Cmd(cmd));
    }

    /// Fetch the Spotify queue again (after connecting the account, for example).
    pub fn refresh_queue(&self) {
        let _ = self.0.send(Msg::RefreshQueue);
    }
}

fn manager() -> Result<GlobalSystemMediaTransportControlsSessionManager> {
    GlobalSystemMediaTransportControlsSessionManager::RequestAsync()?.join()
}

fn filetime_now() -> i64 {
    let ft = unsafe { GetSystemTimePreciseAsFileTime() };
    ((ft.dwHighDateTime as i64) << 32) | ft.dwLowDateTime as i64
}

fn is_spotify_app(app: &str) -> bool {
    let app = app.to_ascii_lowercase();
    app.contains("spotify") || app.contains("spotifast")
}

/// Spotifast publishes title, cover, timeline and controls to Windows reliably, so the slower Web API
/// must not override them (two sources fighting made lyrics, time and title jump).
fn trusts_windows(app: &str) -> bool {
    app.to_ascii_lowercase().contains("spotifast")
}

fn apply_spotify_playback(info: &mut MediaInfo, playback: &crate::spotify::Playback, sampled: Instant) {
    info.title = playback.track.title.clone();
    info.artist = playback.track.artists.clone();
    info.playing = playback.playing;
    info.position_ms = playback.position_ms;
    info.duration_ms = playback.duration_ms;
    info.sampled = Some(sampled);
    info.art = playback.track.art.clone();
    info.can_prev = true;
    info.can_next = true;
}

fn playback_refresh_due(
    pending: Option<(u64, Instant)>,
    playback_at: Option<Instant>,
    has_playback: bool,
    now: Instant,
) -> bool {
    // A pending HTTP worker can't be canceled, so retries would leave extra blocked threads.
    if pending.is_some() {
        return false;
    }
    let refresh_after = if has_playback { Duration::from_secs(1) } else { Duration::from_secs(3) };
    playback_at.is_none_or(|at| now.duration_since(at) >= refresh_after)
}

fn invalidate_playback(
    playback: &mut Option<(crate::spotify::Playback, Instant)>,
    playback_at: &mut Option<Instant>,
    pending: &mut Option<(u64, Instant)>,
) {
    *playback = None;
    *playback_at = None;
    *pending = None;
}

/// Returns the info, its properties (for the cover) and the track length in seconds.
fn read(
    mgr: &GlobalSystemMediaTransportControlsSessionManager,
) -> Result<(MediaInfo, GlobalSystemMediaTransportControlsSessionMediaProperties, f64)> {
    let s = mgr.GetCurrentSession()?;
    let p = s.TryGetMediaPropertiesAsync()?.join()?;
    let pb = s.GetPlaybackInfo()?;
    let playing = pb.PlaybackStatus()? == GlobalSystemMediaTransportControlsSessionPlaybackStatus::Playing;
    let controls = pb.Controls()?;
    let app = s.SourceAppUserModelId()?.to_string();
    let raw_title = p.Title()?.to_string();
    // Timeline positions are 100 ns ticks reported at LastUpdatedTime, so extrapolate to now.
    let tl = s.GetTimelineProperties()?;
    let mut pos = tl.Position()?.Duration;
    if playing {
        pos += (filetime_now() - tl.LastUpdatedTime()?.UniversalTime).max(0);
    }
    let end = tl.EndTime()?.Duration;
    if end > 0 {
        pos = pos.min(end);
    }
    let info = MediaInfo {
        present: true,
        playing,
        title: clean_title(&raw_title),
        artist: p.Artist()?.to_string(),
        spotify: is_spotify_app(&app),
        source: source_name(&app, &raw_title),
        app: app.clone(),
        can_prev: controls.IsPreviousEnabled()?,
        can_next: controls.IsNextEnabled()?,
        position_ms: (pos.max(0) / 10_000) as u32,
        duration_ms: (end.max(0) / 10_000) as u32,
        sampled: Some(Instant::now()),
        ..Default::default()
    };
    Ok((info, p, end as f64 / 1e7))
}

fn thumbnail(p: &GlobalSystemMediaTransportControlsSessionMediaProperties) -> Result<Vec<u8>> {
    let stream = p.Thumbnail()?.OpenReadAsync()?.join()?;
    let size = stream.Size()? as u32;
    let reader = DataReader::CreateDataReader(&stream)?;
    reader.LoadAsync(size)?.join()?;
    let mut buf = vec![0u8; size as usize];
    reader.ReadBytes(&mut buf)?;
    Ok(buf)
}

fn run(mgr: &GlobalSystemMediaTransportControlsSessionManager, cmd: Cmd) -> Result<bool> {
    let s = mgr.GetCurrentSession()?;
    match cmd {
        Cmd::Prev => s.TrySkipPreviousAsync()?.join(),
        Cmd::Toggle => s.TryTogglePlayPauseAsync()?.join(),
        Cmd::Next => s.TrySkipNextAsync()?.join(),
        Cmd::Seek(ms) => s.TryChangePlaybackPositionAsync(ms as i64 * 10_000)?.join(),
    }
}

const SITES: [&str; 10] = ["YouTube", "TikTok", "Instagram", "Twitch", "Netflix", "SoundCloud", "Deezer", "Kick", "Facebook", "Kwai"];

/// A site named in the title (browsers put it there), else the player app's name.
pub fn source_name(app: &str, title: &str) -> String {
    let t = title.to_lowercase();
    if let Some(site) = SITES.iter().find(|s| t.contains(&s.to_lowercase())) {
        return site.to_string();
    }
    let a = app.to_lowercase();
    let apps = [
        ("spotifast", "Spotifast"),
        ("spotify", "Spotify"),
        ("brave", "Brave"),
        ("chrome", "Chrome"),
        ("msedge", "Edge"),
        ("firefox", "Firefox"),
        ("opera", "Opera"),
        ("vlc", "VLC"),
        ("zune", "Media Player"),
        ("applemusic", "Apple Music"),
    ];
    apps.iter().find(|(k, _)| a.contains(k)).map(|(_, v)| v.to_string()).unwrap_or_default()
}

/// Drops browser noise from tab titles: a leading "(3) " unread counter and a trailing " - YouTube".
pub fn clean_title(title: &str) -> String {
    let mut t = title.trim();
    if let Some(rest) = t.strip_prefix('(').and_then(|r| r.split_once(") ")).filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit())) {
        t = rest.1;
    }
    for site in SITES {
        for sep in [" - ", " | ", " • ", " · "] {
            if let Some(rest) = t.strip_suffix(&format!("{sep}{site}")) {
                t = rest;
            }
        }
    }
    t.trim().to_string()
}

/// "[mm:ss.xx]" → milliseconds.
fn parse_stamp(s: &str) -> Option<u32> {
    let (m, sec) = s.split_once(':')?;
    let m: u32 = m.trim().parse().ok()?;
    let sec: f64 = sec.trim().parse().ok()?;
    Some(m * 60_000 + (sec * 1000.0).round() as u32)
}

/// Parses LRC text; a line may carry several timestamps, metadata tags like [ar:..] are skipped.
pub fn parse_lrc(text: &str) -> Lyrics {
    let mut out = Vec::new();
    for line in text.lines() {
        let mut rest = line.trim();
        let mut stamps = Vec::new();
        while let Some(r) = rest.strip_prefix('[') {
            let Some(end) = r.find(']') else { break };
            let Some(t) = parse_stamp(&r[..end]) else { break };
            stamps.push(t);
            rest = &r[end + 1..];
        }
        for t in stamps {
            out.push((t, rest.trim().to_string()));
        }
    }
    out.sort_by_key(|l| l.0);
    out
}

/// Index of the line being sung at `ms`, or None before the first line.
pub fn index_at(lyrics: &Lyrics, ms: u32) -> Option<usize> {
    lyrics.partition_point(|l| l.0 <= ms).checked_sub(1)
}

#[cfg(test)]
fn line_at(lyrics: &Lyrics, ms: u32) -> Option<&str> {
    index_at(lyrics, ms).map(|i| lyrics[i].1.as_str())
}

/// From an LRCLIB /api/search response, the synced lyrics whose duration is closest to the track's.
pub fn pick_synced(json: &str, duration_s: f64) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let hits = v.as_array()?.iter().filter_map(|r| Some((r["syncedLyrics"].as_str()?, r["duration"].as_f64().unwrap_or(0.0))));
    let best = if duration_s > 0.0 {
        // A result more than 8 s longer/shorter is another song (or version) with a similar name.
        hits.filter(|h| (h.1 - duration_s).abs() <= 8.0).min_by(|a, b| (a.1 - duration_s).abs().total_cmp(&(b.1 - duration_s).abs()))
    } else {
        hits.into_iter().next()
    };
    best.map(|(s, _)| s.to_string())
}

/// Track name without "(feat. …)", "[Remix]" or " - Ao Vivo" style extras, which LRCLIB often lists differently.
pub fn base_title(title: &str) -> String {
    let cut = title.find(['(', '[']).unwrap_or(title.len()).min(title.find(" - ").unwrap_or(title.len()));
    let t = title[..cut].trim();
    if t.is_empty() { title.trim().to_string() } else { t.to_string() }
}

/// First credited artist ("A, B & C feat. D" -> "A").
pub fn main_artist(artist: &str) -> String {
    let lower = artist.to_lowercase();
    let cut = [",", "&", " feat", " ft.", " x ", " e "].iter().filter_map(|s| lower.find(s)).min().unwrap_or(artist.len());
    artist[..cut].trim().to_string()
}

/// Titles from Windows and from the Web API can differ in accent encoding (composed vs decomposed)
/// and punctuation, so compare letters and digits with accents folded away.
fn same_title(a: &str, b: &str) -> bool {
    let fold = |c: char| -> Option<char> {
        let l = c.to_lowercase().next().unwrap_or(c);
        let base = match l {
            'á' | 'à' | 'â' | 'ã' | 'ä' | 'å' => 'a',
            'é' | 'è' | 'ê' | 'ë' => 'e',
            'í' | 'ì' | 'î' | 'ï' => 'i',
            'ó' | 'ò' | 'ô' | 'õ' | 'ö' => 'o',
            'ú' | 'ù' | 'û' | 'ü' => 'u',
            'ç' => 'c',
            'ñ' => 'n',
            _ => l,
        };
        base.is_alphanumeric().then_some(base) // combining accents (U+0300..) are not alphanumeric
    };
    let key = |s: &str| s.chars().filter_map(fold).collect::<String>();
    let (a, b) = (key(a), key(b));
    !a.is_empty() && a == b
}

/// Spotify's official lyrics for a track, if Spotifast already downloaded them
/// (%LOCALAPPDATA%\paolino\spotifast\cache\lyrics\spotify-v2-<id>.json).
fn spotifast_lyrics(track_id: &str) -> Option<Lyrics> {
    let dir = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("paolino").join("spotifast").join("cache").join("lyrics");
    parse_spotifast_lyrics(&std::fs::read_to_string(dir.join(format!("spotify-v2-{track_id}.json"))).ok()?)
}

/// Spotify id of the song titled `title`, from the queue Spotifast keeps in data\session.json.
fn spotifast_track_id(title: &str) -> Option<String> {
    let path = std::path::PathBuf::from(std::env::var_os("LOCALAPPDATA")?).join("paolino").join("spotifast").join("data").join("session.json");
    track_id_in_session(&std::fs::read_to_string(path).ok()?, title)
}

fn track_id_in_session(json: &str, title: &str) -> Option<String> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    v["last_queue_rows"]
        .as_array()?
        .iter()
        .find(|r| r["name"].as_str().is_some_and(|n| same_title(n, title)))
        .and_then(|r| r["id"].as_str().map(String::from))
}

fn parse_spotifast_lyrics(json: &str) -> Option<Lyrics> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let lines: Lyrics = v["found"]["lines"]
        .as_array()?
        .iter()
        .filter_map(|l| Some((l["at_ms"].as_u64()? as u32, l["text"].as_str()?.to_string())))
        .collect();
    (!lines.is_empty()).then_some(lines)
}

fn fetch_lyrics(title: &str, artist: &str, duration_s: f64) -> Option<Lyrics> {
    let q = |s: &str| Uri::EscapeComponent(&HSTRING::from(s)).map(|h| h.to_string()).unwrap_or_default();
    let (clean, first) = (base_title(title), main_artist(artist));
    let urls = [
        format!("https://lrclib.net/api/search?track_name={}&artist_name={}", q(title), q(artist)),
        format!("https://lrclib.net/api/search?track_name={}&artist_name={}", q(&clean), q(&first)),
        format!("https://lrclib.net/api/search?q={}", q(&format!("{clean} {first}"))),
    ];
    let client = HttpClient::new().ok()?;
    let _ = client.DefaultRequestHeaders().ok()?.UserAgent().ok()?.TryParseAdd(&HSTRING::from("Ilha/0.1"));
    urls.iter().find_map(|url| {
        let body = client.GetStringAsync(&Uri::CreateUri(&HSTRING::from(url.as_str())).ok()?).ok()?.join().ok()?;
        let lyrics = parse_lrc(&pick_synced(&body.to_string(), duration_s)?);
        (!lyrics.is_empty()).then_some(lyrics)
    })
}

/// Polls the current media session, posts `msg` whenever it changes, and executes playback commands.
// shortcut: polls every 700 ms instead of subscribing to SessionsChanged/MediaPropertiesChanged; switch to events if idle CPU matters.
pub fn spawn(hwnd: HWND, msg: u32, shared: Arc<Mutex<MediaInfo>>) -> Remote {
    let (tx, rx) = channel::<Msg>();
    let remote = Remote(tx.clone());
    let raw = hwnd.0 as isize;
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let hwnd = HWND(raw as _);
        let notify = || unsafe {
            let _ = PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0));
        };
        let mgr = loop {
            match manager() {
                Ok(m) => break m,
                Err(_) => std::thread::sleep(Duration::from_secs(5)),
            }
        };
        let (mut key, mut art, mut tries, mut lyrics, mut checked) = (String::new(), None, 0, None::<Arc<Lyrics>>, false);
        // Cover of the previous track: right after a skip, players still hand that one out for a moment.
        let (mut prev_art, mut key_at) = (None::<Arc<Vec<u8>>>, Instant::now());
        // Lyrics came from Spotify (via Spotifast) for this track: LRCLIB must not replace them.
        let mut official = false;
        // After a seek, players report the old position for a moment; hold the requested one until they catch up.
        let mut seek_hold: Option<(u32, Instant)> = None;
        // After a skip, poll fast until the player publishes the new track.
        let mut fast_until: Option<(String, Instant)> = None;
        let (mut queue, mut queue_at) = (None::<Arc<crate::spotify::Queue>>, None::<Instant>);
        let (mut playback, mut playback_at, mut playback_pending, mut playback_request) =
            (None::<(crate::spotify::Playback, Instant)>, None::<Instant>, None::<(u64, Instant)>, 0u64);
        let fetch_queue = |tx: &Sender<Msg>| {
            let tx = tx.clone();
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                let _ = tx.send(Msg::Queue(crate::spotify::fetch_queue()));
            });
        };
        loop {
            let mut info = match read(&mgr) {
                Ok((mut info, props, duration_s)) => {
                    let connected = info.spotify && crate::spotify::is_connected();
                    if !connected || trusts_windows(&info.app) {
                        playback = None;
                        playback_at = None;
                        playback_pending = None;
                    } else {
                        if playback_refresh_due(playback_pending, playback_at, playback.is_some(), Instant::now()) {
                            playback_request = playback_request.wrapping_add(1);
                            let request = playback_request;
                            let now = Instant::now();
                            playback_at = Some(now);
                            playback_pending = Some((request, now));
                            let tx = tx.clone();
                            std::thread::spawn(move || {
                                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                                let _ = tx.send(Msg::Playback(request, crate::spotify::fetch_playback()));
                            });
                        }
                    }
                    if playback.as_ref().is_some_and(|(_, at)| at.elapsed() > Duration::from_secs(3)) {
                        playback = None;
                    }
                    let api_playback = playback.is_some();
                    if let Some((p, sampled)) = playback.as_ref() {
                        apply_spotify_playback(&mut info, p, *sampled);
                    }
                    let k = format!("{}\u{1}{}", info.title, info.artist);
                    if k != key {
                        prev_art = art.take().or(prev_art);
                        key_at = Instant::now();
                        official = false;
                        (key, art, tries, lyrics, checked) = (k.clone(), None, 0, None, false);
                        queue_at = None;
                        // Videos (TikTok, Instagram…) usually have no artist; searching their titles finds wrong songs.
                        if info.title.is_empty() || info.artist.trim().is_empty() {
                            checked = true;
                        } else {
                            let (tx, title, artist) = (tx.clone(), info.title.clone(), info.artist.clone());
                            std::thread::spawn(move || {
                                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                                let found = fetch_lyrics(&title, &artist, duration_s).map(|l| (l, false));
                                let _ = tx.send(Msg::Lyrics(k, found));
                            });
                        }
                    }
                    // Apps often publish the cover a moment after the title, so retry a few polls.
                    if !api_playback && art.is_none() && tries < 40 {
                        tries += 1;
                        // The old track's cover is only accepted after 1.5 s (both songs may share an album).
                        let settled = key_at.elapsed() > Duration::from_millis(1500);
                        art = thumbnail(&props)
                            .ok()
                            .filter(|b| !b.is_empty() && (settled || prev_art.as_deref() != Some(b)))
                            .map(Arc::new);
                    }
                    // The queue changes as songs play or get added: refresh on track change and every 20 s.
                    // Every 3 s until the playlist has loaded in the background, then every 20 s.
                    let every = if queue.as_ref().is_some_and(|q| q.context.is_some()) { 20 } else { 3 };
                    if connected && queue_at.is_none_or(|t| t.elapsed() > Duration::from_secs(every)) {
                        queue_at = Some(Instant::now());
                        fetch_queue(&tx);
                    }
                    if !api_playback {
                        info.art = art.clone();
                    }
                    // Spotify's own lyrics beat LRCLIB's community ones; Spotifast saves them as it plays.
                    if !official && trusts_windows(&info.app) {
                        // Spotifast's own session file knows the track at once; the Web API queue can take a while.
                        let id = spotifast_track_id(&info.title).or_else(|| {
                            queue
                                .as_ref()
                                .and_then(|q| q.now.as_ref())
                                .filter(|n| same_title(&n.title, &info.title))
                                .and_then(|n| n.uri.strip_prefix("spotify:track:").map(String::from))
                        });
                        if let Some(l) = id.as_deref().and_then(spotifast_lyrics) {
                            (lyrics, checked, official) = (Some(Arc::new(l)), true, true);
                        }
                    }
                    info.lyrics = lyrics.clone();
                    info.lyrics_checked = checked;
                    if let Some((target, at)) = seek_hold {
                        let expected = target + if info.playing { at.elapsed().as_millis() as u32 } else { 0 };
                        if info.position_ms.abs_diff(expected) < 1500 || at.elapsed() > Duration::from_secs(3) {
                            seek_hold = None;
                        } else {
                            (info.position_ms, info.sampled) = (expected, Some(Instant::now()));
                        }
                    }
                    if info.spotify {
                        info.queue = queue.clone();
                        // Windows only gets the first artist from Spotify; the Web API has them all.
                        if !api_playback {
                            if let Some(now) = queue.as_ref().and_then(|q| q.now.as_ref()).filter(|n| n.title == info.title) {
                                info.artist = now.artists.clone();
                            }
                        }
                    }
                    info
                }
                Err(_) => MediaInfo::default(),
            };
            let changed = {
                let mut cur = shared.lock().unwrap();
                // Players report the position with a few hundred ms of jitter; keep the running estimate
                // unless the report is clearly a jump (a seek), so lyrics don't flick between two lines.
                if info.playing && cur.playing && info.title == cur.title && info.position_ms.abs_diff(cur.position_now()) < 1200 {
                    (info.position_ms, info.sampled) = (cur.position_now(), Some(Instant::now()));
                }
                let changed = *cur != info;
                *cur = info;
                changed
            };
            if changed {
                notify();
            }
            if fast_until.as_ref().is_some_and(|(k, at)| *k != key || at.elapsed() > Duration::from_secs(3)) {
                fast_until = None;
            }
            let wait = if fast_until.is_some() { 60 } else { 700 };
            match rx.recv_timeout(Duration::from_millis(wait)) {
                Ok(Msg::Cmd(cmd)) => {
                    let (spotify_active, was_playing) = {
                        let cur = shared.lock().unwrap();
                        (cur.spotify && !trusts_windows(&cur.app), cur.playing)
                    };
                    // Show the result now; the player confirms on the next poll.
                    if matches!(cmd, Cmd::Toggle | Cmd::Seek(_)) {
                        let mut cur = shared.lock().unwrap();
                        match cmd {
                            Cmd::Seek(ms) => {
                                cur.position_ms = ms;
                                seek_hold = Some((ms, Instant::now()));
                            }
                            _ => {
                                cur.position_ms = cur.position_now();
                                cur.playing = !cur.playing;
                            }
                        }
                        cur.sampled = Some(Instant::now());
                        drop(cur);
                        notify();
                    }
                    if matches!(cmd, Cmd::Next | Cmd::Prev) {
                        fast_until = Some((key.clone(), Instant::now()));
                    }
                    let spotify_connected = spotify_active && crate::spotify::is_connected();
                    if spotify_connected {
                        if matches!(cmd, Cmd::Next | Cmd::Prev | Cmd::Seek(_)) {
                            invalidate_playback(&mut playback, &mut playback_at, &mut playback_pending);
                            fast_until = Some((key.clone(), Instant::now()));
                        }
                        let tx = tx.clone();
                        std::thread::spawn(move || {
                            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                            let result = match cmd {
                                Cmd::Prev => crate::spotify::previous(),
                                Cmd::Toggle => crate::spotify::set_playing(!was_playing),
                                Cmd::Next => crate::spotify::next(),
                                Cmd::Seek(ms) => crate::spotify::seek(ms),
                            };
                            let _ = tx.send(Msg::ApiControl(cmd, result));
                        });
                    } else {
                        let _ = run(&mgr, cmd);
                        if fast_until.is_none() {
                            // Give the player a moment to publish its new state before reading it back.
                            std::thread::sleep(Duration::from_millis(250));
                        }
                    }
                }
                Ok(Msg::Lyrics(k, l)) => {
                    if k == key && !official {
                        lyrics = l.map(|(l, _)| Arc::new(l));
                        checked = true;
                    }
                }
                Ok(Msg::Queue(q)) => queue = q.map(Arc::new),
                Ok(Msg::Playback(request, result)) => {
                    if playback_pending.is_some_and(|(pending, _)| pending == request) {
                        playback_pending = None;
                        playback = result.map(|p| (p, Instant::now()));
                        if playback.is_none() {
                            playback_at = Some(Instant::now());
                        }
                    }
                }
                Ok(Msg::ApiControl(cmd, result)) => {
                    if result != crate::spotify::Control::Ok {
                        let _ = run(&mgr, cmd);
                    }
                }
                Ok(Msg::RefreshQueue) => {
                    queue_at = Some(Instant::now());
                    fetch_queue(&tx);
                }
                Err(RecvTimeoutError::Timeout) => {}
                Err(RecvTimeoutError::Disconnected) => return,
            }
        }
    });
    remote
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lrc_parsing() {
        let l = parse_lrc("[ar:Someone]\n[00:01.50] Um\n[00:10.00][01:00.25]Refrão\n[00:05.00]\nlixo");
        assert_eq!(
            l,
            vec![(1500, "Um".into()), (5000, "".into()), (10000, "Refrão".into()), (60250, "Refrão".into())]
        );
        assert_eq!(line_at(&l, 0), None);
        assert_eq!(line_at(&l, 1500), Some("Um"));
        assert_eq!(line_at(&l, 9999), Some(""));
        assert_eq!(line_at(&l, 70000), Some("Refrão"));
    }

    #[test]
    fn titles_and_sources() {
        assert_eq!(clean_title("(3) Lofi beats - YouTube"), "Lofi beats");
        assert_eq!(clean_title("(1) Instagram"), "Instagram");
        assert_eq!(clean_title("Bandoleira (feat. MC)"), "Bandoleira (feat. MC)");
        assert_eq!(source_name("brave.exe", "Lofi beats - YouTube"), "YouTube");
        assert_eq!(source_name("Spotify.exe", "Replay"), "Spotify");
        assert_eq!(source_name("Spotifast.exe", "Replay"), "Spotifast");
        assert_eq!(source_name("Microsoft.ZuneMusic_8wekyb3d8bbwe!Microsoft.ZuneMusic", "x"), "Media Player");
        assert_eq!(source_name("unknown", "x"), "");
    }

    #[test]
    fn recognizes_spotify_sources() {
        assert!(is_spotify_app("Spotify.exe"));
        assert!(is_spotify_app("Spotifast.exe"));
        let json = r#"{"found":{"lines":[{"at_ms":920,"text":"Aê"},{"at_ms":3090,"text":"E eu"}]}}"#;
        assert_eq!(parse_spotifast_lyrics(json), Some(vec![(920, "Aê".to_string()), (3090, "E eu".to_string())]));
        assert_eq!(parse_spotifast_lyrics(r#"{"found":null}"#), None);
        // "Ó" precomposed vs "O" + combining accent.
        assert!(same_title("NON MI INNAMORER\u{d3} - Brazilian Remix", "NON MI INNAMORERO\u{301} - Brazilian Remix"));
        assert!(!same_title("Bandoleira", "Bandoleira 2"));
        let session = r#"{"last_track":"x","last_queue_rows":[{"type":"track","id":"0Qm3","name":"Poesia Acústica #9","uri":"spotify:track:0Qm3"}]}"#;
        assert_eq!(track_id_in_session(session, "Poesia Acu\u{301}stica #9").as_deref(), Some("0Qm3"));
        assert_eq!(track_id_in_session(session, "Outra"), None);
        assert!(trusts_windows("spotifast.exe") && !trusts_windows("Spotify.exe"));
        assert!(!is_spotify_app("chrome.exe"));
    }

    #[test]
    fn pending_playback_request_blocks_retry_after_five_seconds() {
        let now = Instant::now();
        let pending = Some((1, now - Duration::from_secs(6)));
        let last_request = Some(now - Duration::from_secs(6));
        assert!(!playback_refresh_due(pending, last_request, false, now));
    }

    #[test]
    fn invalidating_playback_discards_old_snapshot_and_pending_request() {
        let now = Instant::now();
        let mut playback = Some((
            crate::spotify::Playback {
                track: crate::spotify::Track { title: "Old track".into(), artists: "Artist".into(), uri: "spotify:track:old".into(), art: None, cover_url: None, duration_ms: 0 },
                playing: true,
                position_ms: 10_000,
                duration_ms: 180_000,
                art_url: None,
            },
            now,
        ));
        let mut playback_at = Some(now);
        let mut pending = Some((7, now));

        invalidate_playback(&mut playback, &mut playback_at, &mut pending);

        assert!(playback.is_none());
        assert!(playback_at.is_none());
        assert!(pending.is_none());
        assert!(playback_refresh_due(pending, playback_at, playback.is_some(), now));
    }

    #[test]
    fn spotify_playback_overrides_media_state() {
        let playback = crate::spotify::Playback {
            track: crate::spotify::Track { title: "API title".into(), artists: "Artist A, Artist B".into(), uri: "spotify:track:x".into(), art: None, cover_url: None, duration_ms: 0 },
            playing: true,
            position_ms: 4_500,
            duration_ms: 180_000,
            art_url: None,
        };
        let mut info = MediaInfo { title: "stale title".into(), position_ms: 1_000, ..Default::default() };
        apply_spotify_playback(&mut info, &playback, Instant::now());
        assert_eq!(info.title, "API title");
        assert_eq!(info.artist, "Artist A, Artist B");
        assert_eq!(info.position_ms, 4_500);
        assert_eq!(info.duration_ms, 180_000);
        assert!(info.playing && info.can_prev && info.can_next);
    }

    #[test]
    fn lookup_names() {
        assert_eq!(base_title("Festa do Alemão (feat. MC Menor)"), "Festa do Alemão");
        assert_eq!(base_title("Replay - Ao Vivo"), "Replay");
        assert_eq!(base_title("(Intro)"), "(Intro)");
        assert_eq!(main_artist("MC Ryan SP, MC Meno K"), "MC Ryan SP");
        assert_eq!(main_artist("Matheus & Kauan"), "Matheus");
        assert_eq!(main_artist("DJ DAVI DOGDOG"), "DJ DAVI DOGDOG");
    }

    #[test]
    fn picks_closest_synced() {
        let json = r#"[{"duration":200,"syncedLyrics":null},{"duration":180,"syncedLyrics":"[00:01.00]a"},{"duration":210,"syncedLyrics":"[00:01.00]b"}]"#;
        assert_eq!(pick_synced(json, 205.0).as_deref(), Some("[00:01.00]b"));
        // Nothing within 8 s of the track's length: no lyrics rather than another song's.
        assert_eq!(pick_synced(json, 300.0), None);
        assert_eq!(pick_synced(json, 0.0).as_deref(), Some("[00:01.00]a"));
        assert_eq!(pick_synced("[]", 100.0), None);
    }
}
