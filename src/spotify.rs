//! Spotify Web API, used only for what Windows' media session does not expose: the queue and the full artist list.
//! Login is OAuth with PKCE and a Client ID from the user's own Spotify developer app, so no secret is stored.

use std::io::{Read, Write};
use std::net::TcpListener;
use std::path::PathBuf;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::{h, Result, HSTRING, PCWSTR};
use windows::Foundation::Uri;
use windows::Storage::Streams::{DataReader, UnicodeEncoding};
use windows::Web::Http::Headers::HttpCredentialsHeaderValue;
use windows::Web::Http::{HttpClient, HttpMethod, HttpRequestMessage, HttpStringContent};
use windows::Win32::Foundation::{LocalFree, HLOCAL};
use windows::Win32::Security::Cryptography::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_MULTITHREADED};
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

/// The Ilha app's own Spotify Client ID. When set, "Conectar Spotify" goes straight to the approval page;
/// when empty, the user's own Client ID is read from the clipboard.
// Set ILHA_SPOTIFY_CLIENT_ID when building to embed one; without it users paste their own Client ID.
pub const CLIENT_ID: &str = match option_env!("ILHA_SPOTIFY_CLIENT_ID") {
    Some(id) => id,
    None => "",
};

/// Must be added, exactly like this, to the Redirect URIs of the Spotify app.
pub const REDIRECT: &str = "http://127.0.0.1:43821/callback";
/// Reads playback, playlist contents and queue; queue controls require Spotify Premium.
const SCOPES: &str = "user-read-playback-state user-read-currently-playing user-modify-playback-state playlist-read-private playlist-read-collaborative playlist-modify-public playlist-modify-private";

#[derive(Debug, Clone, PartialEq)]
pub struct Track {
    pub title: String,
    pub artists: String,
    pub uri: String,
    /// Small album cover (JPEG bytes), when it could be downloaded.
    pub art: Option<Arc<Vec<u8>>>,
    /// Where the small cover lives; list rows load it on demand (see `request_cover`).
    pub cover_url: Option<String>,
    pub duration_ms: u32,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Playback {
    pub track: Track,
    pub playing: bool,
    pub position_ms: u32,
    pub duration_ms: u32,
    pub art_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Queue {
    pub now: Option<Track>,
    pub next: Vec<Track>,
    /// The playlist or album being played, with its songs.
    pub context: Option<Arc<Context>>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Context {
    pub name: String,
    pub uri: String,
    pub tracks: Vec<Track>,
}

/// Cached access token and when it expires.
static TOKEN: Mutex<Option<(String, Instant)>> = Mutex::new(None);

fn store_path() -> Option<PathBuf> {
    Some(PathBuf::from(std::env::var_os("APPDATA")?).join("Ilha").join("spotify.bin"))
}

/// DPAPI: only this Windows user can read the saved Client ID and refresh token.
pub fn dpapi(data: &[u8], encrypt: bool) -> Option<Vec<u8>> {
    unsafe {
        let input = CRYPT_INTEGER_BLOB { cbData: data.len() as u32, pbData: data.as_ptr() as *mut u8 };
        let mut out = CRYPT_INTEGER_BLOB::default();
        let ok = if encrypt {
            CryptProtectData(&input, PCWSTR::null(), None, None, None, 0, &mut out)
        } else {
            CryptUnprotectData(&input, None, None, None, None, 0, &mut out)
        };
        ok.ok()?;
        let v = std::slice::from_raw_parts(out.pbData, out.cbData as usize).to_vec();
        let _ = LocalFree(Some(HLOCAL(out.pbData as _)));
        Some(v)
    }
}

fn save(client_id: &str, refresh: &str) {
    let (Some(p), Some(data)) = (store_path(), dpapi(format!("{client_id}\n{refresh}").as_bytes(), true)) else { return };
    if let Some(dir) = p.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let _ = std::fs::write(p, data);
}

fn load() -> Option<(String, String)> {
    let text = String::from_utf8(dpapi(&std::fs::read(store_path()?).ok()?, false)?).ok()?;
    let (id, refresh) = text.split_once('\n')?;
    Some((id.to_string(), refresh.to_string()))
}

pub fn is_connected() -> bool {
    load().is_some()
}

pub fn disconnect() {
    if let Some(p) = store_path() {
        let _ = std::fs::remove_file(p);
    }
    *TOKEN.lock().unwrap() = None;
}

/// A Spotify Client ID is 32 hex characters.
pub fn valid_client_id(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

pub fn base64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i)) as usize & 63] as char);
        }
    }
    s
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    let _ = unsafe { BCryptHash(BCRYPT_SHA256_ALG_HANDLE, None, data, &mut out) };
    out
}

fn random_bytes(n: usize) -> Vec<u8> {
    let mut buf = vec![0u8; n];
    let _ = unsafe { BCryptGenRandom(None, &mut buf, BCRYPT_USE_SYSTEM_PREFERRED_RNG) };
    buf
}

fn form(pairs: &[(&str, &str)]) -> String {
    let esc = |s: &str| Uri::EscapeComponent(&HSTRING::from(s)).map(|h| h.to_string()).unwrap_or_default();
    pairs.iter().map(|(k, v)| format!("{k}={}", esc(v))).collect::<Vec<_>>().join("&")
}

/// GET (or POST a form body) and return the status and response text.
fn http(url: &str, form_body: Option<&str>, bearer: Option<&str>) -> Result<(u16, String)> {
    send(if form_body.is_some() { "POST" } else { "GET" }, url, form_body, bearer)
}

fn send(method: &str, url: &str, form_body: Option<&str>, bearer: Option<&str>) -> Result<(u16, String)> {
    send_typed(method, url, form_body.map(|b| (b, "application/x-www-form-urlencoded")), bearer)
}

fn send_typed(method: &str, url: &str, body: Option<(&str, &str)>, bearer: Option<&str>) -> Result<(u16, String)> {
    let client = HttpClient::new()?;
    let method = HttpMethod::Create(&HSTRING::from(method))?;
    let req = HttpRequestMessage::Create(&method, &Uri::CreateUri(&HSTRING::from(url))?)?;
    if let Some(token) = bearer {
        req.Headers()?.SetAuthorization(&HttpCredentialsHeaderValue::CreateFromSchemeWithToken(h!("Bearer"), &HSTRING::from(token))?)?;
    }
    if let Some((body, media)) = body {
        let content = HttpStringContent::CreateFromStringWithEncodingAndMediaType(&HSTRING::from(body), UnicodeEncoding::Utf8, &HSTRING::from(media))?;
        req.SetContent(&content)?;
    }
    let resp = client.SendRequestAsync(&req)?.join()?;
    let status = resp.StatusCode()?.0 as u16;
    let text = resp.Content()?.ReadAsStringAsync()?.join()?.to_string();
    Ok((status, text))
}

/// Posts to the token endpoint; returns the access token, its lifetime and a new refresh token if one came back.
fn token_request(body: &str) -> Option<(String, u64, Option<String>)> {
    let (status, text) = http("https://accounts.spotify.com/api/token", Some(body), None).ok()?;
    if status != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&text).ok()?;
    Some((v["access_token"].as_str()?.to_string(), v["expires_in"].as_u64().unwrap_or(3600), v["refresh_token"].as_str().map(String::from)))
}

fn remember(token: &str, expires_in: u64) {
    *TOKEN.lock().unwrap() = Some((token.to_string(), Instant::now() + Duration::from_secs(expires_in)));
}

fn access_token() -> Option<String> {
    if let Some((t, until)) = TOKEN.lock().unwrap().clone() {
        if until > Instant::now() + Duration::from_secs(60) {
            return Some(t);
        }
    }
    let (id, refresh) = load()?;
    let (token, expires, new_refresh) =
        token_request(&form(&[("grant_type", "refresh_token"), ("refresh_token", &refresh), ("client_id", &id)]))?;
    if let Some(r) = new_refresh {
        save(&id, &r);
    }
    remember(&token, expires);
    Some(token)
}

struct Callback {
    code: Option<String>,
    state: Option<String>,
    error: Option<String>,
}

/// Reads `code`, `state` and `error` from the first line of the redirect request, if it is for /callback.
fn parse_callback(request: &str) -> Option<Callback> {
    let target = request.lines().next()?.split_whitespace().nth(1)?;
    let query = target.strip_prefix("/callback?")?;
    let get = |key: &str| query.split('&').find_map(|kv| kv.strip_prefix(key)?.strip_prefix('=')).map(String::from);
    Some(Callback { code: get("code"), state: get("state"), error: get("error") })
}

fn track(v: &serde_json::Value) -> Option<Track> {
    let artists = v["artists"].as_array()?.iter().filter_map(|a| a["name"].as_str()).collect::<Vec<_>>().join(", ");
    Some(Track { title: v["name"].as_str()?.to_string(), artists, uri: v["uri"].as_str().unwrap_or("").to_string(), art: None, cover_url: image_url(v), duration_ms: v["duration_ms"].as_u64().unwrap_or(0) as u32 })
}

/// Smallest album image (Spotify lists them largest first).
fn image_url(v: &serde_json::Value) -> Option<String> {
    v["album"]["images"].as_array()?.last()?["url"].as_str().map(String::from)
}

static ART: Mutex<Option<HashMap<String, Arc<Vec<u8>>>>> = Mutex::new(None);

/// Downloads a cover once; later calls reuse it (the queue is refreshed every 20 s).
fn cover(url: &str) -> Option<Arc<Vec<u8>>> {
    if let Some(b) = ART.lock().unwrap().get_or_insert_with(HashMap::new).get(url) {
        return Some(b.clone());
    }
    let buf = HttpClient::new().ok()?.GetBufferAsync(&Uri::CreateUri(&HSTRING::from(url)).ok()?).ok()?.join().ok()?;
    let reader = DataReader::FromBuffer(&buf).ok()?;
    let mut bytes = vec![0u8; buf.Length().ok()? as usize];
    reader.ReadBytes(&mut bytes).ok()?;
    let bytes = Arc::new(bytes);
    ART.lock().unwrap().get_or_insert_with(HashMap::new).insert(url.to_string(), bytes.clone());
    Some(bytes)
}

fn tracks_with_art(list: &[serde_json::Value], max: usize) -> Vec<Track> {
    list.iter().filter_map(track).take(max).collect()
}

/// A cover already downloaded, without waiting.
pub fn cached_cover(url: &str) -> Option<Arc<Vec<u8>>> {
    ART.lock().unwrap().get_or_insert_with(HashMap::new).get(url).cloned()
}

/// Covers waiting to download (newest first, so the rows on screen win) and the ones in flight.
static WANTED: Mutex<(Vec<String>, Vec<String>, bool)> = Mutex::new((Vec::new(), Vec::new(), false));
static WANTED_CV: std::sync::Condvar = std::sync::Condvar::new();

/// Downloads `url` in the background (4 at a time), then posts `msg` to `hwnd` so the row repaints.
pub fn request_cover(url: &str, hwnd: isize, msg: u32) {
    let mut w = WANTED.lock().unwrap();
    if w.0.iter().chain(&w.1).any(|u| u == url) {
        return;
    }
    w.0.push(url.to_string());
    if !w.2 {
        w.2 = true;
        for _ in 0..4 {
            std::thread::spawn(move || {
                let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                loop {
                    let url = {
                        let mut w = WANTED.lock().unwrap();
                        while w.0.is_empty() {
                            w = WANTED_CV.wait(w).unwrap();
                        }
                        let u = w.0.pop().unwrap();
                        w.1.push(u.clone());
                        u
                    };
                    let _ = cover(&url);
                    WANTED.lock().unwrap().1.retain(|u| *u != url);
                    let _ = unsafe {
                        windows::Win32::UI::WindowsAndMessaging::PostMessageW(
                            Some(windows::Win32::Foundation::HWND(hwnd as _)),
                            msg,
                            windows::Win32::Foundation::WPARAM(0),
                            windows::Win32::Foundation::LPARAM(0),
                        )
                    };
                }
            });
        }
    }
    drop(w);
    WANTED_CV.notify_one();
}

fn parse_playback(json: &str) -> Option<Playback> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let item = &v["item"];
    if item["type"].as_str()? != "track" {
        return None;
    }
    let duration_ms = u32::try_from(item["duration_ms"].as_u64()?).ok()?;
    Some(Playback {
        track: track(item)?,
        playing: v["is_playing"].as_bool()?,
        position_ms: u32::try_from(v["progress_ms"].as_u64()?).ok()?,
        duration_ms,
        art_url: image_url(item),
    })
}

pub fn parse_queue(json: &str) -> Option<Queue> {
    let v: serde_json::Value = serde_json::from_str(json).ok()?;
    let next = v["queue"].as_array()?.iter().filter_map(track).take(20).collect();
    Some(Queue { now: track(&v["currently_playing"]), next, context: None })
}

/// Current Spotify Connect playback, or None when unavailable or not playing a track.
pub fn fetch_playback() -> Option<Playback> {
    let token = access_token()?;
    let (status, body) = http("https://api.spotify.com/v1/me/player", None, Some(&token)).ok()?;
    if status == 401 {
        *TOKEN.lock().unwrap() = None;
        return None;
    }
    if status != 200 {
        return None;
    }
    let mut playback = parse_playback(&body)?;
    playback.track.art = playback.art_url.as_deref().and_then(cover);
    Some(playback)
}

/// Spotify Connect volume of the playing device (Spotifast's own slider), as 0..1.
/// Reads and writes go through one worker thread so dragging never blocks the UI; the newest value wins.
struct Volume {
    level: Option<f32>,
    want: Option<f32>,
    asked: Option<Instant>,
    running: bool,
}

static VOLUME: Mutex<Volume> = Mutex::new(Volume { level: None, want: None, asked: None, running: false });

fn volume_worker() {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mut read_at: Option<Instant> = None;
    loop {
        let (want, asked) = {
            let mut v = VOLUME.lock().unwrap();
            (v.want.take(), v.asked)
        };
        if let Some(w) = want {
            let pct = (w.clamp(0.0, 1.0) * 100.0).round() as u32;
            let _ = control("PUT", &format!("https://api.spotify.com/v1/me/player/volume?volume_percent={pct}"));
            read_at = Some(Instant::now()); // the device needs a moment before reads reflect the change
        } else if asked.is_some_and(|a| a.elapsed() < Duration::from_secs(5)) && read_at.is_none_or(|t| t.elapsed() > Duration::from_secs(2)) {
            read_at = Some(Instant::now());
            let level = access_token()
                .and_then(|t| http("https://api.spotify.com/v1/me/player", None, Some(&t)).ok())
                .filter(|(st, _)| *st == 200)
                .and_then(|(_, b)| serde_json::from_str::<serde_json::Value>(&b).ok())
                .and_then(|v| v["device"]["volume_percent"].as_f64());
            let mut v = VOLUME.lock().unwrap();
            if v.want.is_none() {
                v.level = level.map(|p| p as f32 / 100.0);
            }
        }
        std::thread::sleep(Duration::from_millis(120));
    }
}

fn volume_state() -> std::sync::MutexGuard<'static, Volume> {
    let mut v = VOLUME.lock().unwrap();
    if !v.running {
        v.running = true;
        std::thread::spawn(volume_worker);
    }
    v
}

/// Last known device volume (None until the first read arrives).
pub fn volume() -> Option<f32> {
    let mut v = volume_state();
    v.asked = Some(Instant::now());
    v.level
}

pub fn set_volume(level: f32) {
    let mut v = volume_state();
    v.level = Some(level.clamp(0.0, 1.0));
    v.want = v.level;
}

/// Result of a playback change. Premium is required by Spotify; an old login lacks the permission.
#[derive(Debug, PartialEq)]
pub enum Control {
    Ok,
    NeedsPremium,
    NeedsReconnect,
    Failed,
}

fn control(method: &str, url: &str) -> Control {
    control_json(method, url, None)
}

fn control_json(method: &str, url: &str, json: Option<&str>) -> Control {
    let Some(token) = access_token() else { return Control::NeedsReconnect };
    match send_typed(method, url, json.map(|j| (j, "application/json")), Some(&token)) {
        Ok((200..=299, _)) => Control::Ok,
        Ok((_, body)) if body.contains("PREMIUM_REQUIRED") => Control::NeedsPremium,
        Ok((401, _)) => Control::NeedsReconnect,
        Ok((403, body)) if body.contains("scope") => Control::NeedsReconnect,
        _ => Control::Failed,
    }
}

pub fn previous() -> Control {
    control("POST", "https://api.spotify.com/v1/me/player/previous")
}

pub fn next() -> Control {
    control("POST", "https://api.spotify.com/v1/me/player/next")
}

pub fn seek(position_ms: u32) -> Control {
    control("PUT", &format!("https://api.spotify.com/v1/me/player/seek?position_ms={position_ms}"))
}

pub fn set_playing(playing: bool) -> Control {
    let action = if playing { "play" } else { "pause" };
    control("PUT", &format!("https://api.spotify.com/v1/me/player/{action}"))
}

/// Plays the `index`-th song of the queue by skipping to it (the API has no "jump to queue item").
/// Plays the `index`-th song of "up next": straight from the playlist when it belongs to it,
/// otherwise by skipping to it (the API has no "jump to queue item" for songs added by hand).
pub fn play_queued(index: usize, track_uri: &str, context: Option<&Context>) -> Control {
    match context {
        Some(c) if c.tracks.iter().any(|t| t.uri == track_uri) => play_in_context(&c.uri, track_uri),
        // Playlist still loading (or the API didn't say): try jumping inside what is playing before skipping.
        _ => match playing_context() {
            Some(uri) if play_in_context(&uri, track_uri) == Control::Ok => Control::Ok,
            _ => play_from_queue(index),
        },
    }
}

fn playing_context() -> Option<String> {
    let token = access_token()?;
    let (200, body) = http("https://api.spotify.com/v1/me/player", None, Some(&token)).ok()? else { return None };
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    v["context"]["uri"].as_str().map(str::to_string)
}

fn play_from_queue(index: usize) -> Control {
    for _ in 0..=index {
        let c = control("POST", "https://api.spotify.com/v1/me/player/next");
        if c != Control::Ok {
            return c;
        }
    }
    Control::Ok
}

/// Adds a song to the end of a playlist (only works on playlists the user owns or collaborates on).
pub fn add_to_playlist(playlist_uri: &str, track_uri: &str) -> Control {
    let Some(id) = playlist_uri.strip_prefix("spotify:playlist:") else { return Control::Failed };
    let body = serde_json::json!({ "uris": [track_uri] }).to_string();
    let c = control_json("POST", &format!("https://api.spotify.com/v1/playlists/{id}/tracks"), Some(&body));
    if c == Control::Ok {
        *CONTEXT.lock().unwrap() = None; // fetch the playlist again so the new song shows up
    }
    c
}

/// Up to 8 songs on Spotify matching `text`, with covers.
pub fn search(text: &str) -> Vec<Track> {
    let Some(token) = access_token() else { return Vec::new() };
    let q = Uri::EscapeComponent(&HSTRING::from(text)).map(|h| h.to_string()).unwrap_or_default();
    let Ok((200, body)) = http(&format!("https://api.spotify.com/v1/search?type=track&limit=8&q={q}"), None, Some(&token)) else { return Vec::new() };
    let v: serde_json::Value = serde_json::from_str(&body).unwrap_or_default();
    v["tracks"]["items"].as_array().map(|a| tracks_with_art(a, 8)).unwrap_or_default()
}

pub fn add_to_queue(uri: &str) -> Control {
    let q = Uri::EscapeComponent(&HSTRING::from(uri)).map(|h| h.to_string()).unwrap_or_default();
    control("POST", &format!("https://api.spotify.com/v1/me/player/queue?uri={q}"))
}

/// Plays `track` inside its playlist or album, so the songs after it keep playing.
pub fn play_in_context(context: &str, track: &str) -> Control {
    let body = serde_json::json!({ "context_uri": context, "offset": { "uri": track } }).to_string();
    control_json("PUT", "https://api.spotify.com/v1/me/player/play", Some(&body))
}

static CONTEXT: Mutex<Option<Arc<Context>>> = Mutex::new(None);

/// Songs of the playlist or album playing now; fetched again only when it changes.
// shortcut: first 100 songs of a playlist; follow `next` pages if users have bigger ones.
/// Playlist being loaded in the background (big ones take several seconds).
static LOADING: Mutex<Option<String>> = Mutex::new(None);

/// The playing playlist or album if it is already loaded; otherwise starts loading it in the background
/// and returns None, so the queue (and the song's id, which the lyrics need) arrive right away.
fn current_context(token: &str) -> Option<Arc<Context>> {
    let (status, body) = http("https://api.spotify.com/v1/me/player", None, Some(token)).ok()?;
    if status != 200 {
        return None;
    }
    let v: serde_json::Value = serde_json::from_str(&body).ok()?;
    let uri = v["context"]["uri"].as_str()?.to_string();
    if let Some(c) = CONTEXT.lock().unwrap().clone().filter(|c| c.uri == uri) {
        return Some(c);
    }
    let mut loading = LOADING.lock().unwrap();
    if loading.as_deref() != Some(uri.as_str()) {
        *loading = Some(uri.clone());
        let token = token.to_string();
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let _ = load_context(&token, &uri);
            *LOADING.lock().unwrap() = None;
        });
    }
    None
}

fn load_context(token: &str, uri: &str) -> Option<Arc<Context>> {
    let uri = uri.to_string();
    let mut parts = uri.split(':').skip(1);
    let (kind, id) = (parts.next()?, parts.next()?);
    let get = |url: String| -> Option<serde_json::Value> {
        let (st, b) = http(&url, None, Some(token)).ok()?;
        (st == 200).then(|| serde_json::from_str(&b).ok()).flatten()
    };
    let ctx = match kind {
        "playlist" => {
            let name = get(format!("https://api.spotify.com/v1/playlists/{id}?fields=name")).and_then(|j| j["name"].as_str().map(String::from)).unwrap_or_default();
            // Newer API versions call the list "items"; older ones "tracks". Pages hold 100 songs.
            let first = format!("https://api.spotify.com/v1/playlists/{id}/tracks?limit=100");
            let mut page = get(first).or_else(|| get(format!("https://api.spotify.com/v1/playlists/{id}/items?limit=100")))?;
            let mut songs: Vec<serde_json::Value> = Vec::new();
            // shortcut: stops at 5000 songs; raise it if someone has a bigger playlist.
            loop {
                songs.extend(page["items"].as_array()?.iter().map(|i| if i["track"].is_object() { i["track"].clone() } else { i["item"].clone() }));
                match page["next"].as_str() {
                    Some(next) if songs.len() < 5000 => page = get(next.to_string())?,
                    _ => break,
                }
            }
            // No covers here: rows load theirs on demand, so the list shows up right away.
            let tracks = songs.iter().filter_map(track).collect();
            Context { name, uri: uri.clone(), tracks }
        }
        "album" => {
            let j = get(format!("https://api.spotify.com/v1/albums/{id}"))?;
            let url = j["images"].as_array().and_then(|i| i.last()).and_then(|i| i["url"].as_str()).map(String::from);
            let tracks = j["tracks"]["items"].as_array()?.iter().filter_map(track).map(|t| Track { cover_url: url.clone(), ..t }).collect();
            Context { name: j["name"].as_str().unwrap_or("").to_string(), uri: uri.clone(), tracks }
        }
        _ => return None,
    };
    let ctx = Arc::new(ctx);
    *CONTEXT.lock().unwrap() = Some(ctx.clone());
    Some(ctx)
}

/// The user's Spotify queue, or None when not connected or the request fails.
pub fn fetch_queue() -> Option<Queue> {
    let token = access_token()?;
    let (status, text) = http("https://api.spotify.com/v1/me/player/queue", None, Some(&token)).ok()?;
    if status == 401 {
        *TOKEN.lock().unwrap() = None;
    }
    let mut q = (status == 200).then(|| parse_queue(&text)).flatten()?;
    q.context = current_context(&token);
    Some(q)
}

/// Opens the Spotify login in the browser and waits (up to 5 minutes) for the redirect on 127.0.0.1.
pub fn connect(client_id: String, done: impl FnOnce(std::result::Result<(), String>) + Send + 'static) {
    std::thread::spawn(move || {
        let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        done(login(&client_id));
    });
}

fn login(client_id: &str) -> std::result::Result<(), String> {
    let verifier = base64url(&random_bytes(48));
    let challenge = base64url(&sha256(verifier.as_bytes()));
    let state = base64url(&random_bytes(16));
    let listener = TcpListener::bind("127.0.0.1:43821").map_err(|e| format!("A porta 43821 está ocupada ({e})."))?;
    listener.set_nonblocking(true).map_err(|e| e.to_string())?;
    let url = format!(
        "https://accounts.spotify.com/authorize?{}",
        form(&[
            ("client_id", client_id),
            ("response_type", "code"),
            ("redirect_uri", REDIRECT),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("state", &state),
            ("scope", SCOPES),
        ])
    );
    unsafe { ShellExecuteW(None, h!("open"), &HSTRING::from(url), None, None, SW_SHOWNORMAL) };

    let deadline = Instant::now() + Duration::from_secs(300);
    let code = loop {
        match listener.accept() {
            Ok((mut sock, _)) => {
                let _ = sock.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).unwrap_or(0);
                let Some(cb) = parse_callback(&String::from_utf8_lossy(&buf[..n])) else {
                    let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nConnection: close\r\n\r\n");
                    continue; // e.g. the browser asking for /favicon.ico
                };
                let ok = cb.code.is_some() && cb.state.as_deref() == Some(state.as_str());
                let msg = if ok { "Pronto! O Ilha est&aacute; conectado ao Spotify. Pode fechar esta aba." } else { "N&atilde;o deu certo. Tente conectar de novo pelo Ilha." };
                let _ = write!(
                    sock,
                    "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nConnection: close\r\n\r\n\
                     <html><body style=\"margin:0;height:100vh;display:grid;place-items:center;background:#0b0b0c;color:#fff;font-family:Segoe UI,sans-serif\">\
                     <h2 style=\"font-weight:600\">{msg}</h2></body></html>"
                );
                if ok {
                    break cb.code.unwrap_or_default();
                }
                return Err(cb.error.unwrap_or_else(|| "resposta inválida do Spotify".into()));
            }
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                if Instant::now() > deadline {
                    return Err("O login não foi concluído em 5 minutos.".into());
                }
                std::thread::sleep(Duration::from_millis(200));
            }
            Err(e) => return Err(e.to_string()),
        }
    };

    let body = form(&[
        ("grant_type", "authorization_code"),
        ("code", &code),
        ("redirect_uri", REDIRECT),
        ("client_id", client_id),
        ("code_verifier", &verifier),
    ]);
    let (token, expires, refresh) = token_request(&body).ok_or("O Spotify recusou o login. Confira o Client ID e o Redirect URI.")?;
    save(client_id, &refresh.ok_or("O Spotify não devolveu um refresh token.")?);
    remember(&token, expires);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_challenge_matches_rfc7636() {
        assert_eq!(base64url(b"hello"), "aGVsbG8");
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(base64url(&sha256(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
    }

    #[test]
    fn callback_parsing() {
        let cb = parse_callback("GET /callback?code=AQB_x-9&state=abc HTTP/1.1\r\nHost: x\r\n").unwrap();
        assert_eq!((cb.code.as_deref(), cb.state.as_deref(), cb.error), (Some("AQB_x-9"), Some("abc"), None));
        let denied = parse_callback("GET /callback?error=access_denied&state=abc HTTP/1.1").unwrap();
        assert_eq!(denied.error.as_deref(), Some("access_denied"));
        assert!(parse_callback("GET /favicon.ico HTTP/1.1").is_none());
    }

    #[test]
    fn queue_parsing() {
        let json = r#"{"currently_playing":{"name":"Bandoleira","artists":[{"name":"MC Ryan SP"},{"name":"MC Meno K"}]},
            "queue":[{"name":"A","artists":[{"name":"X"}]},{"name":"B","artists":[]}]}"#;
        let q = parse_queue(json).unwrap();
        assert_eq!(q.now.unwrap().artists, "MC Ryan SP, MC Meno K");
        assert_eq!(q.next.len(), 2);
        assert_eq!(q.next[0], Track { title: "A".into(), artists: "X".into(), uri: String::new(), art: None, cover_url: None, duration_ms: 0 });
        assert!(q.context.is_none());
    }

    #[test]
    fn playback_parsing() {
        let playback = parse_playback(
            r#"{"progress_ms":12500,"is_playing":true,"item":{"type":"track","name":"Tocando","uri":"spotify:track:123","duration_ms":189000,"artists":[{"name":"Artista"},{"name":"Convidado"}],"album":{"images":[{"url":"https://example.test/cover.jpg"}]}}}"#,
        )
        .unwrap();
        assert_eq!(playback.track.title, "Tocando");
        assert_eq!(playback.track.artists, "Artista, Convidado");
        assert_eq!(playback.track.uri, "spotify:track:123");
        assert_eq!(playback.position_ms, 12_500);
        assert_eq!(playback.duration_ms, 189_000);
        assert_eq!(playback.art_url.as_deref(), Some("https://example.test/cover.jpg"));
        assert!(playback.playing);
    }

    #[test]
    fn playback_without_track_is_ignored() {
        assert!(parse_playback(r#"{"progress_ms":0,"is_playing":false,"item":null}"#).is_none());
    }

    #[test]
    fn authorization_requests_playlist_and_queue_read_scopes() {
        let scopes: Vec<_> = SCOPES.split_whitespace().collect();
        assert!(scopes.contains(&"playlist-read-private"));
        assert!(scopes.contains(&"playlist-read-collaborative"));
        assert!(scopes.contains(&"user-read-playback-state"));
        assert!(scopes.contains(&"user-read-currently-playing"));
    }

    #[test]
    fn client_id_check() {
        assert!(valid_client_id("0123456789abcdef0123456789ABCDEF"));
        assert!(!valid_client_id("not-an-id"));
    }
}
