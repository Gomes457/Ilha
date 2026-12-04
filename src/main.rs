#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod comp;
mod hud;
mod menu;
mod media;
mod mic;
mod clip;
mod focus;
mod notif;
mod popups;
mod monitor;
mod ocr;
mod shelf;
mod spotify;
mod tasks;
mod weather;

use media::{Cmd, MediaInfo};
use std::cell::RefCell;
use std::mem::ManuallyDrop;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Direct2D::Common::*;
use windows::Win32::Graphics::Direct2D::*;
use windows::Win32::Graphics::DirectWrite::*;
use windows::Win32::Graphics::Dwm::{DwmFlush, DwmSetWindowAttribute, DWMWA_USE_HOSTBACKDROPBRUSH};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::Graphics::Imaging::*;
use windows::Win32::System::Com::{CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::OleInitialize;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;
use windows_numerics::{Matrix3x2, Vector2};

const WM_TRAY: u32 = WM_APP + 1;
const WM_MEDIA: u32 = WM_APP + 2;
const WM_HUD: u32 = WM_APP + 3;
/// Spotify login finished; wparam 1 = connected.
const WM_SPOTIFY: u32 = WM_APP + 4;
/// OCR finished: WPARAM 1 = text copied, 0 = none found.
const WM_OCR: u32 = WM_APP + 5;
/// Spotify play/add finished: WPARAM = spotify::Control as usize * 2 + (1 if it was an add).
const WM_CONTROL: u32 = WM_APP + 6;
/// "Música no microfone" toggled: WPARAM 0 = no VB-CABLE, 1 = on, 2 = off.
const WM_MIC: u32 = WM_APP + 7;
/// A Windows notification arrived (text in notif::LAST).
const WM_NOTIF: u32 = WM_APP + 8;
const HOTKEY_OCR: i32 = 1;
/// HUD kind for a short message (`App::toast`), after hud::KIND_VOLUME / KIND_BRIGHTNESS.
const KIND_TOAST: usize = 2;
const TIMER_ANIM: usize = 1;
const TIMER_SLOW: usize = 2;

// ---- Design system (DIPs). One set of sizes, colours and type for every page. ----
const CANVAS_W: f32 = 400.0;
const CANVAS_H: f32 = 196.0;
const PILL: (f32, f32) = (156.0, 28.0);
/// Closed pill height when the sung line wraps onto two lines.
const PEEK_TALL_H: f32 = 42.0;
/// Closed width when there is no cover: just the equalizer, centred.
const COMPACT_W: f32 = 92.0;
/// Mini pill while a game, video or presentation is full screen.
const GAME: (f32, f32) = (64.0, 20.0);
/// Mini pill width when there is a cover to show next to the equalizer.
const GAME_ART_W: f32 = 96.0;
/// Lyrics peek width in game mode (smaller text, narrower pill).
const GAME_LYRIC_W: f32 = 236.0;
/// "Conectar" button on the empty queue page.
const CONNECT_BTN: D2D_RECT_F = D2D_RECT_F { left: CANVAS_W / 2.0 - 58.0, top: 112.0, right: CANVAS_W / 2.0 + 58.0, bottom: 136.0 };
const HUD_W: f32 = 236.0;
const LYRIC_W: f32 = 296.0;
const OPEN_W: f32 = 360.0;
/// Compact open size for the clock page (no music playing).
/// The music page is a little narrower than the Shelf (which needs room for 5 tiles).
const MUSIC_W: f32 = 332.0;
const MUSIC_X0: f32 = (CANVAS_W - MUSIC_W) / 2.0;
const MUSIC_X1: f32 = MUSIC_X0 + MUSIC_W;
const OPEN_X0: f32 = (CANVAS_W - OPEN_W) / 2.0;
const OPEN_X1: f32 = OPEN_X0 + OPEN_W;
const OPEN_R: f32 = 26.0;
const PAD: f32 = 16.0;
/// Clock page (nothing playing): clock and weather on the left, the month's calendar on the right.
const WIDGET_H: f32 = 132.0;
const MONITOR_H: f32 = 176.0;
const CAL_W: f32 = 140.0;
/// Tasks page: the "new task" field, then one row per task.
const TASK_FIELD: D2D_RECT_F = D2D_RECT_F { left: MUSIC_X0 + PAD, top: 42.0, right: MUSIC_X1 - PAD, bottom: 64.0 };
const TASK_TOP: f32 = 72.0;
const TASK_ROW: f32 = 24.0;
const TASK_ROWS: usize = 4;
/// Water reminder card with the drop mascot.
const WATER_W: f32 = 300.0;
const WATER_H: f32 = 104.0;
const WATER_X0: f32 = (CANVAS_W - WATER_W) / 2.0;
const WATER_BTN: D2D_RECT_F = D2D_RECT_F { left: WATER_X0 + 104.0, top: 68.0, right: WATER_X0 + 228.0, bottom: 92.0 };
const WATER_EVERY: Duration = Duration::from_secs(45 * 60);
const WATER_SHOW: Duration = Duration::from_secs(20);
const WATER_SNOOZE: Duration = Duration::from_secs(10 * 60);
const WATER_GOAL: u32 = 8;
/// Home page height without lyrics; lyrics add LYRICS_H.
const HOME_H: f32 = 126.0;
const LYRICS_TOP: f32 = 60.0;
const LYRICS_H: f32 = 54.0;
const LINE_H: f32 = 18.0;
/// Volume bar on the music page, right of the media buttons (speaker icon just before it).
const VOL_X0: f32 = MUSIC_X1 - PAD - 62.0;
const VOL_X1: f32 = MUSIC_X1 - PAD;
const VOL_ICON_X: f32 = VOL_X0 - 13.0;
/// Queue page: search field, then rows that scroll with the wheel.
const QUEUE_FIELD: D2D_RECT_F = D2D_RECT_F { left: MUSIC_X0 + PAD, top: 38.0, right: MUSIC_X1 - PAD, bottom: 58.0 };
const QUEUE_TOP: f32 = 64.0;
const QUEUE_ROW: f32 = 28.0;
const QUEUE_ROWS: usize = 4;
const BAR_X0: f32 = MUSIC_X0 + 46.0;
const BAR_X1: f32 = MUSIC_X1 - 46.0;
const BTN_GAP: f32 = 48.0;
const BTN_R: f32 = 16.0;
const TEXT_1: f32 = 0.96;
const TEXT_2: f32 = 0.62;
const TEXT_3: f32 = 0.36;
const HUD_SHOW: Duration = Duration::from_millis(1600);
/// Shows each lyric line slightly early; the reported position lags the audio a little.
const LYRICS_LEAD_MS: u32 = 300;

/// Progress bar and media buttons sit at fixed distances from the bottom of the open notch.
fn bar_y(h: f32) -> f32 {
    h - 46.0
}

fn btn_y(h: f32) -> f32 {
    h - 20.0
}

const DIAS: [&str; 7] = ["domingo", "segunda", "terça", "quarta", "quinta", "sexta", "sábado"];
const MESES: [&str; 12] = ["jan", "fev", "mar", "abr", "mai", "jun", "jul", "ago", "set", "out", "nov", "dez"];

thread_local! {
    static APP: RefCell<Option<App>> = const { RefCell::new(None) };
    /// A Shelf file waiting to be dragged out; DoDragDrop must run after the App borrow ends.
    static DRAG_OUT: RefCell<Option<String>> = const { RefCell::new(None) };
    /// The tray menu was asked for; like DoDragDrop it runs a modal loop, so it opens after the App borrow ends.
    static MENU_REQ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    /// The queue page's "Conectar" button was clicked (the login opens message boxes, so it runs after the borrow).
    static CONNECT_REQ: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn lerp(a: f32, b: f32, t: f32) -> f32 {
    a + (b - a) * t
}

fn smooth(t: f32) -> f32 {
    t * t * (3.0 - 2.0 * t)
}

/// Ease-out with a small overshoot past 1 before settling (motion that lands, not stops).
fn back_out(t: f32) -> f32 {
    let (c1, t) = (1.70158, t.clamp(0.0, 1.0) - 1.0);
    1.0 + (c1 + 1.0) * t * t * t + c1 * t * t
}

/// Entrance of the `i`-th block of a page (header, body, controls): each starts a beat after the
/// previous one and rises into place. Returns (opacity, downward offset).
fn stagger(reveal: f32, i: usize) -> (f32, f32) {
    let t = (reveal * 1.5 - i as f32 * 0.22).clamp(0.0, 1.0);
    (smooth(t), (1.0 - back_out(t)) * 9.0)
}

/// Moves `v` a fraction of the way to `to`, snapping when close.
fn approach(v: &mut f32, to: f32, k: f32) {
    *v += (to - *v) * k;
    if (*v - to).abs() < 0.002 {
        *v = to;
    }
}

fn rgba(r: f32, g: f32, b: f32, a: f32) -> D2D1_COLOR_F {
    D2D1_COLOR_F { r, g, b, a }
}

fn ink(k: f32) -> D2D1_COLOR_F {
    rgba(1.0, 1.0, 1.0, k)
}

/// Brand gradient (gold, orange, deep orange) on black, same stops as the lion icon.
const BRAND: [(f32, [f32; 3]); 3] = [
    (0.0, [0xFF as f32 / 255.0, 0xC2 as f32 / 255.0, 0x3D as f32 / 255.0]),
    (0.5, [0xFF as f32 / 255.0, 0x8A as f32 / 255.0, 0x1F as f32 / 255.0]),
    (1.0, [0xFF as f32 / 255.0, 0x54 as f32 / 255.0, 0x18 as f32 / 255.0]),
];

fn brand(t: f32, a: f32) -> D2D1_COLOR_F {
    let t = t.clamp(0.0, 1.0);
    let (i, k) = if t <= 0.5 { (0, t / 0.5) } else { (1, (t - 0.5) / 0.5) };
    let (c0, c1) = (BRAND[i].1, BRAND[i + 1].1);
    rgba(lerp(c0[0], c1[0], k), lerp(c0[1], c1[1], k), lerp(c0[2], c1[2], k), a)
}

fn rect(left: f32, top: f32, right: f32, bottom: f32) -> D2D_RECT_F {
    D2D_RECT_F { left, top, right, bottom }
}

fn rounded(r: D2D_RECT_F, radius: f32) -> D2D1_ROUNDED_RECT {
    D2D1_ROUNDED_RECT { rect: r, radiusX: radius, radiusY: radius }
}

/// Bold, minimal glyphs drawn as filled geometry (the Segoe outline icons looked thin).
#[derive(Clone, Copy, PartialEq, Debug)]
enum Icon {
    Play,
    Pause,
    Prev,
    Next,
    Note,
    Folder,
    Clock,
    Queue,
    Volume,
    Muted,
    Tasks,
    Monitor,
    Clip,
    Focus,
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum Page {
    Home,
    Tasks,
    Queue,
    Shelf,
    Monitor,
    Clip,
    Focus,
}

/// Pages in order. The open notch shows only the current page's icon in its top-right corner:
/// the wheel over it (or a click) moves to the next page, so titles keep the whole width.
const PAGES: [Page; 7] = [Page::Home, Page::Tasks, Page::Focus, Page::Queue, Page::Clip, Page::Shelf, Page::Monitor];
const CLIP_TOP: f32 = 44.0;
const CLIP_ROW: f32 = 26.0;
const CLIP_ROWS: usize = 5;
const FOCUS_GO: D2D_RECT_F = D2D_RECT_F { left: MUSIC_X1 - PAD - 184.0, top: 52.0, right: MUSIC_X1 - PAD - 96.0, bottom: 80.0 };
const FOCUS_RESET: D2D_RECT_F = D2D_RECT_F { left: MUSIC_X1 - PAD - 88.0, top: 52.0, right: MUSIC_X1 - PAD, bottom: 80.0 };

/// Clipboard history entry under a point, for a list scrolled by `scroll`.
fn clip_at(y: f32, len: usize, scroll: usize) -> Option<usize> {
    let i = ((y - CLIP_TOP) / CLIP_ROW).floor();
    (y >= CLIP_TOP && i >= 0.0 && (i as usize) < CLIP_ROWS && scroll + (i as usize) < len).then(|| scroll + i as usize)
}
const TAB_Y: f32 = 22.0;
/// Page switch centre, this far left of the open notch's right edge.
const SWITCH_DX: f32 = 24.0;
/// Header text stops this far left of the right edge, clear of the page switch.
const HEADER_END: f32 = 74.0;
/// The lion mascot sits in the header, just left of the page switch.
const MASCOT_DX: f32 = 54.0;
const CLEAR: D2D_RECT_F = D2D_RECT_F { left: OPEN_X1 - 190.0, top: 10.0, right: OPEN_X1 - 130.0, bottom: 34.0 };

fn switch_at(x: f32, y: f32, right: f32) -> bool {
    (x - (right - SWITCH_DX)).abs() <= 20.0 && y <= TAB_Y + 18.0
}

/// The page `step` places after `page` (wrapping around).
fn page_after(page: Page, step: i32) -> Page {
    let i = PAGES.iter().position(|p| *p == page).unwrap_or(0) as i32;
    PAGES[(i + step).rem_euclid(PAGES.len() as i32) as usize]
}

fn inside(r: &D2D_RECT_F, x: f32, y: f32) -> bool {
    (r.left..r.right).contains(&x) && (r.top..r.bottom).contains(&y)
}

/// Media button under a point (canvas DIPs) when the notch is open at height `h`.
fn button_at(x: f32, y: f32, h: f32) -> Option<Cmd> {
    let (cx, by) = (CANVAS_W / 2.0, btn_y(h));
    [(cx - BTN_GAP, Cmd::Prev), (cx, Cmd::Toggle), (cx + BTN_GAP, Cmd::Next)]
        .into_iter()
        .find(|(bx, _)| (x - bx).powi(2) + (y - by).powi(2) <= BTN_R * BTN_R)
        .map(|(_, c)| c)
}

/// Fraction of the track under a point on the progress bar (generous vertical hit area).
fn seek_at(x: f32, y: f32, h: f32) -> Option<f32> {
    ((y - bar_y(h)).abs() <= 9.0 && (BAR_X0 - 6.0..=BAR_X1 + 6.0).contains(&x)).then(|| seek_frac(x))
}

fn seek_frac(x: f32) -> f32 {
    ((x - BAR_X0) / (BAR_X1 - BAR_X0)).clamp(0.0, 1.0)
}

/// Column (0 = Sunday) of the 1st of the month, and the month's length, from today's date.
fn month_grid(day: u16, weekday: u16, month: u16, year: u16) -> (usize, u16) {
    let first = (weekday as i32 - (day as i32 - 1)).rem_euclid(7) as usize;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let days = match month {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
    (first, days)
}

/// Task row under a point on the tasks page.
fn task_at(y: f32, len: usize) -> Option<usize> {
    let i = ((y - TASK_TOP) / TASK_ROW).floor();
    (y >= TASK_TOP && i >= 0.0 && (i as usize) < len.min(TASK_ROWS)).then_some(i as usize)
}

/// Row under a point on the queue page (before scrolling), for a list starting at `top`.
/// Scroll bar thumb (top, bottom) for a list of `len` rows scrolled to `scroll`; None when all rows fit.
fn scroll_thumb(len: usize, scroll: usize, top: f32) -> Option<(f32, f32)> {
    if len <= QUEUE_ROWS {
        return None;
    }
    let h = QUEUE_ROWS as f32 * QUEUE_ROW - 4.0;
    let thumb = (h * QUEUE_ROWS as f32 / len as f32).max(14.0);
    let f = scroll as f32 / (len - QUEUE_ROWS) as f32;
    let y = top + 2.0 + f * (h - thumb);
    Some((y, y + thumb))
}

/// Scroll position for the bar dragged to height `y`.
fn scroll_from_bar(len: usize, y: f32, top: f32) -> usize {
    let h = QUEUE_ROWS as f32 * QUEUE_ROW - 4.0;
    let f = ((y - top - 2.0) / h).clamp(0.0, 1.0);
    (f * len.saturating_sub(QUEUE_ROWS) as f32).round() as usize
}

fn list_row(y: f32, top: f32) -> Option<usize> {
    let i = ((y - top) / QUEUE_ROW).floor();
    (y >= top && i >= 0.0 && (i as usize) < QUEUE_ROWS).then_some(i as usize)
}

/// "Playlist" and "Fila" switches in the queue page's header, for a page starting at `left`.
fn view_tabs(left: f32) -> (D2D_RECT_F, D2D_RECT_F) {
    (rect(left + PAD, 10.0, left + PAD + 66.0, 34.0), rect(left + PAD + 76.0, 10.0, left + PAD + 112.0, 34.0))
}

/// The "Adicionar à fila" button that the "•••" of a playlist row opens.
fn menu_chip(right: f32, row_y: f32) -> D2D_RECT_F {
    rect(right - 150.0, row_y + 3.0, right - 26.0, row_y + 25.0)
}

fn lyric_seek_ms(ms: u32, duration_ms: u32) -> u32 {
    if duration_ms == 0 { ms } else { ms.min(duration_ms.saturating_sub(500)) }
}

fn mmss(ms: u32) -> String {
    let s = ms / 1000;
    format!("{}:{:02}", s / 60, s % 60)
}

/// Opacity of a lyric line `d` lines away from the one being sung (Spotify-style dimming).
/// The sung line is bright, the others dim; lines more than one row from the view centre fade out.
fn lyric_alpha(d: f32, sung: bool) -> f32 {
    let visible = 1.0 - (d.abs() - 1.0).clamp(0.0, 1.0);
    visible * if sung { 1.0 } else { TEXT_3 }
}

/// Lyric index at height `y` in a list centred on `mid` and scrolled to `scroll`.
fn line_under(y: f32, mid: f32, line_h: f32, scroll: f32) -> Option<usize> {
    let i = (scroll + (y - mid) / line_h).round();
    (i >= 0.0).then_some(i as usize)
}

fn lyric_wraps(text_w: f32, area_w: f32, wrapped_h: f32, area_h: f32, line_h: f32) -> bool {
    text_w > area_w && wrapped_h > line_h && wrapped_h <= area_h
}

struct Fonts {
    title: IDWriteTextFormat,
    title_big: IDWriteTextFormat,
    display_center: IDWriteTextFormat,
    /// Bold lyric line in the closed pill (normal and game sizes).
    peek: IDWriteTextFormat,
    peek_small: IDWriteTextFormat,
    body: IDWriteTextFormat,
    label_center: IDWriteTextFormat,
    caption_start: IDWriteTextFormat,
    caption_end: IDWriteTextFormat,
    caption: IDWriteTextFormat,
    lyric: IDWriteTextFormat,
    lyric_wrap: IDWriteTextFormat,
    peek_wrap: IDWriteTextFormat,
    icon: IDWriteTextFormat,
    icon_play: IDWriteTextFormat,
    icon_small: IDWriteTextFormat,
    tiny: IDWriteTextFormat,
    clock_lead: IDWriteTextFormat,
}

struct App {
    hwnd: HWND,
    comp: comp::Comp,
    /// Device context used to create resources; while drawing it is swapped for the surface's.
    rt: ID2D1DeviceContext,
    brush: ID2D1SolidColorBrush,
    grad: ID2D1LinearGradientBrush,
    rim: ID2D1LinearGradientBrush,
    fade: ID2D1LinearGradientBrush,
    factory: ID2D1Factory,
    round: ID2D1StrokeStyle,
    sheen: ID2D1LinearGradientBrush,
    /// Liquid-glass lens: light refracted through the thick rim (bright at the bottom, faint at the top)
    /// and a specular glint on the edge that follows the mouse.
    lens: ID2D1LinearGradientBrush,
    glint: ID2D1RadialGradientBrush,
    dw: IDWriteFactory,
    wic: IWICImagingFactory,
    art: Option<ID2D1Bitmap>,
    art_src: Option<Arc<Vec<u8>>>,
    fonts: Fonts,
    scale: f32,
    region: (i32, i32, i32),
    t: f32,
    /// Open/close is a spring: velocity of `t`.
    t_vel: f32,
    last_tick: Instant,
    /// Closed width without the HUD/lyrics peek (narrower when there is no cover).
    base_w: f32,
    /// Closed height (smaller in game mode) and whether something is full screen.
    base_h: f32,
    game: bool,
    /// 0→1 after a page switch (content slides in from `page_dir`), after a track change, and a play-button press pulse.
    page_t: f32,
    page_dir: f32,
    track_t: f32,
    last_title: String,
    press_pulse: f32,
    /// 0 to 1 after the notch opens or the page changes; drives the staggered entrance.
    reveal: f32,
    /// Hover glow and press dip of the prev / play / next buttons.
    btn_hover: [f32; 3],
    btn_press: [f32; 3],
    target: f32,
    hover: bool,
    phase: f32,
    anim_on: bool,
    open_w: f32,
    open_h: f32,
    media: Arc<Mutex<MediaInfo>>,
    remote: media::Remote,
    usage: Arc<Mutex<monitor::Usage>>,
    /// RAM, CPU and GPU as the gauges show them (they glide to each new sample).
    gauges: [f32; 3],
    /// Seek position (0..1) while the progress bar is being dragged.
    drag: Option<f32>,
    /// Volume (0..1) while the volume bar is being dragged.
    vol_drag: Option<f32>,
    /// Closed notch widens to show the sung line.
    lyr_t: f32,
    lyr_target: f32,
    /// Open home page grows to fit the lyrics list.
    ly_space: f32,
    /// Smoothly scrolling line index; the list glides to the current line like Spotify.
    lyr_scroll: f32,
    lyr_src: Option<Arc<media::Lyrics>>,
    /// Line being sung, and how far the wheel has scrolled away from it (lines) until `user_until`.
    lyr_idx: Option<usize>,
    user_scroll: f32,
    user_until: Option<Instant>,
    page: Page,
    /// Spotify account connected (cached: checking means decrypting a file).
    spotify_on: bool,
    shelf: Vec<String>,
    shelf_icons: Vec<Option<ID2D1Bitmap>>,
    /// Files are being dragged over the notch.
    drop_hover: bool,
    /// Last mouse position over the notch (canvas DIPs), for hover feedback.
    cursor: Option<(f32, f32)>,
    /// Tile pressed on the Shelf and where, to tell a click from a drag.
    press: Option<(usize, f32, f32)>,
    hud_kind: usize,
    hud_level: f32,
    hud_muted: bool,
    hud_t: f32,
    hud_target: f32,
    hud_until: Option<Instant>,
    brightness_seen: bool,
    tasks: Vec<tasks::Task>,
    clips: Vec<String>,
    clip_scroll: usize,
    focus: focus::Focus,
    /// Text of the task being typed (the notch has keyboard focus meanwhile).
    editing: Option<String>,
    /// Page whose field is being typed in (Tasks or Queue).
    edit_page: Page,
    /// Queue page shows the playing playlist (true) or Spotify's "up next" (false).
    show_playlist: bool,
    /// Text the playlist is filtered by (kept after Enter, cleared by Esc).
    filter: String,
    /// Row whose "…" menu is open (index into the filtered list).
    row_menu: Option<usize>,
    /// Spotify search for the typed text (query, songs), offered below the playlist's own matches.
    found: Arc<Mutex<Option<(String, Vec<spotify::Track>)>>>,
    queue_scroll: usize,
    /// Decoded list covers, keyed by their URL.
    covers: std::collections::HashMap<String, ID2D1Bitmap>,
    /// The list's scroll bar is being dragged.
    list_drag: bool,
    toast: String,
    /// App logo shown in the toast (notifications only).
    toast_icon: Option<ID2D1Bitmap>,
    popups: popups::Watch,
    /// Water reminder: showing now, when it hides by itself, when the next one is due, cups today.
    water: bool,
    water_until: Option<Instant>,
    water_due: Instant,
    cups: u32,
    cups_day: u16,
    water_grad: ID2D1LinearGradientBrush,
    weather: Arc<Mutex<Option<weather::Weather>>>,
}

/// Inter (SIL Open Font License, see assets/fonts/Inter-LICENSE.txt), embedded so the app looks the same on every PC.
static INTER: &[u8] = include_bytes!("../assets/fonts/InterVariable.ttf");

/// A font family name plus the collection it lives in (None = installed system fonts).
type Face = (HSTRING, Option<IDWriteFontCollection>);

/// Loads the embedded Inter into a private DirectWrite collection, without installing it in Windows.
unsafe fn inter_face(dw: &IDWriteFactory) -> Result<Face> {
    let f5: IDWriteFactory5 = dw.cast()?;
    let loader = f5.CreateInMemoryFontFileLoader()?;
    f5.RegisterFontFileLoader(&loader)?;
    let file = loader.CreateInMemoryFontFileReference(&f5, INTER.as_ptr() as _, INTER.len() as u32, None)?;
    let builder = f5.CreateFontSetBuilder()?;
    builder.AddFontFile(&file)?;
    let coll: IDWriteFontCollection = f5.CreateFontCollectionFromFontSet(&builder.CreateFontSet()?)?.cast()?;
    // The variable font registers its own family name ("Inter Variable"), so read it instead of guessing.
    let names = coll.GetFontFamily(0)?.GetFamilyNames()?;
    let len = names.GetStringLength(0)? as usize;
    let mut buf = vec![0u16; len + 1];
    names.GetString(0, &mut buf)?;
    Ok((HSTRING::from_wide(&buf[..len]), Some(coll)))
}

/// An installed font family, if this PC has it.
unsafe fn system_face(dw: &IDWriteFactory, name: &str) -> Option<Face> {
    let mut coll = None;
    dw.GetSystemFontCollection(&mut coll, false).ok()?;
    let (mut index, mut exists) = (0u32, BOOL(0));
    coll?.FindFamilyName(&HSTRING::from(name), &mut index, &mut exists).ok()?;
    exists.as_bool().then(|| (HSTRING::from(name), None))
}

unsafe fn text_format(
    dw: &IDWriteFactory,
    face: &Face,
    size: f32,
    weight: DWRITE_FONT_WEIGHT,
    align: DWRITE_TEXT_ALIGNMENT,
) -> Result<IDWriteTextFormat> {
    let f = dw.CreateTextFormat(&face.0, face.1.as_ref(), weight, DWRITE_FONT_STYLE_NORMAL, DWRITE_FONT_STRETCH_NORMAL, size, w!("pt-br"))?;
    f.SetTextAlignment(align)?;
    f.SetParagraphAlignment(DWRITE_PARAGRAPH_ALIGNMENT_CENTER)?;
    f.SetWordWrapping(DWRITE_WORD_WRAPPING_NO_WRAP)?;
    let sign = dw.CreateEllipsisTrimmingSign(&f)?;
    f.SetTrimming(
        &DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_CHARACTER, delimiter: 0, delimiterCount: 0 },
        &sign,
    )?;
    Ok(f)
}

unsafe fn gradient(rt: &ID2D1DeviceContext, stops: &[D2D1_GRADIENT_STOP]) -> Result<ID2D1LinearGradientBrush> {
    let stops = ID2D1RenderTarget::CreateGradientStopCollection(rt, stops, D2D1_GAMMA_2_2, D2D1_EXTEND_MODE_CLAMP)?;
    rt.CreateLinearGradientBrush(
        &D2D1_LINEAR_GRADIENT_BRUSH_PROPERTIES { startPoint: Vector2 { X: 0.0, Y: 0.0 }, endPoint: Vector2 { X: 1.0, Y: 0.0 } },
        None,
        &stops,
    )
}

impl App {
    unsafe fn new(hwnd: HWND, media: Arc<Mutex<MediaInfo>>, remote: media::Remote) -> Result<App> {
        // Primary monitor, top-center, DPI-aware.
        let mon = MonitorFromPoint(POINT { x: 0, y: 0 }, MONITOR_DEFAULTTOPRIMARY);
        let mut mi = MONITORINFO { cbSize: size_of::<MONITORINFO>() as u32, ..Default::default() };
        let _ = GetMonitorInfoW(mon, &mut mi);
        let (mut dpi, mut _dy) = (96u32, 96u32);
        let _ = GetDpiForMonitor(mon, MDT_EFFECTIVE_DPI, &mut dpi, &mut _dy);
        let scale = dpi as f32 / 96.0;
        let (w, h) = ((CANVAS_W * scale).ceil() as i32, (CANVAS_H * scale).ceil() as i32);
        let mw = mi.rcMonitor.right - mi.rcMonitor.left;
        SetWindowPos(hwnd, Some(HWND_TOPMOST), mi.rcMonitor.left + (mw - w) / 2, mi.rcMonitor.top, w, h, SWP_NOACTIVATE)?;

        let comp = comp::Comp::new(hwnd, w as f32, h as f32)?;
        let rt = comp.device.CreateDeviceContext(D2D1_DEVICE_CONTEXT_OPTIONS_NONE)?;
        rt.SetDpi(dpi as f32, dpi as f32);
        let brush = rt.CreateSolidColorBrush(&ink(1.0), None)?;
        let grad = gradient(&rt, &BRAND.map(|(position, _)| D2D1_GRADIENT_STOP { position, color: brand(position, 1.0) }))?;
        // Glass rim: faint at the top edge, brighter towards the bottom where light "pools" in the glass.
        let rim = gradient(
            &rt,
            &[D2D1_GRADIENT_STOP { position: 0.0, color: ink(0.03) }, D2D1_GRADIENT_STOP { position: 1.0, color: ink(0.30) }],
        )?;
        // Soft sheen across the upper glass that fades out with no visible edge.
        let lens = gradient(
            &rt,
            &[
                D2D1_GRADIENT_STOP { position: 0.0, color: ink(0.10) },
                D2D1_GRADIENT_STOP { position: 0.45, color: ink(0.015) },
                D2D1_GRADIENT_STOP { position: 1.0, color: ink(0.20) },
            ],
        )?;
        let glint_stops = ID2D1RenderTarget::CreateGradientStopCollection(
            &rt,
            &[
                D2D1_GRADIENT_STOP { position: 0.0, color: ink(0.85) },
                D2D1_GRADIENT_STOP { position: 0.35, color: ink(0.30) },
                D2D1_GRADIENT_STOP { position: 1.0, color: ink(0.0) },
            ],
            D2D1_GAMMA_2_2,
            D2D1_EXTEND_MODE_CLAMP,
        )?;
        let glint = rt.CreateRadialGradientBrush(
            &D2D1_RADIAL_GRADIENT_BRUSH_PROPERTIES { center: Vector2 { X: 0.0, Y: 0.0 }, gradientOriginOffset: Vector2 { X: 0.0, Y: 0.0 }, radiusX: 90.0, radiusY: 40.0 },
            None,
            &glint_stops,
        )?;
        let sheen = gradient(
            &rt,
            &[D2D1_GRADIENT_STOP { position: 0.0, color: ink(0.06) }, D2D1_GRADIENT_STOP { position: 1.0, color: ink(0.0) }],
        )?;
        // Opacity mask for the brand glow: transparent at the top, opaque at the bottom.
        let fade = gradient(
            &rt,
            &[D2D1_GRADIENT_STOP { position: 0.0, color: ink(0.0) }, D2D1_GRADIENT_STOP { position: 1.0, color: ink(1.0) }],
        )?;
        let water_grad = gradient(
            &rt,
            &[
                D2D1_GRADIENT_STOP { position: 0.0, color: rgba(0.45, 0.82, 1.0, 1.0) },
                D2D1_GRADIENT_STOP { position: 1.0, color: rgba(0.10, 0.45, 1.0, 1.0) },
            ],
        )?;
        let factory: ID2D1Factory = rt.GetFactory()?;
        let round = factory.CreateStrokeStyle(
            &D2D1_STROKE_STYLE_PROPERTIES {
                startCap: D2D1_CAP_STYLE_ROUND,
                endCap: D2D1_CAP_STYLE_ROUND,
                lineJoin: D2D1_LINE_JOIN_ROUND,
                ..Default::default()
            },
            None,
        )?;
        let wic: IWICImagingFactory = CoCreateInstance(&CLSID_WICImagingFactory, None, CLSCTX_INPROC_SERVER)?;

        let dw: IDWriteFactory = DWriteCreateFactory(DWRITE_FACTORY_TYPE_SHARED)?;
        let ui = inter_face(&dw).unwrap_or_else(|_| (HSTRING::from("Segoe UI Variable Text"), None));
        let ic: Face = (HSTRING::from("Segoe Fluent Icons"), None);
        // Titles use the rounded, heavy GROBOLD when installed; body text stays in Inter for legibility.
        let display = system_face(&dw, "GROBOLD").unwrap_or_else(|| ui.clone());
        let (lead, center, trail) = (DWRITE_TEXT_ALIGNMENT_LEADING, DWRITE_TEXT_ALIGNMENT_CENTER, DWRITE_TEXT_ALIGNMENT_TRAILING);
        let (semi, normal) = (DWRITE_FONT_WEIGHT_SEMI_BOLD, DWRITE_FONT_WEIGHT_NORMAL);
        let peek_wrap = text_format(&dw, &ui, 12.5, DWRITE_FONT_WEIGHT_BOLD, center)?;
        peek_wrap.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        let lyric_wrap = text_format(&dw, &ui, 13.0, DWRITE_FONT_WEIGHT_BOLD, center)?;
        lyric_wrap.SetWordWrapping(DWRITE_WORD_WRAPPING_WRAP)?;
        lyric_wrap.SetTrimming(&DWRITE_TRIMMING { granularity: DWRITE_TRIMMING_GRANULARITY_NONE, delimiter: 0, delimiterCount: 0 }, None)?;
        let fonts = Fonts {
            title: text_format(&dw, &display, 13.5, normal, lead)?,
            title_big: text_format(&dw, &display, 17.0, normal, lead)?,
            display_center: text_format(&dw, &display, 14.0, normal, center)?,
            peek: text_format(&dw, &ui, 12.5, DWRITE_FONT_WEIGHT_BOLD, center)?,
            peek_small: text_format(&dw, &ui, 11.0, DWRITE_FONT_WEIGHT_BOLD, center)?,
            body: text_format(&dw, &ui, 11.5, semi, lead)?,
            label_center: text_format(&dw, &ui, 12.0, semi, center)?,
            caption_start: text_format(&dw, &ui, 10.5, normal, trail)?,
            caption_end: text_format(&dw, &ui, 10.5, normal, lead)?,
            caption: text_format(&dw, &ui, 10.5, normal, center)?,
            lyric: text_format(&dw, &ui, 13.0, DWRITE_FONT_WEIGHT_BOLD, center)?,
            lyric_wrap,
            peek_wrap,
            icon: text_format(&dw, &ic, 16.0, normal, center)?,
            icon_play: text_format(&dw, &ic, 20.0, normal, center)?,
            icon_small: text_format(&dw, &ic, 12.0, normal, center)?,
            tiny: text_format(&dw, &ui, 9.5, semi, center)?,
            clock_lead: text_format(&dw, &display, 28.0, normal, lead)?,
        };

        Ok(App {
            hwnd,
            comp,
            rt,
            brush,
            grad,
            rim,
            fade,
            factory,
            round,
            sheen,
            lens,
            glint,
            dw,
            wic,
            art: None,
            art_src: None,
            fonts,
            scale,
            region: (0, 0, 0),
            t: 0.0,
            t_vel: 0.0,
            last_tick: Instant::now(),
            base_w: PILL.0,
            base_h: PILL.1,
            game: false,
            page_t: 1.0,
            page_dir: 1.0,
            track_t: 1.0,
            last_title: String::new(),
            press_pulse: 0.0,
            reveal: 0.0,
            btn_hover: [0.0; 3],
            btn_press: [0.0; 3],
            target: 0.0,
            hover: false,
            phase: 0.0,
            anim_on: false,
            open_w: OPEN_W,
            open_h: HOME_H,
            media,
            remote,
            usage: monitor::start(),
            gauges: [0.0; 3],
            drag: None,
            vol_drag: None,
            lyr_t: 0.0,
            lyr_target: 0.0,
            ly_space: 0.0,
            lyr_scroll: -1.0,
            lyr_src: None,
            lyr_idx: None,
            user_scroll: 0.0,
            user_until: None,
            page: Page::Home,
            spotify_on: spotify::is_connected(),
            shelf: Vec::new(),
            shelf_icons: Vec::new(),
            drop_hover: false,
            cursor: None,
            press: None,
            hud_kind: hud::KIND_VOLUME,
            hud_level: 0.0,
            hud_muted: false,
            hud_t: 0.0,
            hud_target: 0.0,
            hud_until: None,
            brightness_seen: false,
            tasks: tasks::load(),
            clips: clip::load(),
            clip_scroll: 0,
            focus: focus::Focus::load(),
            editing: None,
            edit_page: Page::Tasks,
            show_playlist: true,
            filter: String::new(),
            row_menu: None,
            found: Arc::new(Mutex::new(None)),
            queue_scroll: 0,
            covers: std::collections::HashMap::new(),
            list_drag: false,
            toast: String::new(),
            toast_icon: None,
            popups: popups::Watch::default(),
            water: false,
            water_until: None,
            water_due: Instant::now() + WATER_EVERY,
            cups: 0,
            cups_day: GetLocalTime().wDay,
            water_grad,
            weather: Arc::new(Mutex::new(None)),
        })
    }

    unsafe fn wic_to_d2d(&self, source: &IWICBitmapSource) -> Result<ID2D1Bitmap> {
        let conv = self.wic.CreateFormatConverter()?;
        conv.Initialize(source, &GUID_WICPixelFormat32bppPBGRA, WICBitmapDitherTypeNone, None, 0.0, WICBitmapPaletteTypeMedianCut)?;
        self.rt.CreateBitmapFromWicBitmap(&conv, None)?.cast()
    }

    unsafe fn decode_art(&self, bytes: &[u8]) -> Result<ID2D1Bitmap> {
        let stream = self.wic.CreateStream()?;
        stream.InitializeFromMemory(bytes)?;
        let decoder = self.wic.CreateDecoderFromStream(&stream, std::ptr::null(), WICDecodeMetadataCacheOnDemand)?;
        self.wic_to_d2d(&decoder.GetFrame(0)?.cast()?)
    }

    unsafe fn file_icon(&self, path: &str) -> Result<ID2D1Bitmap> {
        let hbm = shelf::file_image(path, (34.0 * self.scale).round() as i32)?;
        let wb = self.wic.CreateBitmapFromHBITMAP(hbm, HPALETTE::default(), WICBitmapUsePremultipliedAlpha);
        let _ = DeleteObject(hbm.into());
        self.wic_to_d2d(&wb?.cast()?)
    }

    /// Saves the Shelf and reloads the icons of the visible tiles.
    fn shelf_changed(&mut self) {
        shelf::save(&self.shelf);
        self.shelf_icons = self.shelf.iter().take(shelf::MAX_VISIBLE).map(|p| unsafe { self.file_icon(p) }.ok()).collect();
        let _ = self.render();
    }

    fn on_drop(&mut self, ev: shelf::DropEvent) {
        match ev {
            shelf::DropEvent::Enter => {
                self.drop_hover = true;
                self.page = Page::Shelf;
                self.target = 1.0;
            }
            shelf::DropEvent::Leave => {
                self.drop_hover = false;
                self.target = 0.0;
                self.hover = false;
            }
            shelf::DropEvent::Drop(files) => {
                self.drop_hover = false;
                shelf::merge(&mut self.shelf, files);
                self.shelf_changed();
                // Stay open while the cursor is still on the notch; WM_MOUSELEAVE closes it.
                self.hover = true;
                self.track_leave();
            }
        }
        self.sync_timer();
        let _ = self.render();
    }

    /// Re-decodes the cover only when the media thread hands over new bytes.
    fn sync_art(&mut self, m: &MediaInfo) {
        let same = match (&m.art, &self.art_src) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if !same {
            self.art = m.art.as_ref().and_then(|b| unsafe { self.decode_art(b) }.ok());
            self.art_src = m.art.clone();
        }
    }

    /// Fills a rounded rect with the album art, cropped to cover it. Returns false when there is no art.
    fn draw_art(&self, r: D2D_RECT_F, radius: f32, a: f32) -> bool {
        let Some(bmp) = &self.art else { return false };
        unsafe {
            let size = bmp.GetSize();
            let Ok(brush) = self.rt.CreateBitmapBrush(bmp, None, None) else { return false };
            let (w, h) = (r.right - r.left, r.bottom - r.top);
            let s = (w / size.width).max(h / size.height);
            brush.SetTransform(&Matrix3x2 {
                M11: s,
                M12: 0.0,
                M21: 0.0,
                M22: s,
                M31: r.left + (w - size.width * s) / 2.0,
                M32: r.top + (h - size.height * s) / 2.0,
            });
            brush.SetOpacity(a);
            self.rt.FillRoundedRectangle(&rounded(r, radius), &brush);
        }
        true
    }

    /// Album art, or a neutral tile with a note when the player gives none.
    fn draw_cover(&self, r: D2D_RECT_F, radius: f32, a: f32) {
        if !self.draw_art(r, radius, a) {
            self.fill(&rounded(r, radius), ink(0.10 * a));
            self.text("\u{E8D6}", &self.fonts.icon_small, r, ink(TEXT_2 * a));
        }
    }

    fn show_hud(&mut self, kind: usize, level: f32, muted: bool) {
        self.hud_kind = kind;
        self.hud_level = level;
        self.hud_muted = muted;
        self.hud_target = 1.0;
        self.hud_until = Some(Instant::now() + HUD_SHOW);
        self.sync_timer();
    }

    fn text(&self, s: &str, fmt: &IDWriteTextFormat, r: D2D_RECT_F, c: D2D1_COLOR_F) {
        let s: Vec<u16> = s.encode_utf16().collect();
        unsafe {
            self.brush.SetColor(&c);
            self.rt.DrawText(&s, fmt, &r, &self.brush, D2D1_DRAW_TEXT_OPTIONS_CLIP | D2D1_DRAW_TEXT_OPTIONS_ENABLE_COLOR_FONT, DWRITE_MEASURING_MODE_NATURAL);
        }
    }

    /// Fills a polygon with the current brush colour, rounding its corners with a round-join stroke.
    fn poly(&self, pts: &[(f32, f32)]) {
        let v = |(x, y): (f32, f32)| Vector2 { X: x, Y: y };
        unsafe {
            let Ok(g) = self.factory.CreatePathGeometry() else { return };
            let Ok(sink) = g.Open() else { return };
            sink.BeginFigure(v(pts[0]), D2D1_FIGURE_BEGIN_FILLED);
            for &pt in &pts[1..] {
                sink.AddLine(v(pt));
            }
            sink.EndFigure(D2D1_FIGURE_END_CLOSED);
            if sink.Close().is_ok() {
                self.rt.FillGeometry(&g, &self.brush, None);
                self.rt.DrawGeometry(&g, &self.brush, 2.4, &self.round);
            }
        }
    }

    /// Draws `kind` centred on (cx, cy); `s` is half the icon size.
    fn icon(&self, kind: Icon, cx: f32, cy: f32, s: f32, c: D2D1_COLOR_F) {
        let p = |x: f32, y: f32| (cx + x * s, cy + y * s);
        let r = |l: f32, t: f32, rr: f32, b: f32, rad: f32| rounded(rect(cx + l * s, cy + t * s, cx + rr * s, cy + b * s), rad * s);
        unsafe { self.brush.SetColor(&c) };
        match kind {
            Icon::Play => self.poly(&[p(-0.55, -0.85), p(0.9, 0.0), p(-0.55, 0.85)]),
            Icon::Pause => {
                self.fill(&r(-0.7, -0.8, -0.15, 0.8, 0.2), c);
                self.fill(&r(0.15, -0.8, 0.7, 0.8, 0.2), c);
            }
            Icon::Next => {
                self.poly(&[p(-0.8, -0.75), p(0.35, 0.0), p(-0.8, 0.75)]);
                self.fill(&r(0.5, -0.75, 0.82, 0.75, 0.16), c);
            }
            Icon::Prev => {
                self.poly(&[p(0.8, -0.75), p(-0.35, 0.0), p(0.8, 0.75)]);
                self.fill(&r(-0.82, -0.75, -0.5, 0.75, 0.16), c);
            }
            Icon::Note => {
                self.fill(&r(0.05, -0.95, 0.3, 0.55, 0.12), c);
                self.poly(&[p(0.18, -0.95), p(0.85, -0.65), p(0.85, -0.3), p(0.18, -0.55)]);
                unsafe {
                    let head = D2D1_ELLIPSE { point: Vector2 { X: cx - 0.2 * s, Y: cy + 0.55 * s }, radiusX: 0.48 * s, radiusY: 0.38 * s };
                    self.rt.FillEllipse(&head, &self.brush);
                }
            }
            Icon::Folder => {
                self.fill(&r(-0.95, -0.85, -0.1, -0.3, 0.18), c);
                self.fill(&r(-0.95, -0.55, 0.95, 0.8, 0.22), c);
            }
            Icon::Volume | Icon::Muted => {
                self.poly(&[p(-0.9, -0.35), p(-0.45, -0.35), p(0.15, -0.85), p(0.15, 0.85), p(-0.45, 0.35), p(-0.9, 0.35)]);
                if kind == Icon::Volume {
                    self.fill(&r(0.42, -0.45, 0.62, 0.45, 0.1), c);
                    self.fill(&r(0.75, -0.75, 0.95, 0.75, 0.1), c);
                } else {
                    self.fill(&r(0.42, -0.1, 0.98, 0.1, 0.1), c);
                }
            }
            Icon::Tasks => {
                self.fill(&r(-0.95, -0.85, -0.3, -0.2, 0.2), c);
                self.fill(&r(-0.05, -0.65, 0.95, -0.4, 0.12), c);
                self.fill(&r(-0.95, 0.2, -0.3, 0.85, 0.2), c);
                self.fill(&r(-0.05, 0.4, 0.95, 0.65, 0.12), c);
            }
            Icon::Queue => {
                self.fill(&r(-0.9, -0.8, 0.9, -0.45, 0.17), c);
                self.fill(&r(-0.9, -0.17, 0.9, 0.17, 0.17), c);
                self.fill(&r(-0.9, 0.45, 0.35, 0.8, 0.17), c);
            }
            Icon::Monitor => unsafe {
                self.rt.DrawRoundedRectangle(&r(-0.9, -0.75, 0.9, 0.45, 0.12), &self.brush, 0.22 * s, None);
                self.fill(&r(-0.12, 0.45, 0.12, 0.72, 0.08), c);
                self.fill(&r(-0.48, 0.72, 0.48, 0.92, 0.08), c);
            },
            Icon::Clip => unsafe {
                // A clipboard: board outline, the clip on top and two lines of text.
                self.rt.DrawRoundedRectangle(&r(-0.75, -0.7, 0.75, 0.95, 0.15), &self.brush, 0.22 * s, None);
                self.fill(&r(-0.35, -0.95, 0.35, -0.5, 0.12), c);
                self.fill(&r(-0.4, -0.12, 0.4, 0.08, 0.08), c);
                self.fill(&r(-0.4, 0.3, 0.2, 0.5, 0.08), c);
            },
            Icon::Focus => unsafe {
                // A target: ring and a centre dot.
                let ring = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: 0.8 * s, radiusY: 0.8 * s };
                self.rt.DrawEllipse(&ring, &self.brush, 0.24 * s, None);
                let dot = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: 0.32 * s, radiusY: 0.32 * s };
                self.rt.FillEllipse(&dot, &self.brush);
            },
            Icon::Clock => unsafe {
                let ring = D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: 0.82 * s, radiusY: 0.82 * s };
                self.rt.DrawEllipse(&ring, &self.brush, 0.26 * s, None);
                self.fill(&r(-0.11, -0.52, 0.11, 0.08, 0.1), c);
                self.fill(&r(-0.11, -0.11, 0.42, 0.11, 0.1), c);
            },
        }
    }

    fn fill(&self, r: &D2D1_ROUNDED_RECT, c: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&c);
            self.rt.FillRoundedRectangle(r, &self.brush);
        }
    }

    /// Height the open notch wants for the current page.
    fn open_target_h(&self) -> f32 {
        if self.water {
            return WATER_H;
        }
        match self.page {
            Page::Home if self.media.lock().unwrap().present => HOME_H + LYRICS_H * self.ly_space,
            Page::Home => WIDGET_H,
            Page::Monitor => MONITOR_H,
            Page::Tasks => (TASK_TOP + self.tasks.len().min(TASK_ROWS) as f32 * TASK_ROW + 10.0).max(HOME_H),
            Page::Queue if !self.spotify_on => CONNECT_BTN.bottom + 14.0,
            Page::Queue => {
                let rows = self.queue_list().0.len().clamp(1, QUEUE_ROWS) as f32;
                let top = QUEUE_TOP;
                (top + rows * QUEUE_ROW + 8.0).max(HOME_H)
            }
            Page::Clip => (CLIP_TOP + self.clips.len().clamp(1, CLIP_ROWS) as f32 * CLIP_ROW + 10.0).max(HOME_H),
            Page::Focus => HOME_H,
            Page::Shelf => {
                let rows = self.shelf.len().min(shelf::MAX_VISIBLE).div_ceil(shelf::COLS) as f32;
                (shelf::GRID_Y + rows * shelf::ROW_H + 10.0).max(HOME_H)
            }
        }
    }

    /// Width of the open notch: the Shelf is widest.
    fn open_target_w(&self) -> f32 {
        if self.water {
            return WATER_W;
        }
        match self.page {
            Page::Home | Page::Monitor | Page::Tasks | Page::Queue | Page::Focus => MUSIC_W,
            Page::Shelf | Page::Clip => OPEN_W,
        }
    }

    fn pill_rect(&self) -> (D2D_RECT_F, f32) {
        let e = self.t;
        let closed_w = lerp(self.base_w, HUD_W, smooth(self.hud_t)).max(lerp(self.base_w, if self.game { GAME_LYRIC_W } else { LYRIC_W }, smooth(self.lyr_t)));
        let (pw, ph) = (lerp(closed_w, self.open_w, e), lerp(self.base_h, self.open_h, e));
        // Snap to whole device pixels so text inside never lands on sub-pixel offsets (it shimmered).
        let snap = |v: f32| (v * self.scale).round() / self.scale;
        let (pw, ph) = (snap(pw), snap(ph));
        let x0 = snap((CANVAS_W - pw) / 2.0);
        (rect(x0, 0.0, x0 + pw, ph), lerp(self.base_h / 2.0, OPEN_R, e.clamp(0.0, 1.0)))
    }

    fn render(&mut self) -> Result<()> {
        let m = self.media.lock().unwrap().clone();
        self.sync_art(&m);
        if self.page == Page::Queue {
            if self.covers.len() > 300 {
                self.covers.clear();
            }
            // Covers for the rows on screen plus a few below, so scrolling finds them ready.
            let start = self.queue_scroll.saturating_sub(2);
            for t in self.queue_list().0.iter().skip(start).take(QUEUE_ROWS + 8) {
                let Some(url) = t.cover_url.as_ref() else { continue };
                if self.covers.contains_key(url) {
                    continue;
                }
                match spotify::cached_cover(url) {
                    Some(bytes) => {
                        if let Ok(b) = unsafe { self.decode_art(&bytes) } {
                            self.covers.insert(url.clone(), b);
                        }
                    }
                    None => spotify::request_cover(url, self.hwnd.0 as isize, WM_MEDIA),
                }
            }
        }
        let (pill, r) = self.pill_rect();
        let s = self.scale;
        self.comp.set_pill(pill.left * s, (pill.right - pill.left) * s, pill.bottom * s, r * s)?;
        // Only the pill takes mouse input; everything else on the canvas stays click-through.
        let region = ((pill.left * s).floor() as i32, (pill.right * s).ceil() as i32, (pill.bottom * s).ceil() as i32);
        if region != self.region {
            self.region = region;
            unsafe {
                let rgn = CreateRectRgn(region.0, 0, region.1, region.2);
                SetWindowRgn(self.hwnd, Some(rgn), false);
            }
        }

        let dc = self.comp.begin(96.0 * s)?;
        let resources = std::mem::replace(&mut self.rt, dc);
        unsafe { self.rt.PushAxisAlignedClip(&pill, D2D1_ANTIALIAS_MODE_ALIASED) };
        self.draw_glass(&pill, r);
        let a_small = ((0.35 - self.t) / 0.35).clamp(0.0, 1.0);
        let a_big = ((self.t - 0.6) / 0.4).clamp(0.0, 1.0);
        if a_small > 0.0 {
            let h = self.hud_t.clamp(0.0, 1.0);
            if h < 1.0 {
                self.draw_collapsed(&pill, &m, a_small * (1.0 - h));
            }
            if h > 0.0 {
                self.draw_hud(&pill, a_small * h);
            }
        }
        if a_big > 0.0 {
            // Content rises into place as it fades in.
            self.shifted(0.0, (1.0 - smooth(a_big)) * 10.0, || self.draw_open(&pill, &m, a_big));
        }
        unsafe { self.rt.PopAxisAlignedClip() };
        self.rt = resources;
        self.comp.end()
    }

    /// Runs `f` with the drawing moved by (dx, dy) DIPs.
    fn shifted(&self, dx: f32, dy: f32, f: impl FnOnce()) {
        unsafe {
            let mut base = Matrix3x2::default();
            self.rt.GetTransform(&mut base);
            self.rt.SetTransform(&Matrix3x2 { M31: base.M31 + dx, M32: base.M32 + dy, ..base });
            f();
            self.rt.SetTransform(&base);
        }
    }

    /// Liquid-glass finish on top of the blurred backdrop: a top sheen and a rim that brightens downwards.
    fn draw_glass(&self, p: &D2D_RECT_F, r: f32) {
        unsafe {
            self.rim.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 });
            self.rim.SetEndPoint(Vector2 { X: 0.0, Y: p.bottom });
            let shape = rounded(rect(p.left + 0.5, -r, p.right - 0.5, p.bottom - 0.5), r);
            self.rt.DrawRoundedRectangle(&shape, &self.rim, 1.0, None);

            // Thickness: a soft dark line just inside the rim, then a wide band of refracted light that
            // pools at the bottom of the lens, like light bending through the curved shoulder of thick glass.
            let inset = |k: f32| rounded(rect(p.left + k, -r, p.right - k, p.bottom - k), (r - k).max(1.0));
            self.brush.SetColor(&rgba(0.0, 0.0, 0.0, 0.22));
            self.rt.DrawRoundedRectangle(&inset(1.8), &self.brush, 1.6, None);
            self.lens.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 });
            self.lens.SetEndPoint(Vector2 { X: 0.0, Y: p.bottom });
            self.rt.DrawRoundedRectangle(&inset(4.5), &self.lens, 5.0, None);
            // Specular glint on the rim: follows the mouse, rests at the lower left otherwise.
            let gx = self.cursor.map_or(p.left + (p.right - p.left) * 0.28, |(x, _)| x.clamp(p.left, p.right));
            self.glint.SetCenter(Vector2 { X: gx, Y: p.bottom });
            self.glint.SetRadiusX(((p.right - p.left) * 0.3).clamp(40.0, 110.0));
            self.glint.SetRadiusY((p.bottom * 0.6).clamp(14.0, 50.0));
            self.rt.DrawRoundedRectangle(&shape, &self.glint, 1.4, None);
            self.sheen.SetStartPoint(Vector2 { X: 0.0, Y: 0.0 });
            self.sheen.SetEndPoint(Vector2 { X: 0.0, Y: p.bottom * 0.6 });
            self.rt.FillRectangle(&rect(p.left, 0.0, p.right, p.bottom * 0.6), &self.sheen);

            // Brand glow over the whole body: cyan -> violet, faded in towards the bottom by an opacity mask.
            self.grad.SetStartPoint(Vector2 { X: p.left, Y: 0.0 });
            self.grad.SetEndPoint(Vector2 { X: p.right, Y: 0.0 });
            self.fade.SetStartPoint(Vector2 { X: 0.0, Y: p.bottom * 0.1 });
            self.fade.SetEndPoint(Vector2 { X: 0.0, Y: p.bottom });
            let Ok(mask) = self.fade.cast::<ID2D1Brush>() else { return };
            let layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: *p,
                geometricMask: ManuallyDrop::new(None),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 },
                opacity: 1.0,
                opacityBrush: ManuallyDrop::new(Some(mask)),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.rt.PushLayer(&layer, None);
            self.grad.SetOpacity(0.18);
            self.rt.FillRectangle(p, &self.grad);
            self.grad.SetOpacity(0.85);
            self.rt.DrawRoundedRectangle(&shape, &self.grad, 1.5, None);
            self.rt.PopLayer();
            drop(ManuallyDrop::into_inner(layer.opacityBrush));
        }
    }

    /// The open lyrics list area (canvas DIPs).
    fn lyrics_area(&self) -> D2D_RECT_F {
        rect(MUSIC_X0 + PAD, LYRICS_TOP, MUSIC_X1 - PAD, LYRICS_TOP + LYRICS_H * self.ly_space)
    }

    /// Lyric line under a point in the open lyrics list, if any.
    fn lyric_at(&self, x: f32, y: f32) -> Option<usize> {
        let area = self.lyrics_area();
        if self.t < 0.9 || self.page != Page::Home || self.ly_space < 0.9 || !inside(&area, x, y) {
            return None;
        }
        let m = self.media.lock().unwrap();
        let lyrics = m.lyrics.as_ref()?;
        let center = self.lyr_scroll.round() as i32;
        if let Some((i, (_, line))) = usize::try_from(center).ok().and_then(|i| lyrics.get(i).map(|line| (i, line))) {
            let text = if line.is_empty() { "♪" } else { line };
            let area_w = area.right - area.left;
            if lyric_wraps(self.text_width(text, &self.fonts.lyric, 10_000.0), area_w, self.text_height(text, &self.fonts.lyric_wrap, area_w), area.bottom - area.top, LINE_H) {
                return Some(i);
            }
        }
        let i = line_under(y, (area.top + area.bottom) / 2.0, LINE_H, self.lyr_scroll)?;
        (i < lyrics.len()).then_some(i)
    }

    fn hovered_lyric(&self) -> Option<usize> {
        self.cursor.and_then(|(x, y)| self.lyric_at(x, y))
    }

    /// Width of a single line of text as DirectWrite lays it out (capped at `max`).
    fn text_width(&self, s: &str, fmt: &IDWriteTextFormat, max: f32) -> f32 {
        let s: Vec<u16> = s.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let ok = unsafe { self.dw.CreateTextLayout(&s, fmt, max, 100.0).and_then(|l| l.GetMetrics(&mut metrics)) };
        if ok.is_ok() { metrics.width.min(max) } else { max }
    }

    fn text_height(&self, s: &str, fmt: &IDWriteTextFormat, width: f32) -> f32 {
        let s: Vec<u16> = s.encode_utf16().collect();
        let mut metrics = DWRITE_TEXT_METRICS::default();
        let ok = unsafe { self.dw.CreateTextLayout(&s, fmt, width, 10_000.0).and_then(|l| l.GetMetrics(&mut metrics)) };
        if ok.is_ok() { metrics.height } else { f32::INFINITY }
    }

    /// Closed height: mini in game mode; taller when the sung line needs two lines.
    fn closed_target_h(&self) -> f32 {
        if self.game {
            GAME.1
        } else if self.lyr_target > 0.0 && self.peek_wraps() {
            PEEK_TALL_H
        } else {
            PILL.1
        }
    }

    /// The sung line is too long for one line of the closed pill.
    fn peek_wraps(&self) -> bool {
        let m = self.media.lock().unwrap();
        let Some(line) = self.lyr_idx.and_then(|i| m.lyrics.as_ref()?.get(i).map(|l| l.1.clone())) else { return false };
        let room = LYRIC_W - if self.art.is_some() { 36.0 } else { 14.0 } - 40.0;
        self.text_width(&line, &self.fonts.peek, 10_000.0) > room
    }

    fn draw_collapsed(&self, p: &D2D_RECT_F, m: &MediaInfo, a: f32) {
        let mid = p.bottom / 2.0;
        if !m.present {
            self.text(&clock().0, &self.fonts.label_center, *p, ink(TEXT_1 * a));
            return;
        }
        // 0 = compact pill (equalizer centred), 1 = full pill (cover left, equalizer right).
        let k = if self.game && self.art.is_some() { 1.0 } else { ((p.right - p.left - COMPACT_W) / (PILL.0 - COMPACT_W)).clamp(0.0, 1.0) };
        if self.art.is_some() {
            // The mini pill is shorter, so its cover is too.
            let half = (p.bottom / 2.0 - 2.0).min(10.0);
            self.draw_cover(rect(p.left + 8.0, mid - half, p.left + 8.0 + 2.0 * half, mid + half), 5.0, a * k);
        }
        if self.lyr_t > 0.0 {
            // One line at a time: the next line slides up into place as the old one leaves.
            let (fmt, line_h) = if self.game { (&self.fonts.peek_small, 13.0) } else { (&self.fonts.peek, 16.0) };
            let left = if self.art.is_some() { p.left + 36.0 } else { p.left + 14.0 };
            let wrap = if self.game { None } else { Some(&self.fonts.peek_wrap) };
            self.draw_lyric_lines(m, rect(left, 0.0, p.right - 40.0, p.bottom), line_h, fmt, wrap, a * self.lyr_t, |d, _| (1.0 - d.abs()).max(0.0), None);
        }
        let centre = (p.left + p.right) / 2.0 - 9.25;
        self.draw_equalizer(lerp(centre, p.right - 32.0, k), mid, m.playing, a);
    }

    fn draw_equalizer(&self, x: f32, mid: f32, playing: bool, a: f32) {
        for i in 0..4 {
            let h = if playing { 4.0 + 8.0 * (self.phase + i as f32 * 1.3).sin().abs() } else { 3.0 };
            let x = x + i as f32 * 5.0;
            self.fill(&rounded(rect(x, mid - h / 2.0, x + 2.5, mid + h / 2.0), 1.25), brand(i as f32 / 3.0, a));
        }
    }

    /// Lyric lines around the sung one, placed by `lyr_scroll` so they glide when the line changes.
    fn draw_lyric_lines(&self, m: &MediaInfo, area: D2D_RECT_F, line_h: f32, fmt: &IDWriteTextFormat, wrap_fmt: Option<&IDWriteTextFormat>, a: f32, alpha_at: impl Fn(f32, bool) -> f32, hovered: Option<usize>) {
        let Some(lyrics) = m.lyrics.as_ref() else { return };
        let mid = (area.top + area.bottom) / 2.0;
        let center = self.lyr_scroll.round() as i32;
        let wrap_center = wrap_fmt.is_some()
            && usize::try_from(center).ok().and_then(|i| lyrics.get(i))
                .map(|(_, line)| {
                    let text = if line.is_empty() { "♪" } else { line };
                    let area_w = area.right - area.left;
                    lyric_wraps(self.text_width(text, fmt, 10_000.0), area_w, self.text_height(text, wrap_fmt.unwrap_or(fmt), area_w), area.bottom - area.top, line_h)
                })
                .unwrap_or(false);
        unsafe { self.rt.PushAxisAlignedClip(&area, D2D1_ANTIALIAS_MODE_ALIASED) };
        for i in (center - 3)..=(center + 3) {
            if wrap_center && i != center {
                continue;
            }
            let Some((_, line)) = usize::try_from(i).ok().and_then(|i| lyrics.get(i)) else { continue };
            let d = i as f32 - self.lyr_scroll;
            let alpha = alpha_at(d, self.lyr_idx == usize::try_from(i).ok());
            if alpha <= 0.01 {
                continue;
            }
            let y = mid + d * line_h;
            let text = if line.is_empty() { "♪" } else { line };
            let area_h = area.bottom - area.top;
            let draw_fmt = if wrap_center { wrap_fmt.unwrap_or(fmt) } else { fmt };
            let draw_area = if wrap_center { rect(area.left, y - area_h / 2.0, area.right, y + area_h / 2.0) } else { rect(area.left, y - line_h / 2.0, area.right, y + line_h / 2.0) };
            self.text(text, draw_fmt, draw_area, ink(TEXT_1 * alpha * a));
            // Spotify-style: the line under the mouse is underlined and clickable.
            if hovered == usize::try_from(i).ok() {
                let area_w = area.right - area.left;
                let half = self.text_width(text, draw_fmt, area_w) / 2.0;
                let underline_y = if wrap_center { y + self.text_height(text, draw_fmt, area_w) / 2.0 + 1.0 } else { y + 7.0 };
                self.fill(&rounded(rect((area.left + area.right) / 2.0 - half, underline_y, (area.left + area.right) / 2.0 + half, underline_y + 1.0), 0.5), ink(TEXT_1 * alpha * a));
            }
        }
        unsafe { self.rt.PopAxisAlignedClip() };
    }

    fn draw_open(&self, p: &D2D_RECT_F, m: &MediaInfo, a: f32) {
        if self.water {
            return self.draw_water(p, a);
        }
        // The new page slides in from the side of its tab and fades up.
        let k = smooth(self.page_t);
        let (body_a, body_dy) = stagger(self.reveal, 1);
        self.shifted((1.0 - back_out(self.page_t)) * 22.0 * self.page_dir, 0.0, || match self.page {
            Page::Home => self.draw_home(p, m, a * k),
            Page::Tasks => self.shifted(0.0, body_dy, || self.draw_tasks(p, a * k * body_a)),
            Page::Queue => self.shifted(0.0, body_dy, || self.draw_queue(p, m, a * k * body_a)),
            Page::Shelf => self.shifted(0.0, body_dy, || self.draw_shelf(p, a * k * body_a)),
            Page::Monitor => self.shifted(0.0, body_dy, || self.draw_monitor(p, a * k * body_a)),
            Page::Clip => self.shifted(0.0, body_dy, || self.draw_clips(p, a * k * body_a)),
            Page::Focus => self.shifted(0.0, body_dy, || self.draw_focus(p, a * k * body_a)),
        });
        self.draw_mascot(p.right - MASCOT_DX, TAB_Y - 1.0, 10.0, m.playing, a);
        // Page switch: the current page's icon, and a dot per page under it.
        let x = p.right - SWITCH_DX;
        let kind = match self.page {
            Page::Home if m.present => Icon::Note,
            Page::Home => Icon::Clock,
            Page::Tasks => Icon::Tasks,
            Page::Queue => Icon::Queue,
            Page::Shelf => Icon::Folder,
            Page::Monitor => Icon::Monitor,
            Page::Clip => Icon::Clip,
            Page::Focus => Icon::Focus,
        };
        let hot = self.cursor.is_some_and(|(cx, cy)| switch_at(cx, cy, p.right));
        if hot {
            self.disc(x, TAB_Y - 2.0, 13.0, ink(0.08 * a));
        }
        // The icon drops in from the side the page came from.
        self.shifted((1.0 - k) * 8.0 * self.page_dir, 0.0, || self.icon(kind, x, TAB_Y - 2.0, 7.5, ink(TEXT_1 * a * (0.4 + 0.6 * k))));
        let n = PAGES.len() as f32;
        for (i, page) in PAGES.iter().enumerate() {
            let dx = x + (i as f32 - (n - 1.0) / 2.0) * 5.0;
            if *page == self.page {
                self.fill(&rounded(rect(dx - 2.5, TAB_Y + 10.0, dx + 2.5, TAB_Y + 12.4), 1.2), brand(0.5, a));
            } else {
                self.disc(dx, TAB_Y + 11.2, 1.1, ink(0.32 * a));
            }
        }
        if self.hud_kind == KIND_TOAST && self.hud_t > 0.0 {
            // Messages also show over the open notch, as a pill at the bottom.
            let k = smooth(self.hud_t.clamp(0.0, 1.0)) * a;
            let w = self.text_width(&self.toast, &self.fonts.label_center, 260.0) + 28.0;
            let cx = (p.left + p.right) / 2.0;
            let pill = rect(cx - w / 2.0, p.bottom - 34.0, cx + w / 2.0, p.bottom - 10.0);
            self.fill(&rounded(pill, 12.0), rgba(0.10, 0.10, 0.12, 0.96 * k));
            self.text(&self.toast, &self.fonts.label_center, pill, ink(TEXT_1 * k));
        }
        if self.drop_hover {
            unsafe {
                self.grad.SetStartPoint(Vector2 { X: p.left, Y: 0.0 });
                self.grad.SetEndPoint(Vector2 { X: p.right, Y: 0.0 });
                self.grad.SetOpacity(a);
                let r = rounded(rect(p.left + 1.5, -OPEN_R, p.right - 1.5, p.bottom - 1.5), OPEN_R);
                self.rt.DrawRoundedRectangle(&r, &self.grad, 2.0, None);
            }
        }
    }

    fn draw_monitor(&self, p: &D2D_RECT_F, a: f32) {
        let usage = *self.usage.lock().unwrap();
        let x0 = p.left + PAD;
        self.text("Uso do sistema", &self.fonts.title, rect(x0, 10.0, p.right - HEADER_END, 34.0), ink(TEXT_1 * a));
        let w = p.right - p.left;
        let v = |x: f32, y: f32| Vector2 { X: x, Y: y };
        for (i, (label, sample)) in [("RAM", usage.ram), ("CPU", usage.cpu), ("GPU", usage.gpu)].into_iter().enumerate() {
            let (cx, cy, r) = (p.left + w * (i as f32 + 0.5) / 3.0, 92.0, 28.0);
            let value = self.gauges[i].clamp(0.0, 100.0);
            unsafe {
                self.brush.SetColor(&ink(0.09 * a));
                self.rt.DrawEllipse(&D2D1_ELLIPSE { point: v(cx, cy), radiusX: r, radiusY: r }, &self.brush, 7.0, None);
                self.grad.SetStartPoint(v(cx - r, cy - r));
                self.grad.SetEndPoint(v(cx + r, cy + r));
                self.grad.SetOpacity(a);
            }
            // Arc from 12 o'clock, clockwise, as far as the value.
            if sample.is_some() && value > 0.5 {
                let ang = value / 100.0 * std::f32::consts::TAU;
                let end = v(cx + r * ang.sin(), cy - r * ang.cos());
                if let Some(arc) = self.path(|k| unsafe {
                    k.BeginFigure(v(cx, cy - r), D2D1_FIGURE_BEGIN_HOLLOW);
                    k.AddArc(&D2D1_ARC_SEGMENT {
                        point: if value >= 99.9 { v(cx - 0.01, cy - r) } else { end },
                        size: D2D_SIZE_F { width: r, height: r },
                        rotationAngle: 0.0,
                        sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                        arcSize: if value > 50.0 { D2D1_ARC_SIZE_LARGE } else { D2D1_ARC_SIZE_SMALL },
                    });
                    k.EndFigure(D2D1_FIGURE_END_OPEN);
                }) {
                    unsafe { self.rt.DrawGeometry(&arc, &self.grad, 7.0, &self.round) };
                }
            }
            let pct = if sample.is_some() { format!("{value:.0}%") } else { "—".to_owned() };
            self.text(&pct, &self.fonts.display_center, rect(cx - r, cy - 10.0, cx + r, cy + 10.0), ink(TEXT_1 * a));
            self.text(label, &self.fonts.label_center, rect(cx - 40.0, cy + r + 8.0, cx + 40.0, cy + r + 24.0), ink(TEXT_2 * a));
        }
    }

    /// Text the playlist is filtered by: what is being typed, else the kept filter.
    fn current_filter(&self) -> String {
        match &self.editing {
            Some(t) if self.edit_page == Page::Queue => t.clone(),
            _ => self.filter.clone(),
        }
    }

    /// Rows of the queue page: the playlist's songs matching the filter (then Spotify results to add,
    /// from index `.2` on), or Spotify's "up next".
    fn queue_list(&self) -> (Vec<spotify::Track>, Option<Arc<spotify::Context>>, usize) {
        let m = self.media.lock().unwrap();
        let Some(q) = m.queue.as_ref() else { return (Vec::new(), None, 0) };
        if !self.show_playlist {
            // Like Spotify: what plays now, then what comes after.
            let list: Vec<spotify::Track> = q.now.iter().chain(&q.next).cloned().collect();
            let n = list.len();
            return (list, q.context.clone(), n);
        }
        let Some(ctx) = q.context.clone() else { return (Vec::new(), None, 0) };
        let filter = self.current_filter();
        let f = filter.to_lowercase();
        let mut list: Vec<spotify::Track> =
            ctx.tracks.iter().filter(|t| f.is_empty() || t.title.to_lowercase().contains(&f) || t.artists.to_lowercase().contains(&f)).cloned().collect();
        let local = list.len();
        if let Some((_, songs)) = self.found.lock().unwrap().as_ref().filter(|(q, _)| *q == filter) {
            list.extend(songs.iter().filter(|s| !ctx.tracks.iter().any(|t| t.uri == s.uri)).cloned());
        }
        (list, Some(ctx), local)
    }

    /// The playlist being played (with a search box and a "…" menu per song) or Spotify's "up next".
    fn draw_queue(&self, p: &D2D_RECT_F, m: &MediaInfo, a: f32) {
        let (x0, x1) = (p.left + PAD, p.right - PAD);
        let note = |l1: &str, l2: &str| {
            let cx = (p.left + p.right) / 2.0;
            self.icon(Icon::Queue, cx, 52.0, 10.0, brand(0.5, a));
            self.text(l1, &self.fonts.display_center, rect(x0, 68.0, x1, 88.0), ink(TEXT_1 * a));
            self.text(l2, &self.fonts.caption, rect(x0, 88.0, x1, 104.0), ink(TEXT_2 * a));
        };
        // Two-way switch in the header: "Playlist" | "Fila".
        let (pl, fi) = view_tabs(p.left);
        self.text("Playlist", &self.fonts.title, pl, ink(if self.show_playlist { TEXT_1 } else { TEXT_3 } * a));
        self.text("Fila", &self.fonts.title, fi, ink(if self.show_playlist { TEXT_3 } else { TEXT_1 } * a));
        let on = if self.show_playlist { pl } else { fi };
        self.fill(&rounded(rect(on.left, 31.0, on.left + 14.0, 33.5), 1.25), brand(0.5, a));
        if !self.spotify_on {
            note("Conecte seu Spotify", "Veja e mexa na sua fila por aqui");
            unsafe {
                self.grad.SetStartPoint(Vector2 { X: CONNECT_BTN.left, Y: 0.0 });
                self.grad.SetEndPoint(Vector2 { X: CONNECT_BTN.right, Y: 0.0 });
                self.grad.SetOpacity(a);
                self.rt.FillRoundedRectangle(&rounded(CONNECT_BTN, 12.0), &self.grad);
            }
            return self.text("Conectar", &self.fonts.display_center, CONNECT_BTN, ink(a));
        }
        if !m.spotify {
            return note("Toque algo no Spotify", "A playlist e a fila aparecem aqui");
        }
        let (list, ctx, local) = self.queue_list();
        if self.show_playlist {
            let hint = match &ctx {
                Some(c) if !c.name.is_empty() => format!("Buscar em {} (Enter busca no Spotify)", c.name),
                _ => "Buscar na playlist (Enter busca no Spotify)".to_string(),
            };
            self.draw_field(rect(x0, QUEUE_FIELD.top, x1, QUEUE_FIELD.bottom), Page::Queue, &hint, a);
        } else if let Some(c) = ctx.as_ref().filter(|c| !c.name.is_empty()) {
            let r = rect(x0, QUEUE_FIELD.top, x1, QUEUE_FIELD.bottom);
            self.text("Tocando de", &self.fonts.caption_end, r, ink(TEXT_3 * a));
            let w = self.text_width("Tocando de", &self.fonts.caption_end, 200.0);
            self.text(&c.name, &self.fonts.body, rect(r.left + w + 5.0, r.top, r.right, r.bottom), ink(TEXT_1 * a));
        }
        let top = QUEUE_TOP;
        if list.len() > QUEUE_ROWS {
            let shown = format!("{}–{} de {}", self.queue_scroll + 1, (self.queue_scroll + QUEUE_ROWS).min(list.len()), list.len());
            self.text(&shown, &self.fonts.caption_end, rect(fi.right + 10.0, 10.0, p.right - HEADER_END, 34.0), ink(TEXT_3 * a));
        }
        if list.is_empty() {
            let empty = match (self.show_playlist, &ctx, m.queue.is_some()) {
                (_, _, false) => "Carregando…",
                (true, None, _) => "Toque uma playlist ou álbum no Spotify",
                (true, Some(_), _) => "Nenhuma música encontrada",
                (false, _, _) => "Fila vazia. Adicione pelos  •••  da playlist.",
            };
            self.text(empty, &self.fonts.caption, rect(x0, top + 4.0, x1, top + 24.0), ink(TEXT_3 * a));
        }
        let hovered = self.cursor.and_then(|(_, y)| list_row(y, top));
        // Scroll bar along the right edge; its thumb can be dragged.
        if let Some(thumb) = scroll_thumb(list.len(), self.queue_scroll, top) {
            let track = rect(p.right - 9.0, top + 2.0, p.right - 5.0, top + QUEUE_ROWS as f32 * QUEUE_ROW - 2.0);
            self.fill(&rounded(track, 2.0), ink(0.07 * a));
            let hot = self.list_drag || self.cursor.is_some_and(|(cx, _)| cx > p.right - 16.0);
            let thumb = rect(p.right - if hot { 10.0 } else { 9.0 }, thumb.0, p.right - if hot { 4.0 } else { 5.0 }, thumb.1);
            if hot {
                unsafe {
                    self.grad.SetStartPoint(Vector2 { X: 0.0, Y: thumb.top });
                    self.grad.SetEndPoint(Vector2 { X: 0.0, Y: thumb.bottom });
                    self.grad.SetOpacity(a);
                    self.rt.FillRoundedRectangle(&rounded(thumb, 3.0), &self.grad);
                }
            } else {
                self.fill(&rounded(thumb, 2.0), ink(0.38 * a));
            }
        }
        for (i, t) in list.iter().skip(self.queue_scroll).take(QUEUE_ROWS).enumerate() {
            let y = top + i as f32 * QUEUE_ROW;
            let idx = self.queue_scroll + i;
            // The song's number in the playlist (or in "up next"); the one playing shows bars instead.
            let now = if self.show_playlist { m.title == t.title } else { idx == 0 };
            let number = match (&ctx, self.show_playlist) {
                _ if idx >= local => None,
                (Some(c), true) => c.tracks.iter().position(|s| s.uri == t.uri).map(|n| n + 1),
                _ => Some(idx),
            };
            if now {
                self.draw_equalizer(x0 - 1.0, y + 14.0, m.playing, a);
            } else if let Some(n) = number {
                self.text(&n.to_string(), &self.fonts.caption_start, rect(x0 - 6.0, y, x0 + 20.0, y + 28.0), ink(TEXT_3 * a));
            }
            if !self.show_playlist && idx == 0 && list.len() > 1 {
                // "Now playing" and "next" are split, like Spotify's queue.
                self.fill(&rounded(rect(x0, y + QUEUE_ROW - 0.5, x1, y + QUEUE_ROW + 0.5), 0.5), ink(0.10 * a));
            }
            let x0 = x0 + 26.0;
            let cover = rect(x0, y + 2.0, x0 + 24.0, y + 26.0);
            match t.cover_url.as_ref().and_then(|u| self.covers.get(u)) {
                Some(bmp) => unsafe {
                    let Ok(brush) = self.rt.CreateBitmapBrush(bmp, None, None) else { continue };
                    let size = bmp.GetSize();
                    let k = 24.0 / size.width.max(size.height);
                    brush.SetTransform(&Matrix3x2 { M11: k, M12: 0.0, M21: 0.0, M22: k, M31: cover.left, M32: cover.top });
                    brush.SetOpacity(a);
                    self.rt.FillRoundedRectangle(&rounded(cover, 5.0), &brush);
                },
                None => {
                    self.fill(&rounded(cover, 5.0), ink(0.10 * a));
                    self.icon(Icon::Note, x0 + 12.0, y + 14.0, 5.5, ink(TEXT_3 * a));
                }
            }
            // The song playing now is orange.
            let title_c = if now { brand(0.5, a) } else { ink(TEXT_1 * a) };
            if t.duration_ms > 0 {
                let dr = if self.show_playlist { rect(x1 - 66.0, y, x1 - 26.0, y + 28.0) } else { rect(x1 - 44.0, y, x1 - 4.0, y + 28.0) };
                self.text(&mmss(t.duration_ms), &self.fonts.caption_start, dr, ink(TEXT_2 * a));
            }
            self.text(&t.title, &self.fonts.body, rect(x0 + 32.0, y + 1.0, x1 - 72.0, y + 15.0), title_c);
            self.text(&t.artists, &self.fonts.caption_end, rect(x0 + 32.0, y + 14.0, x1 - 72.0, y + 27.0), ink(TEXT_2 * a));
            let cy = y + 14.0;
            if self.show_playlist && idx >= local {
                // A Spotify result that isn't in the playlist yet: "+" adds it.
                let cx = x1 - 10.0;
                self.fill(&rounded(rect(cx - 6.0, cy - 1.3, cx + 6.0, cy + 1.3), 1.3), brand(0.5, a));
                self.fill(&rounded(rect(cx - 1.3, cy - 6.0, cx + 1.3, cy + 6.0), 1.3), brand(0.5, a));
            } else if self.show_playlist {
                // "•••" opens the song's menu; with it open, the row shows "Adicionar à fila".
                for k in 0..3 {
                    self.disc(x1 - 16.0 + k as f32 * 5.0, cy, 1.6, ink(if hovered == Some(i) || self.row_menu == Some(idx) { TEXT_1 } else { TEXT_3 } * a));
                }
                if self.row_menu == Some(idx) {
                    let chip = menu_chip(x1, y);
                    self.fill(&rounded(chip, 10.0), rgba(0.12, 0.12, 0.14, 0.98 * a));
                    unsafe {
                        self.grad.SetStartPoint(Vector2 { X: chip.left, Y: 0.0 });
                        self.grad.SetEndPoint(Vector2 { X: chip.right, Y: 0.0 });
                        self.grad.SetOpacity(a);
                        self.rt.DrawRoundedRectangle(&rounded(chip, 10.0), &self.grad, 1.2, None);
                    }
                    self.text("+  Adicionar à fila", &self.fonts.label_center, chip, ink(TEXT_1 * a));
                }
            }
        }
    }

    fn click_queue(&mut self, x: f32, y: f32) {
        if !self.spotify_on {
            if inside(&CONNECT_BTN, x, y) {
                CONNECT_REQ.set(true);
            }
            return;
        }
        let (pl, fi) = view_tabs(MUSIC_X0);
        if inside(&pl, x, y) || inside(&fi, x, y) {
            self.show_playlist = inside(&pl, x, y);
            (self.queue_scroll, self.row_menu) = (0, None);
            let _ = self.render();
            return;
        }
        if self.show_playlist && inside(&QUEUE_FIELD, x, y) {
            self.start_edit(Page::Queue);
            if let Some(t) = self.editing.as_mut() {
                *t = self.filter.clone();
            }
            self.sync_timer();
            let _ = self.render();
            return;
        }
        let top = QUEUE_TOP;
        if x > MUSIC_X1 - 16.0 && list_row(y, top).is_some() {
            let len = self.queue_list().0.len();
            if len > QUEUE_ROWS {
                (self.list_drag, self.queue_scroll, self.row_menu) = (true, scroll_from_bar(len, y, top), None);
                unsafe { SetCapture(self.hwnd) };
                let _ = self.render();
                return;
            }
        }
        let Some(i) = list_row(y, top) else { return };
        let idx = self.queue_scroll + i;
        let (list, ctx, local) = self.queue_list();
        let Some(track) = list.get(idx).cloned() else { return };
        let x1 = MUSIC_X1 - PAD;
        enum Act {
            Add,
            AddToPlaylist(String),
            Play(String),
            Skip(usize, Option<Arc<spotify::Context>>),
        }
        let act = if self.show_playlist && idx >= local {
            Act::AddToPlaylist(ctx.map(|c| c.uri.clone()).unwrap_or_default())
        } else if self.show_playlist {
            if self.row_menu == Some(idx) && inside(&menu_chip(x1, top + i as f32 * QUEUE_ROW), x, y) {
                self.row_menu = None;
                Act::Add
            } else if x > x1 - 22.0 {
                self.row_menu = if self.row_menu == Some(idx) { None } else { Some(idx) };
                let _ = self.render();
                return;
            } else {
                self.row_menu = None;
                Act::Play(ctx.map(|c| c.uri.clone()).unwrap_or_default())
            }
        } else if idx == 0 {
            return; // already playing
        } else {
            Act::Skip(idx - 1, ctx)
        };
        let hwnd = self.hwnd.0 as isize;
        // What the toast says: 0 = played, 1 = added to the queue, 2 = added to the playlist.
        let kind = match act {
            Act::Add => 1,
            Act::AddToPlaylist(_) => 2,
            _ => 0,
        };
        std::thread::spawn(move || {
            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
            let c = match act {
                Act::Add => spotify::add_to_queue(&track.uri),
                Act::AddToPlaylist(pl) => spotify::add_to_playlist(&pl, &track.uri),
                Act::Play(ctx) => spotify::play_in_context(&ctx, &track.uri),
                Act::Skip(n, ctx) => spotify::play_queued(n, &track.uri, ctx.as_deref()),
            };
            let code = c as usize * 4 + kind;
            let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_CONTROL, WPARAM(code), LPARAM(0)) };
        });
        let _ = self.render();
    }

    /// 1 for the media button under the mouse (prev, play, next), else 0.
    fn btn_hover_target(&self) -> [f32; 3] {
        let mut out = [0.0; 3];
        if self.t > 0.9 && self.page == Page::Home {
            if let Some(c) = self.cursor.and_then(|(x, y)| button_at(x, y, self.open_h)) {
                out[match c {
                    Cmd::Prev => 0,
                    Cmd::Next => 2,
                    _ => 1,
                }] = 1.0;
            }
        }
        out
    }

    /// Ilha's mascot: a lion cub in the brand colours. It floats, blinks now and then,
    /// and bobs its head to the music while something plays.
    fn draw_mascot(&self, cx: f32, cy: f32, r: f32, playing: bool, a: f32) {
        let bob = if playing { (self.phase * 0.9).sin() * 1.3 } else { (self.phase * 0.25).sin() * 0.8 };
        let tilt = if playing { (self.phase * 0.45).sin() * 0.06 } else { 0.0 };
        let cy = cy + bob;
        let at = |ang: f32, d: f32| Vector2 { X: cx + (ang + tilt).sin() * d, Y: cy - (ang + tilt).cos() * d };
        unsafe {
            self.grad.SetStartPoint(Vector2 { X: cx - r, Y: cy - r });
            self.grad.SetEndPoint(Vector2 { X: cx + r, Y: cy + r });
            self.grad.SetOpacity(a);
            // Mane: a ring of tufts around a full disc.
            for k in 0..10 {
                let p = at(k as f32 * std::f32::consts::TAU / 10.0, 0.74 * r);
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: p, radiusX: 0.36 * r, radiusY: 0.36 * r }, &self.grad);
            }
            self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: 0.82 * r, radiusY: 0.82 * r }, &self.grad);
        }
        let cream = rgba(1.0, 0.87, 0.60, a);
        // Ears, face and muzzle.
        for s in [-1.0f32, 1.0] {
            let e = at(s * 0.7, 0.55 * r);
            self.disc(e.X, e.Y, 0.17 * r, cream);
        }
        self.disc(cx, cy + 0.05 * r, 0.6 * r, cream);
        let mz = at(std::f32::consts::PI, 0.24 * r);
        self.disc(mz.X, mz.Y, 0.28 * r, rgba(1.0, 0.96, 0.88, a));
        let dark = rgba(0.16, 0.08, 0.04, a);
        let blink = (self.phase * 0.1) % 4.0 < 0.12;
        for s in [-1.0f32, 1.0] {
            let e = Vector2 { X: cx + s * 0.25 * r, Y: cy - 0.06 * r + tilt * s * r };
            if blink {
                self.fill(&rounded(rect(e.X - 0.1 * r, e.Y - 0.02 * r, e.X + 0.1 * r, e.Y + 0.04 * r), 0.03 * r), dark);
            } else {
                self.disc(e.X, e.Y, 0.095 * r, dark);
                self.disc(e.X + 0.03 * r, e.Y - 0.03 * r, 0.035 * r, ink(a));
            }
        }
        let n = at(std::f32::consts::PI, 0.12 * r);
        self.fill(&rounded(rect(n.X - 0.1 * r, n.Y - 0.06 * r, n.X + 0.1 * r, n.Y + 0.06 * r), 0.06 * r), dark);
    }

    fn step_page(&mut self, step: i32) {
        let page = page_after(self.page, step);
        (self.page_dir, self.page_t, self.page, self.reveal) = (step.signum() as f32, 0.0, page, 0.0);
        self.sync_timer();
        let _ = self.render();
    }

    fn show_toast(&mut self, msg: impl Into<String>) {
        self.toast = msg.into();
        self.toast_icon = None;
        self.show_hud(KIND_TOAST, 1.0, false);
    }

    fn draw_shelf(&self, p: &D2D_RECT_F, a: f32) {
        self.text("Shelf", &self.fonts.title, rect(p.left + PAD, 10.0, p.left + 160.0, 34.0), ink(TEXT_1 * a));
        if self.shelf.is_empty() {
            self.text("\u{E8B7}", &self.fonts.icon_play, rect(p.left, 48.0, p.right, 84.0), ink(TEXT_3 * a));
            let hint = if self.drop_hover { "Solte para guardar aqui" } else { "Arraste arquivos para cá" };
            self.text(hint, &self.fonts.caption, rect(p.left, 86.0, p.right, 106.0), ink(TEXT_2 * a));
            return;
        }
        self.text("Limpar", &self.fonts.label_center, CLEAR, ink(TEXT_2 * a));
        if self.shelf.len() > shelf::MAX_VISIBLE {
            let more = format!("+{}", self.shelf.len() - shelf::MAX_VISIBLE);
            self.text(&more, &self.fonts.caption, rect(p.left + 60.0, 10.0, p.left + 96.0, 34.0), ink(TEXT_2 * a));
        }
        for (i, path) in self.shelf.iter().take(shelf::MAX_VISIBLE).enumerate() {
            let (x, y) = shelf::tile_pos(i);
            let cx = x + shelf::TILE_W / 2.0;
            let icon = rect(cx - 17.0, y + 4.0, cx + 17.0, y + 38.0);
            match self.shelf_icons.get(i).and_then(Option::as_ref) {
                Some(bmp) => unsafe {
                    self.rt.DrawBitmap(bmp, Some(&icon), a, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                },
                None => self.text("\u{E8A5}", &self.fonts.icon, icon, ink(TEXT_2 * a)),
            }
            let name = rect(x + 1.0, y + 41.0, x + shelf::TILE_W - 1.0, y + 57.0);
            self.text(&shelf::file_name(path), &self.fonts.caption, name, ink(TEXT_2 * a));
        }
    }

    fn draw_home(&self, p: &D2D_RECT_F, m: &MediaInfo, a: f32) {
        if !m.present {
            return self.draw_widgets(p, a);
        }
        let title = if m.title.is_empty() { "Sem título" } else { &m.title };
        // Second line: the artist, plus where it plays unless that is obvious (Spotify).
        let hide_source = m.source.is_empty() || m.spotify || m.source.eq_ignore_ascii_case(&m.title);
        let sub = match (m.artist.is_empty(), hide_source) {
            (false, false) => format!("{} · {}", m.artist, m.source),
            (false, true) => m.artist.clone(),
            (true, true) => String::new(),
            (true, false) => m.source.clone(),
        };
        // Right edge leaves room for the page tabs. On a track change the header fades and rises in.
        let k = smooth(self.track_t);
        let ((ha, hdy), (pa, pdy)) = (stagger(self.reveal, 0), stagger(self.reveal, 1));
        self.shifted(0.0, (1.0 - k) * 6.0 + hdy, || self.draw_header(p, title, &sub, a * k * ha));
        self.shifted(0.0, pdy, || self.draw_player(p, m, a * pa));
    }

    fn draw_header(&self, p: &D2D_RECT_F, title: &str, sub: &str, a: f32) {
        let x0 = p.left + PAD;
        if self.art.is_some() {
            self.draw_cover(rect(x0, 14.0, x0 + 40.0, 54.0), 9.0, a);
            self.text(title, &self.fonts.title, rect(x0 + 52.0, 15.0, p.right - HEADER_END, 33.0), ink(TEXT_1 * a));
            self.text(sub, &self.fonts.body, rect(x0 + 52.0, 33.0, p.right - HEADER_END, 50.0), ink(TEXT_2 * a));
        } else {
            // No cover from the player: no placeholder tile, just a larger title.
            self.text(title, &self.fonts.title_big, rect(x0, 13.0, p.right - HEADER_END, 35.0), ink(TEXT_1 * a));
            self.text(sub, &self.fonts.body, rect(x0, 35.0, p.right - HEADER_END, 52.0), ink(TEXT_2 * a));
        }
    }

    /// Lyrics, progress bar and controls of the music page.
    fn draw_player(&self, p: &D2D_RECT_F, m: &MediaInfo, a: f32) {
        if self.ly_space > 0.0 {
            let area = rect(p.left + PAD, LYRICS_TOP, p.right - PAD, LYRICS_TOP + LYRICS_H * self.ly_space);
            self.draw_lyric_lines(m, area, LINE_H, &self.fonts.lyric, Some(&self.fonts.lyric_wrap), a * self.ly_space, lyric_alpha, self.hovered_lyric());
        }

        let (by, bh) = (bar_y(p.bottom), btn_y(p.bottom));
        if m.duration_ms > 0 {
            let pos = match self.drag {
                Some(f) => (f * m.duration_ms as f32) as u32,
                None => m.position_now(),
            };
            let frac = (pos as f32 / m.duration_ms as f32).clamp(0.0, 1.0);
            self.fill_bar(BAR_X0, BAR_X1, by, frac, a);
            self.text(&mmss(pos), &self.fonts.caption_start, rect(p.left, by - 8.0, BAR_X0 - 8.0, by + 8.0), ink(TEXT_2 * a));
            self.text(&mmss(m.duration_ms), &self.fonts.caption_end, rect(BAR_X1 + 8.0, by - 8.0, p.right, by + 8.0), ink(TEXT_2 * a));
            let kx = lerp(BAR_X0, BAR_X1, frac);
            let kr = if self.drag.is_some() { 6.0 } else { 4.5 };
            unsafe {
                self.brush.SetColor(&ink(TEXT_1 * a));
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: kx, Y: by }, radiusX: kr, radiusY: kr }, &self.brush);
            }
        }

        let cx = CANVAS_W / 2.0;
        unsafe {
            // Play is the one filled control: a brand-gradient disc.
            self.grad.SetStartPoint(Vector2 { X: cx - BTN_R, Y: bh });
            self.grad.SetEndPoint(Vector2 { X: cx + BTN_R, Y: bh });
            self.grad.SetOpacity(a);
            let r = BTN_R * (1.0 - 0.14 * self.press_pulse + 0.07 * self.btn_hover[1]);
            self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: cx, Y: bh }, radiusX: r, radiusY: r }, &self.grad);
        }
        // Prev / next get a soft halo under the mouse.
        for (i, dx) in [(0, -BTN_GAP), (2, BTN_GAP)] {
            if self.btn_hover[i] > 0.01 {
                self.disc(cx + dx, bh, 15.0 * (0.8 + 0.2 * self.btn_hover[i]), ink(0.09 * self.btn_hover[i] * a));
            }
        }
        let size = |i: usize, base: f32| base * (1.0 + 0.1 * self.btn_hover[i] - 0.18 * self.btn_press[i]);
        let white = ink(TEXT_1 * a);
        let off = ink(TEXT_3 * 0.6 * a);
        // Without "previous", the button restarts the track instead (when the player can seek).
        let prev_ok = m.can_prev || m.duration_ms > 0;
        self.icon(Icon::Prev, cx - BTN_GAP, bh, size(0, 9.5), if prev_ok { white } else { off });
        self.icon(if m.playing { Icon::Pause } else { Icon::Play }, cx, bh, size(1, 8.5), white);
        self.icon(Icon::Next, cx + BTN_GAP, bh, size(2, 9.5), if m.can_next { white } else { off });
        if let Some((level, muted)) = hud::level(&m.app) {
            let level = self.vol_drag.unwrap_or(if muted { 0.0 } else { level });
            self.icon(if muted { Icon::Muted } else { Icon::Volume }, VOL_ICON_X, bh, 6.5, ink(TEXT_2 * a));
            self.fill_bar(VOL_X0, VOL_X1, bh, level, a);
            let kr = if self.vol_drag.is_some() { 6.0 } else { 4.5 };
            unsafe {
                self.brush.SetColor(&ink(TEXT_1 * a));
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: lerp(VOL_X0, VOL_X1, level.clamp(0.0, 1.0)), Y: bh }, radiusX: kr, radiusY: kr }, &self.brush);
            }
        }
    }

    fn disc(&self, x: f32, y: f32, r: f32, c: D2D1_COLOR_F) {
        unsafe {
            self.brush.SetColor(&c);
            self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: r, radiusY: r }, &self.brush);
        }
    }

    /// Builds a path geometry; `f` adds the figures.
    fn path(&self, f: impl FnOnce(&ID2D1GeometrySink)) -> Option<ID2D1PathGeometry> {
        unsafe {
            let g = self.factory.CreatePathGeometry().ok()?;
            let sink = g.Open().ok()?;
            f(&sink);
            sink.Close().ok()?;
            Some(g)
        }
    }

    /// Clock, date and weather on the left; this month's calendar on the right.
    fn draw_widgets(&self, p: &D2D_RECT_F, a: f32) {
        let x0 = p.left + PAD;
        let cal_x = p.right - PAD - CAL_W;
        let (hm, date) = clock();
        self.text(&hm, &self.fonts.clock_lead, rect(x0, 10.0, cal_x, 46.0), ink(TEXT_1 * a));
        self.text(&date, &self.fonts.caption_end, rect(x0 + 2.0, 46.0, cal_x, 62.0), ink(TEXT_2 * a));
        match self.weather.lock().unwrap().clone() {
            Some(w) => {
                self.draw_sky(w.sky, w.day, x0 + 14.0, 92.0, 13.0, a);
                self.text(&format!("{:.0}°", w.temp), &self.fonts.title_big, rect(x0 + 36.0, 77.0, cal_x, 99.0), ink(TEXT_1 * a));
                let range = format!("{:.0}° / {:.0}°", w.max, w.min);
                let sub = if w.city.is_empty() { range } else { format!("{} · {range}", w.city) };
                self.text(&sub, &self.fonts.caption_end, rect(x0 + 37.0, 98.0, cal_x - 6.0, 114.0), ink(TEXT_2 * a));
            }
            None => self.text("Carregando o clima…", &self.fonts.caption_end, rect(x0 + 2.0, 84.0, cal_x, 100.0), ink(TEXT_3 * a)),
        }

        let t = unsafe { GetLocalTime() };
        let (first, days) = month_grid(t.wDay, t.wDayOfWeek, t.wMonth, t.wYear);
        let cw = CAL_W / 7.0;
        for (i, l) in ["D", "S", "T", "Q", "Q", "S", "S"].iter().enumerate() {
            let x = cal_x + i as f32 * cw;
            self.text(l, &self.fonts.tiny, rect(x, 38.0, x + cw, 50.0), ink(TEXT_3 * a));
        }
        for d in 1..=days {
            let cell = first + d as usize - 1;
            let cx = cal_x + (cell % 7) as f32 * cw + cw / 2.0;
            let cy = 58.0 + (cell / 7) as f32 * 12.4;
            let today = d == t.wDay;
            if today {
                unsafe {
                    self.grad.SetStartPoint(Vector2 { X: cx - 7.0, Y: cy });
                    self.grad.SetEndPoint(Vector2 { X: cx + 7.0, Y: cy });
                    self.grad.SetOpacity(a);
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: cx, Y: cy }, radiusX: 7.0, radiusY: 7.0 }, &self.grad);
                }
            }
            let k = if today { 1.0 } else if d < t.wDay { TEXT_3 } else { TEXT_2 };
            self.text(&d.to_string(), &self.fonts.tiny, rect(cx - cw / 2.0, cy - 6.5, cx + cw / 2.0, cy + 6.5), ink(k * a));
        }
    }

    /// Weather glyph centred on (cx, cy), `s` = half size: sun or moon, clouds, rain, lightning.
    fn draw_sky(&self, sky: weather::Sky, day: bool, cx: f32, cy: f32, s: f32, a: f32) {
        use weather::Sky;
        let sun = |x: f32, y: f32, r: f32| {
            if day {
                unsafe {
                    self.grad.SetStartPoint(Vector2 { X: x - r, Y: y - r });
                    self.grad.SetEndPoint(Vector2 { X: x + r, Y: y + r });
                    self.grad.SetOpacity(a);
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: x, Y: y }, radiusX: r, radiusY: r }, &self.grad);
                }
            } else {
                self.disc(x, y, r, rgba(0.93, 0.94, 1.0, a));
            }
        };
        let cloud = |x: f32, y: f32, k: f32, c: D2D1_COLOR_F| {
            self.disc(x - 0.35 * k, y + 0.1 * k, 0.38 * k, c);
            self.disc(x + 0.05 * k, y - 0.15 * k, 0.5 * k, c);
            self.disc(x + 0.45 * k, y + 0.12 * k, 0.36 * k, c);
            self.fill(&rounded(rect(x - 0.72 * k, y + 0.05 * k, x + 0.8 * k, y + 0.48 * k), 0.22 * k), c);
        };
        match sky {
            Sky::Clear => sun(cx, cy, 0.62 * s),
            Sky::Partly => {
                sun(cx - 0.3 * s, cy - 0.3 * s, 0.5 * s);
                cloud(cx + 0.15 * s, cy + 0.2 * s, 0.85 * s, ink(0.92 * a));
            }
            Sky::Cloudy => cloud(cx, cy, s, ink(0.9 * a)),
            Sky::Rain | Sky::Storm => {
                cloud(cx, cy - 0.25 * s, s, ink(0.85 * a));
                if sky == Sky::Rain {
                    for i in 0..3 {
                        let x = cx - 0.45 * s + i as f32 * 0.45 * s;
                        self.fill(&rounded(rect(x - 0.08 * s, cy + 0.45 * s, x + 0.08 * s, cy + 0.85 * s), 0.08 * s), rgba(0.35, 0.72, 1.0, a));
                    }
                } else {
                    unsafe { self.brush.SetColor(&brand(0.0, a)) };
                    let p = |x: f32, y: f32| (cx + x * s, cy + y * s);
                    self.poly(&[p(0.05, 0.3), p(-0.25, 0.7), p(0.0, 0.7), p(-0.15, 1.0), p(0.3, 0.55), p(0.05, 0.55)]);
                }
            }
        }
    }

    fn draw_clips(&self, p: &D2D_RECT_F, a: f32) {
        let (x0, x1) = (p.left + PAD, p.right - PAD);
        self.text("Copiados", &self.fonts.title, rect(x0, 10.0, x0 + 160.0, 34.0), ink(TEXT_1 * a));
        if self.clips.is_empty() {
            self.text("Copie um texto e ele aparece aqui.", &self.fonts.caption, rect(x0, CLIP_TOP + 4.0, x1, CLIP_TOP + 24.0), ink(TEXT_3 * a));
            return;
        }
        self.text("Limpar", &self.fonts.label_center, CLEAR, ink(TEXT_2 * a));
        let hovered = self.cursor.and_then(|(_, y)| clip_at(y, self.clips.len(), self.clip_scroll));
        for (i, c) in self.clips.iter().enumerate().skip(self.clip_scroll).take(CLIP_ROWS) {
            let y = CLIP_TOP + (i - self.clip_scroll) as f32 * CLIP_ROW;
            if hovered == Some(i) {
                self.fill(&rounded(rect(x0 - 6.0, y + 1.0, x1 + 6.0, y + CLIP_ROW - 1.0), 8.0), ink(0.08 * a));
            }
            let line: String = c.split_whitespace().take(40).collect::<Vec<_>>().join(" ").chars().take(160).collect();
            self.text(&line, &self.fonts.body, rect(x0, y, x1, y + CLIP_ROW), ink(TEXT_1 * a));
        }
        if self.clips.len() > CLIP_ROWS {
            let info = format!("{} de {}", (self.clip_scroll + CLIP_ROWS).min(self.clips.len()), self.clips.len());
            self.text(&info, &self.fonts.caption_end, rect(x0 + 90.0, 10.0, CLEAR.left - 10.0, 34.0), ink(TEXT_3 * a));
        }
    }

    fn click_clips(&mut self, x: f32, y: f32) {
        if inside(&CLEAR, x, y) && !self.clips.is_empty() {
            self.clips.clear();
            self.clip_scroll = 0;
            clip::save(&self.clips);
        } else if let Some(i) = clip_at(y, self.clips.len(), self.clip_scroll) {
            let text = self.clips[i].clone();
            let ok = unsafe { ocr::copy(&text) };
            self.show_toast(if ok { "Copiado: cole com Ctrl+V" } else { "Não deu para copiar" });
        }
        self.sync_timer();
        let _ = self.render();
    }

    fn draw_focus(&self, p: &D2D_RECT_F, a: f32) {
        let (x0, x1) = (p.left + PAD, p.right - PAD);
        let now = Instant::now();
        self.text("Foco", &self.fonts.title, rect(x0, 10.0, x0 + 80.0, 34.0), ink(TEXT_1 * a));
        let done = match self.focus.today {
            1 => "1 sessão hoje".to_string(),
            n => format!("{n} sessões hoje"),
        };
        self.text(&done, &self.fonts.caption_end, rect(x0 + 60.0, 10.0, p.right - HEADER_END, 34.0), ink(TEXT_3 * a));
        let left = self.focus.remaining(now).as_secs();
        self.text(&format!("{:02}:{:02}", left / 60, left % 60), &self.fonts.title_big, rect(x0, 40.0, FOCUS_GO.left - 8.0, 84.0), ink(TEXT_1 * a));
        self.text(self.focus.label(), &self.fonts.body, rect(x0, 84.0, FOCUS_GO.left, 102.0), ink(TEXT_2 * a));
        let f = self.focus.progress(now).clamp(0.0, 1.0);
        self.fill(&rounded(rect(x0, 108.0, x1, 111.0), 1.5), ink(0.12 * a));
        if f > 0.0 {
            self.fill(&rounded(rect(x0, 108.0, x0 + (x1 - x0) * f, 111.0), 1.5), brand(0.5, a));
        }
        let hot = |r: &D2D_RECT_F| self.cursor.is_some_and(|(cx, cy)| inside(r, cx, cy));
        self.fill(&rounded(FOCUS_GO, 14.0), brand(if hot(&FOCUS_GO) { 0.65 } else { 0.5 }, a));
        self.text(if self.focus.running() { "Pausar" } else { "Iniciar" }, &self.fonts.display_center, FOCUS_GO, ink(a));
        self.fill(&rounded(FOCUS_RESET, 14.0), ink(if hot(&FOCUS_RESET) { 0.16 } else { 0.1 } * a));
        self.text("Reiniciar", &self.fonts.label_center, FOCUS_RESET, ink(TEXT_1 * a));
    }

    fn click_focus(&mut self, x: f32, y: f32) {
        if inside(&FOCUS_GO, x, y) {
            self.focus.toggle(Instant::now());
        } else if inside(&FOCUS_RESET, x, y) {
            self.focus.reset();
        }
        let _ = self.render();
    }

    fn draw_tasks(&self, p: &D2D_RECT_F, a: f32) {
        let (x0, x1) = (p.left + PAD, p.right - PAD);
        self.text("Tarefas", &self.fonts.title, rect(x0, 10.0, x0 + 120.0, 34.0), ink(TEXT_1 * a));
        let pending = self.tasks.iter().filter(|t| !t.done).count();
        if !self.tasks.is_empty() {
            let more = self.tasks.len().saturating_sub(TASK_ROWS);
            let info = if more > 0 { format!("{pending} pendentes · +{more}") } else { format!("{pending} pendentes") };
            self.text(&info, &self.fonts.caption_end, rect(x0 + 66.0, 10.0, p.right - HEADER_END, 34.0), ink(TEXT_3 * a));
        }

        self.draw_field(rect(x0, TASK_FIELD.top, x1, TASK_FIELD.bottom), Page::Tasks, "+  Nova tarefa", a);

        if self.tasks.is_empty() && !(self.editing.is_some() && self.edit_page == Page::Tasks) {
            self.text("Nada pendente por aqui.", &self.fonts.caption, rect(x0, TASK_TOP + 4.0, x1, TASK_TOP + 24.0), ink(TEXT_3 * a));
        }
        self.draw_task_rows(x0, x1, a);
    }

    /// Rounded text field; shows the typed text and a blinking caret while `page`'s field is being edited.
    fn draw_field(&self, field: D2D_RECT_F, page: Page, placeholder: &str, a: f32) {
        let (x0, x1) = (field.left, field.right);
        let r = (field.bottom - field.top) / 2.0;
        self.fill(&rounded(field, r), ink(0.08 * a));
        let inner = rect(x0 + 12.0, field.top, x1 - 12.0, field.bottom);
        match self.editing.as_ref().filter(|_| self.edit_page == page) {
            Some(t) => unsafe {
                self.grad.SetStartPoint(Vector2 { X: x0, Y: 0.0 });
                self.grad.SetEndPoint(Vector2 { X: x1, Y: 0.0 });
                self.grad.SetOpacity(a);
                self.rt.DrawRoundedRectangle(&rounded(field, r), &self.grad, 1.4, None);
                self.text(t, &self.fonts.body, inner, ink(TEXT_1 * a));
                // Blinking caret after the text.
                if (self.phase / 5.0) as i32 % 2 == 0 {
                    let cx = (inner.left + self.text_width(t, &self.fonts.body, inner.right - inner.left) + 1.0).min(inner.right);
                    self.fill(&rounded(rect(cx, field.top + 5.0, cx + 1.5, field.bottom - 5.0), 0.75), brand(0.5, a));
                }
            },
            None => self.text(placeholder, &self.fonts.body, inner, ink(TEXT_2 * a)),
        }
    }

    fn draw_task_rows(&self, x0: f32, x1: f32, a: f32) {
        let hovered = self.cursor.and_then(|(_, y)| task_at(y, self.tasks.len()));
        for (i, t) in self.tasks.iter().take(TASK_ROWS).enumerate() {
            let y = TASK_TOP + i as f32 * TASK_ROW;
            let cy = y + TASK_ROW / 2.0;
            let bx = x0 + 9.0;
            unsafe {
                if t.done {
                    self.grad.SetStartPoint(Vector2 { X: bx - 7.0, Y: cy });
                    self.grad.SetEndPoint(Vector2 { X: bx + 7.0, Y: cy });
                    self.grad.SetOpacity(a);
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: Vector2 { X: bx, Y: cy }, radiusX: 7.0, radiusY: 7.0 }, &self.grad);
                    self.brush.SetColor(&ink(a));
                    let v = |x: f32, y: f32| Vector2 { X: bx + x, Y: cy + y };
                    self.rt.DrawLine(v(-3.2, 0.2), v(-0.9, 2.5), &self.brush, 1.8, &self.round);
                    self.rt.DrawLine(v(-0.9, 2.5), v(3.4, -2.4), &self.brush, 1.8, &self.round);
                } else {
                    self.brush.SetColor(&ink(TEXT_2 * a));
                    self.rt.DrawEllipse(&D2D1_ELLIPSE { point: Vector2 { X: bx, Y: cy }, radiusX: 6.4, radiusY: 6.4 }, &self.brush, 1.6, None);
                }
            }
            let text_r = rect(x0 + 24.0, y, x1 - 22.0, y + TASK_ROW);
            self.text(&t.text, &self.fonts.body, text_r, ink(if t.done { TEXT_3 } else { TEXT_1 } * a));
            if t.done {
                let w = self.text_width(&t.text, &self.fonts.body, text_r.right - text_r.left);
                self.fill(&rounded(rect(text_r.left, cy - 0.6, text_r.left + w, cy + 0.6), 0.6), ink(TEXT_3 * a));
            }
            if hovered == Some(i) {
                self.text("\u{E711}", &self.fonts.icon_small, rect(x1 - 18.0, y, x1, y + TASK_ROW), ink(TEXT_2 * a));
            }
        }
    }

    /// Water reminder: the drop mascot and a "drank a glass" button.
    fn draw_water(&self, p: &D2D_RECT_F, a: f32) {
        let bob = (self.phase * 0.25).sin() * 2.0;
        self.draw_drop(p.left + 54.0, 60.0 + bob, 24.0, a);
        let x0 = p.left + 104.0;
        self.text("Hora de beber água!", &self.fonts.title, rect(x0, 14.0, p.right - PAD, 34.0), ink(TEXT_1 * a));
        self.text(&format!("{} de {} copos hoje", self.cups, WATER_GOAL), &self.fonts.body, rect(x0, 33.0, p.right - PAD, 50.0), ink(TEXT_2 * a));
        for i in 0..WATER_GOAL {
            let x = x0 + i as f32 * 12.0;
            let c = if i < self.cups { rgba(0.35, 0.75, 1.0, a) } else { ink(0.16 * a) };
            self.fill(&rounded(rect(x, 54.0, x + 8.0, 60.0), 3.0), c);
        }
        let btn = rect(x0, WATER_BTN.top, x0 + (WATER_BTN.right - WATER_BTN.left), WATER_BTN.bottom);
        unsafe {
            self.water_grad.SetStartPoint(Vector2 { X: btn.left, Y: btn.top });
            self.water_grad.SetEndPoint(Vector2 { X: btn.right, Y: btn.bottom });
            self.water_grad.SetOpacity(a);
            self.rt.FillRoundedRectangle(&rounded(btn, 12.0), &self.water_grad);
        }
        self.text("Bebi um copo", &self.fonts.display_center, btn, ink(a));
    }

    /// A water drop with a face, filled with moving blue water and rising bubbles.
    fn draw_drop(&self, cx: f32, cy: f32, r: f32, a: f32) {
        let v = |x: f32, y: f32| Vector2 { X: x, Y: y };
        let Some(shape) = self.path(|k| unsafe {
            k.BeginFigure(v(cx, cy - 1.6 * r), D2D1_FIGURE_BEGIN_FILLED);
            k.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v(cx + 0.2 * r, cy - 1.2 * r), point2: v(cx + r, cy - 0.6 * r), point3: v(cx + r, cy) });
            k.AddArc(&D2D1_ARC_SEGMENT {
                point: v(cx - r, cy),
                size: D2D_SIZE_F { width: r, height: r },
                rotationAngle: 0.0,
                sweepDirection: D2D1_SWEEP_DIRECTION_CLOCKWISE,
                arcSize: D2D1_ARC_SIZE_SMALL,
            });
            k.AddBezier(&D2D1_BEZIER_SEGMENT { point1: v(cx - r, cy - 0.6 * r), point2: v(cx - 0.2 * r, cy - 1.2 * r), point3: v(cx, cy - 1.6 * r) });
            k.EndFigure(D2D1_FIGURE_END_CLOSED);
        }) else {
            return;
        };
        unsafe {
            self.brush.SetColor(&rgba(0.90, 0.96, 1.0, 0.95 * a));
            self.rt.FillGeometry(&shape, &self.brush, None);

            // Water sloshing inside: two waves at different speeds, clipped to the drop.
            let Ok(mask) = shape.cast::<ID2D1Geometry>() else { return };
            let layer = D2D1_LAYER_PARAMETERS1 {
                contentBounds: rect(cx - 2.0 * r, cy - 2.0 * r, cx + 2.0 * r, cy + 2.0 * r),
                geometricMask: ManuallyDrop::new(Some(mask)),
                maskAntialiasMode: D2D1_ANTIALIAS_MODE_PER_PRIMITIVE,
                maskTransform: Matrix3x2 { M11: 1.0, M12: 0.0, M21: 0.0, M22: 1.0, M31: 0.0, M32: 0.0 },
                opacity: 1.0,
                opacityBrush: ManuallyDrop::new(None),
                layerOptions: D2D1_LAYER_OPTIONS1_NONE,
            };
            self.rt.PushLayer(&layer, None);
            let level = cy - 0.2 * r;
            for (amp, speed, off, dy, c) in [(2.2, 1.0, 0.0, 0.0, rgba(0.50, 0.80, 1.0, 0.85 * a)), (2.6, -1.5, 1.7, 2.5, rgba(0.12, 0.52, 1.0, a))] {
                let wave = self.path(|k| {
                    let (l, rr) = (cx - r - 4.0, cx + r + 4.0);
                    k.BeginFigure(v(l, cy + r + 4.0), D2D1_FIGURE_BEGIN_FILLED);
                    let mut x = l;
                    while x <= rr {
                        k.AddLine(v(x, level + dy + amp * (x * 0.22 + self.phase * 0.35 * speed + off).sin()));
                        x += 2.0;
                    }
                    k.AddLine(v(rr, cy + r + 4.0));
                    k.EndFigure(D2D1_FIGURE_END_CLOSED);
                });
                if let Some(w) = wave {
                    self.brush.SetColor(&c);
                    self.rt.FillGeometry(&w, &self.brush, None);
                }
            }
            for (i, bx) in [-0.45f32, 0.1, 0.5].iter().enumerate() {
                let t = (self.phase * 0.06 + i as f32 * 0.33).fract();
                let y = cy + 0.85 * r - t * 1.1 * r;
                if y > level + 3.0 {
                    self.disc(cx + bx * r + (t * 6.0 + i as f32).sin() * 1.5, y, 1.4 + i as f32 * 0.3, rgba(1.0, 1.0, 1.0, 0.75 * (1.0 - t) * a));
                }
            }
            self.rt.PopLayer();
            drop(ManuallyDrop::into_inner(layer.geometricMask));

            self.brush.SetColor(&rgba(0.10, 0.42, 0.95, a));
            self.rt.DrawGeometry(&shape, &self.brush, 2.0, &self.round);
            // Shine on the upper left.
            self.fill(&rounded(rect(cx - 0.62 * r, cy - 0.75 * r, cx - 0.42 * r, cy - 0.35 * r), 0.1 * r), rgba(1.0, 1.0, 1.0, 0.9 * a));

            // Face: eyes that blink now and then, rosy cheeks, a smile.
            let dark = rgba(0.05, 0.13, 0.30, a);
            let blink = (self.phase * 0.1) % 4.0 < 0.15;
            for sx in [-1.0f32, 1.0] {
                let (ex, ey) = (cx + sx * 0.36 * r, cy + 0.12 * r);
                if blink {
                    self.fill(&rounded(rect(ex - 0.16 * r, ey - 0.03 * r, ex + 0.16 * r, ey + 0.05 * r), 0.04 * r), dark);
                } else {
                    self.brush.SetColor(&ink(a));
                    self.rt.FillEllipse(&D2D1_ELLIPSE { point: v(ex, ey), radiusX: 0.17 * r, radiusY: 0.2 * r }, &self.brush);
                    self.disc(ex + 0.03 * r, ey + 0.03 * r, 0.1 * r, dark);
                    self.disc(ex + 0.06 * r, ey - 0.02 * r, 0.035 * r, ink(a));
                }
                self.brush.SetColor(&rgba(1.0, 0.55, 0.65, 0.6 * a));
                self.rt.FillEllipse(&D2D1_ELLIPSE { point: v(cx + sx * 0.62 * r, cy + 0.4 * r), radiusX: 0.12 * r, radiusY: 0.07 * r }, &self.brush);
            }
            if let Some(smile) = self.path(|k| {
                k.BeginFigure(v(cx - 0.16 * r, cy + 0.38 * r), D2D1_FIGURE_BEGIN_HOLLOW);
                k.AddArc(&D2D1_ARC_SEGMENT {
                    point: v(cx + 0.16 * r, cy + 0.38 * r),
                    size: D2D_SIZE_F { width: 0.17 * r, height: 0.15 * r },
                    rotationAngle: 0.0,
                    sweepDirection: D2D1_SWEEP_DIRECTION_COUNTER_CLOCKWISE,
                    arcSize: D2D1_ARC_SIZE_SMALL,
                });
                k.EndFigure(D2D1_FIGURE_END_OPEN);
            }) {
                self.brush.SetColor(&dark);
                self.rt.DrawGeometry(&smile, &self.brush, 1.6, &self.round);
            }
        }
    }

    fn click_tasks(&mut self, x: f32, y: f32) {
        if inside(&TASK_FIELD, x, y) {
            self.start_edit(Page::Tasks);
        } else if let Some(i) = task_at(y, self.tasks.len()) {
            if x > MUSIC_X1 - PAD - 20.0 {
                self.tasks.remove(i);
            } else {
                self.tasks[i].done = !self.tasks[i].done;
            }
            tasks::save(&self.tasks);
        }
        self.sync_timer();
        let _ = self.render();
    }

    fn start_edit(&mut self, page: Page) {
        if self.editing.is_none() {
            (self.editing, self.edit_page) = (Some(String::new()), page);
            // The notch never takes focus on its own (WS_EX_NOACTIVATE); typing needs it.
            unsafe {
                let _ = SetForegroundWindow(self.hwnd);
                let _ = SetFocus(Some(self.hwnd));
            }
        }
    }

    /// Ends typing. Tasks: Enter (or clicking away) adds the task. Queue: Enter searches Spotify.
    /// Esc drops the text (and closes the search results).
    fn finish_edit(&mut self, keep: bool) {
        if let Some(t) = self.editing.take() {
            let t = t.trim().to_string();
            match self.edit_page {
                Page::Queue => {
                    self.filter = if keep { t.clone() } else { String::new() };
                    *self.found.lock().unwrap() = None;
                    // Enter also looks the text up on Spotify, to add songs that aren't in the playlist yet.
                    if keep && !t.is_empty() {
                        let (shared, hwnd) = (self.found.clone(), self.hwnd.0 as isize);
                        std::thread::spawn(move || {
                            let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
                            let songs = spotify::search(&t);
                            *shared.lock().unwrap() = Some((t, songs));
                            let _ = unsafe { PostMessageW(Some(HWND(hwnd as _)), WM_MEDIA, WPARAM(0), LPARAM(0)) };
                        });
                    }
                }
                _ if keep && !t.is_empty() => {
                    self.tasks.insert(0, tasks::Task { text: t, done: false });
                    tasks::save(&self.tasks);
                }
                _ => {}
            }
        }
        if self.cursor.is_none() {
            self.hover = false;
            self.target = 0.0;
        }
        self.sync_timer();
        let _ = self.render();
    }

    fn end_water(&mut self, next: Duration) {
        self.water = false;
        self.water_until = None;
        self.water_due = Instant::now() + next;
        if !self.hover {
            self.target = 0.0;
        }
        self.sync_timer();
    }

    fn drink(&mut self) {
        let today = unsafe { GetLocalTime() }.wDay;
        if today != self.cups_day {
            (self.cups, self.cups_day) = (0, today);
        }
        self.cups += 1;
        self.end_water(WATER_EVERY);
        let _ = self.render();
    }

    fn draw_hud(&self, p: &D2D_RECT_F, a: f32) {
        if self.hud_kind == KIND_TOAST {
            match &self.toast_icon {
                Some(bmp) => unsafe {
                    let cy = p.bottom / 2.0;
                    self.rt.DrawBitmap(bmp, Some(&rect(p.left + 10.0, cy - 8.0, p.left + 26.0, cy + 8.0)), a, D2D1_INTERPOLATION_MODE_LINEAR, None, None);
                },
                None => self.disc(p.left + 18.0, p.bottom / 2.0, 4.0, brand(0.5, a)),
            }
            return self.text(&self.toast, &self.fonts.label_center, rect(p.left + 26.0, 0.0, p.right - 14.0, p.bottom), ink(TEXT_1 * a));
        }
        let glyph = match (self.hud_kind, self.hud_muted) {
            (hud::KIND_BRIGHTNESS, _) => "\u{E706}",
            (_, true) => "\u{E74F}",
            _ => "\u{E767}",
        };
        self.text(glyph, &self.fonts.icon_small, rect(p.left + 10.0, 0.0, p.left + 32.0, p.bottom), ink(TEXT_1 * a));
        let level = if self.hud_muted { 0.0 } else { self.hud_level };
        let pct = format!("{}", (level * 100.0).round() as i32);
        self.text(&pct, &self.fonts.label_center, rect(p.right - 40.0, 0.0, p.right - 10.0, p.bottom), ink(TEXT_1 * a));
        self.fill_bar(p.left + 38.0, p.right - 44.0, p.bottom / 2.0, level, a);
    }

    /// Thin track with a brand-gradient fill up to `level` (0..1). Used by every bar in the app.
    fn fill_bar(&self, x0: f32, x1: f32, y: f32, level: f32, a: f32) {
        let bar = |r: f32| rounded(rect(x0, y - 2.0, r, y + 2.0), 2.0);
        self.fill(&bar(x1), ink(0.16 * a));
        if level > 0.0 {
            unsafe {
                self.grad.SetStartPoint(Vector2 { X: x0, Y: y });
                self.grad.SetEndPoint(Vector2 { X: x1, Y: y });
                self.grad.SetOpacity(a);
                self.rt.FillRoundedRectangle(&bar(lerp(x0 + 4.0, x1, level.clamp(0.0, 1.0))), &self.grad);
            }
        }
    }

    fn needs_anim(&self) -> bool {
        (self.t - self.target).abs() > 0.001
            || (self.hud_t - self.hud_target).abs() > 0.001
            || self.hud_until.is_some()
            || self.user_until.is_some()
            || (self.lyr_t - self.lyr_target).abs() > 0.001
            || (self.open_h - self.open_target_h()).abs() > 0.01
            || (self.open_w - self.open_target_w()).abs() > 0.01
            || self.t_vel.abs() > 0.001
            || self.page_t < 1.0
            || self.water
            || self.editing.is_some()
            || self.track_t < 1.0
            || self.press_pulse > 0.0
            || (self.t > 0.3 && self.reveal < 1.0)
            || self.btn_press.iter().any(|v| *v > 0.0)
            || self.btn_hover.iter().zip(self.btn_hover_target()).any(|(v, t)| (v - t).abs() > 0.01)
            || (self.base_w - self.closed_target_w(self.media.lock().unwrap().present)).abs() > 0.01
            || (self.base_h - self.closed_target_h()).abs() > 0.01
            || (self.page == Page::Monitor && self.t > 0.3 && {
                let u = *self.usage.lock().unwrap();
                self.gauges.iter().zip([u.ram, u.cpu, u.gpu]).any(|(g, s)| (g - s.unwrap_or(0.0)).abs() > 0.05)
            })
            || self.media.lock().unwrap().playing
    }

    /// Closed width: mini in game mode, compact (equalizer only) without a cover, otherwise full.
    fn closed_target_w(&self, present: bool) -> f32 {
        if self.game {
            if present && self.art.is_some() { GAME_ART_W } else { GAME.0 }
        } else if present && self.art.is_none() {
            COMPACT_W
        } else {
            PILL.0
        }
    }

    /// Advances every animated value one frame.
    fn tick(&mut self) {
        // Frame-time based, so motion stays smooth even when timer ticks arrive unevenly.
        let now = Instant::now();
        let dt = now.duration_since(self.last_tick).as_secs_f32().clamp(0.001, 0.05);
        self.last_tick = now;
        let f = |k: f32| 1.0 - (1.0 - k).powf(dt * 60.0);
        // Open/close spring: slightly under-damped, so the island settles with a soft bounce.
        let (stiffness, damping) = (260.0, 24.0);
        self.t_vel += (stiffness * (self.target - self.t) - damping * self.t_vel) * dt;
        self.t += self.t_vel * dt;
        if (self.t - self.target).abs() < 0.001 && self.t_vel.abs() < 0.01 {
            (self.t, self.t_vel) = (self.target, 0.0);
        }
        let (present, title) = {
            let m = self.media.lock().unwrap();
            (m.present, m.title.clone())
        };
        let base = self.closed_target_w(present);
        approach(&mut self.base_w, base, f(0.18));
        let base_h = self.closed_target_h();
        approach(&mut self.base_h, base_h, f(0.18));
        if self.page == Page::Monitor && self.t > 0.3 {
            let u = *self.usage.lock().unwrap();
            for (g, s) in self.gauges.iter_mut().zip([u.ram, u.cpu, u.gpu]) {
                approach(g, s.unwrap_or(0.0), f(0.12));
            }
        }
        if title != self.last_title {
            self.last_title = title;
            self.track_t = 0.0;
        }
        approach(&mut self.track_t, 1.0, f(0.12));
        approach(&mut self.page_t, 1.0, f(0.16));
        approach(&mut self.press_pulse, 0.0, f(0.14));
        if self.t < 0.3 {
            self.reveal = 0.0;
        } else {
            approach(&mut self.reveal, 1.0, f(0.07));
        }
        let hover = self.btn_hover_target();
        for i in 0..3 {
            approach(&mut self.btn_hover[i], hover[i], f(0.25));
            approach(&mut self.btn_press[i], 0.0, f(0.12));
        }
        if self.hud_until.is_some_and(|u| Instant::now() >= u) {
            self.hud_until = None;
            self.hud_target = 0.0;
        }
        approach(&mut self.hud_t, self.hud_target, f(0.22));

        let (idx, has_lyrics, checked, playing, src) = {
            let m = self.media.lock().unwrap();
            let idx = m.lyrics.as_ref().and_then(|l| media::index_at(l, m.position_now() + LYRICS_LEAD_MS));
            (idx, m.lyrics.is_some(), m.lyrics_checked, m.playing, m.lyrics.clone())
        };
        self.lyr_idx = idx;
        if self.user_until.is_some_and(|u| Instant::now() >= u) {
            self.user_until = None;
            self.user_scroll = 0.0;
        }
        let scroll_to = idx.map_or(-1.0, |i| i as f32) + self.user_scroll;
        let same_lyrics = match (&src, &self.lyr_src) {
            (Some(a), Some(b)) => Arc::ptr_eq(a, b),
            (None, None) => true,
            _ => false,
        };
        if same_lyrics {
            // Big jumps (a click or seek) glide faster than the normal line-to-line step.
            let k = if (scroll_to - self.lyr_scroll).abs() > 1.5 { 0.3 } else { 0.14 };
            approach(&mut self.lyr_scroll, scroll_to, f(k));
        } else {
            self.lyr_scroll = scroll_to;
            self.lyr_src = src;
        }
        self.lyr_target = if playing && idx.is_some() { 1.0 } else { 0.0 };
        approach(&mut self.lyr_t, self.lyr_target, f(0.13));
        // Shrink only when the lookup found no lyrics for the whole song, never while it is still loading,
        // and not under the cursor (that would read as the mouse leaving).
        let ly_to = if has_lyrics { 1.0 } else if checked && !self.hover { 0.0 } else { self.ly_space };
        approach(&mut self.ly_space, ly_to, f(0.16));
        let h = self.open_target_h();
        approach(&mut self.open_h, h, f(0.2));
        let w = self.open_target_w();
        approach(&mut self.open_w, w, f(0.2));
        self.phase += 10.0 * dt;
    }

    /// Asks Windows for WM_MOUSELEAVE; it arrives at once if the cursor is already outside.
    fn track_leave(&self) {
        let mut tme = TRACKMOUSEEVENT {
            cbSize: size_of::<TRACKMOUSEEVENT>() as u32,
            dwFlags: TME_LEAVE,
            hwndTrack: self.hwnd,
            dwHoverTime: 0,
        };
        let _ = unsafe { TrackMouseEvent(&mut tme) };
    }

    fn mouse_dip(&self, lp: LPARAM) -> (f32, f32) {
        let x = (lp.0 & 0xffff) as i16 as f32 / self.scale;
        let y = ((lp.0 >> 16) & 0xffff) as i16 as f32 / self.scale;
        (x, y)
    }

    fn sync_timer(&mut self) {
        let want = self.needs_anim();
        unsafe {
            if want && !self.anim_on {
                SetTimer(Some(self.hwnd), TIMER_ANIM, 10, None);
            } else if !want && self.anim_on {
                let _ = KillTimer(Some(self.hwnd), TIMER_ANIM);
            }
        }
        self.anim_on = want;
    }

    fn handle(&mut self, msg: u32, wp: WPARAM, lp: LPARAM) -> Option<LRESULT> {
        match msg {
            WM_MOUSEMOVE => {
                let (x, y) = self.mouse_dip(lp);
                let was_on = self.hovered_lyric();
                self.cursor = Some((x, y));
                if self.list_drag {
                    let top = QUEUE_TOP;
                    let len = self.queue_list().0.len();
                    self.queue_scroll = scroll_from_bar(len, y, top);
                    let _ = self.render();
                } else if self.vol_drag.is_some() {
                    let v = ((x - VOL_X0) / (VOL_X1 - VOL_X0)).clamp(0.0, 1.0);
                    self.vol_drag = Some(v);
                    hud::set_level(&self.media.lock().unwrap().app.clone(), v);
                    let _ = self.render();
                } else if self.drag.is_some() {
                    self.drag = Some(seek_frac(x));
                    let _ = self.render();
                } else if self.hovered_lyric() != was_on {
                    let _ = self.render(); // underline follows the mouse even while paused
                } else if let Some((i, px, py)) = self.press {
                    if (x - px).hypot(y - py) > 6.0 {
                        self.press = None;
                        let _ = unsafe { ReleaseCapture() };
                        let path = self.shelf.get(i).cloned();
                        DRAG_OUT.with(|d| *d.borrow_mut() = path);
                    }
                } else if !self.hover {
                    self.hover = true;
                    self.target = 1.0;
                    self.track_leave();
                    self.sync_timer();
                }
            }
            WM_MOUSELEAVE => {
                if self.water {
                    self.end_water(WATER_SNOOZE);
                }
                if self.editing.is_some() {
                    self.cursor = None; // keep the notch open while typing
                } else if self.drag.is_none() {
                    self.hover = false;
                    self.cursor = None;
                    self.target = 0.0;
                    self.sync_timer();
                }
            }
            WM_LBUTTONDOWN if self.t > 0.9 => {
                let (x, y) = self.mouse_dip(lp);
                if self.water {
                    if inside(&WATER_BTN, x, y) {
                        self.drink();
                    }
                    return Some(LRESULT(0));
                }
                if switch_at(x, y, (CANVAS_W + self.open_w) / 2.0) {
                    self.step_page(1);
                } else if self.page == Page::Tasks {
                    self.click_tasks(x, y);
                } else if self.page == Page::Clip {
                    self.click_clips(x, y);
                } else if self.page == Page::Focus {
                    self.click_focus(x, y);
                } else if self.page == Page::Queue {
                    self.click_queue(x, y);
                } else if self.page == Page::Shelf {
                    if inside(&CLEAR, x, y) && !self.shelf.is_empty() {
                        self.shelf.clear();
                        self.shelf_changed();
                        self.sync_timer();
                    } else if let Some(i) = shelf::tile_at(x, y, self.shelf.len()) {
                        self.press = Some((i, x, y));
                        unsafe { SetCapture(self.hwnd) };
                    }
                } else if self.media.lock().unwrap().present && (y - btn_y(self.open_h)).abs() <= 12.0 && (VOL_ICON_X - 10.0..=VOL_X1 + 6.0).contains(&x) {
                    if x < VOL_X0 - 4.0 {
                        hud::toggle_mute(&self.media.lock().unwrap().app.clone());
                    } else {
                        let v = ((x - VOL_X0) / (VOL_X1 - VOL_X0)).clamp(0.0, 1.0);
                        self.vol_drag = Some(v);
                        hud::set_level(&self.media.lock().unwrap().app.clone(), v);
                        unsafe { SetCapture(self.hwnd) };
                    }
                    let _ = self.render();
                } else if self.media.lock().unwrap().duration_ms > 0 {
                    if let Some(f) = seek_at(x, y, self.open_h) {
                        self.drag = Some(f);
                        unsafe { SetCapture(self.hwnd) };
                        let _ = self.render();
                    }
                }
            }
            WM_LBUTTONUP => {
                let (x, y) = self.mouse_dip(lp);
                if std::mem::take(&mut self.list_drag) {
                    let _ = unsafe { ReleaseCapture() };
                    self.track_leave();
                } else if self.vol_drag.take().is_some() {
                    let _ = unsafe { ReleaseCapture() };
                    self.track_leave();
                } else if let Some(f) = self.drag.take() {
                    let _ = unsafe { ReleaseCapture() };
                    let dur = self.media.lock().unwrap().duration_ms;
                    self.remote.send(Cmd::Seek((f * dur as f32) as u32));
                    self.track_leave();
                } else if let Some((i, _, _)) = self.press.take() {
                    let _ = unsafe { ReleaseCapture() };
                    if let Some(path) = self.shelf.get(i) {
                        unsafe { ShellExecuteW(None, w!("open"), &HSTRING::from(path.as_str()), None, None, SW_SHOWNORMAL) };
                    }
                    self.track_leave();
                } else if self.t > 0.9 && self.page == Page::Home && self.media.lock().unwrap().present {
                    if let Some(c) = button_at(x, y, self.open_h) {
                        self.btn_press[match c {
                            Cmd::Prev => 0,
                            Cmd::Next => 2,
                            _ => 1,
                        }] = 1.0;
                        self.sync_timer();
                        let (can_prev, can_next) = {
                            let m = self.media.lock().unwrap();
                            (m.can_prev, m.can_next)
                        };
                        match c {
                            Cmd::Next if !can_next => {}
                            Cmd::Prev if !can_prev => self.remote.send(Cmd::Seek(0)),
                            _ => {
                                if c == Cmd::Toggle {
                                    self.press_pulse = 1.0;
                                    self.sync_timer();
                                }
                                self.remote.send(c)
                            }
                        }
                    } else if let Some(i) = self.lyric_at(x, y) {
                        let (start, duration_ms) = {
                            let media = self.media.lock().unwrap();
                            (media.lyrics.as_ref().and_then(|l| l.get(i)).map(|l| l.0), media.duration_ms)
                        };
                        if let Some(ms) = start {
                            self.remote.send(Cmd::Seek(lyric_seek_ms(ms, duration_ms)));
                            // Drop any wheel offset so the list centres on the clicked line right away.
                            (self.user_scroll, self.user_until) = (0.0, None);
                        }
                    }
                }
            }
            // Wheel over the lyrics scrolls through the whole song; it drifts back to the sung line when idle.
            // Wheel over the page switch: previous / next page.
            WM_MOUSEWHEEL if self.t > 0.9 && self.cursor.is_some_and(|(x, y)| switch_at(x, y, (CANVAS_W + self.open_w) / 2.0)) => {
                let notches = ((wp.0 >> 16) as u16 as i16) as i32 / 120;
                self.step_page(if notches > 0 { -1 } else { 1 });
            }
            WM_MOUSEWHEEL if self.t > 0.9 && self.page == Page::Home && self.cursor.is_some_and(|(x, y)| inside(&self.lyrics_area(), x, y)) => {
                let notches = ((wp.0 >> 16) as u16 as i16) as f32 / 120.0;
                let len = self.media.lock().unwrap().lyrics.as_ref().map_or(0, |l| l.len()) as f32;
                let cur = self.lyr_idx.map_or(-1.0, |i| i as f32);
                self.user_scroll = (self.user_scroll - notches).clamp(-cur.max(0.0), (len - 1.0 - cur).max(0.0));
                self.user_until = Some(Instant::now() + Duration::from_secs(4));
                self.sync_timer();
                let _ = self.render();
            }
            WM_MOUSEWHEEL if self.t > 0.9 && self.page == Page::Queue => {
                let notches = ((wp.0 >> 16) as u16 as i16) as i32 / 120;
                let max = self.queue_list().0.len().saturating_sub(QUEUE_ROWS) as i32;
                self.queue_scroll = (self.queue_scroll as i32 - notches).clamp(0, max) as usize;
                let _ = self.render();
            }
            WM_MOUSEWHEEL if self.t > 0.9 && self.page == Page::Clip => {
                let notches = ((wp.0 >> 16) as u16 as i16) as i32 / 120;
                let max = self.clips.len().saturating_sub(CLIP_ROWS) as i32;
                self.clip_scroll = (self.clip_scroll as i32 - notches).clamp(0, max) as usize;
                let _ = self.render();
            }
            WM_CLIPBOARDUPDATE => {
                if !clip::excluded() {
                    if let Some(text) = menu::clipboard_text(self.hwnd) {
                        if clip::push(&mut self.clips, text) {
                            self.clip_scroll = 0;
                            clip::save(&self.clips);
                            let _ = self.render();
                        }
                    }
                }
            }
            WM_NOTIF => {
                let (text, logo) = notif::LAST.lock().unwrap().clone();
                self.show_toast(text);
                self.toast_icon = logo.and_then(|b| unsafe { self.decode_art(&b).ok() });
            }
            // Wheel anywhere else on the notch: master volume, 2% per notch (the HUD shows the level).
            WM_MOUSEWHEEL if self.cursor.is_some() => {
                let notches = ((wp.0 >> 16) as u16 as i16) as f32 / 120.0;
                let app = self.media.lock().unwrap().app.clone();
                if let Some((level, _)) = hud::level(&app) {
                    hud::set_level(&app, level + 0.02 * notches);
                }
                let _ = self.render();
            }
            // Pointer hand over a clickable lyric line, like a link.
            WM_SETCURSOR if self.hovered_lyric().is_some() => unsafe {
                SetCursor(LoadCursorW(None, IDC_HAND).ok());
                return Some(LRESULT(1));
            },
            WM_RBUTTONUP if self.t > 0.9 && self.page == Page::Shelf => {
                let (x, y) = self.mouse_dip(lp);
                if let Some(i) = shelf::tile_at(x, y, self.shelf.len()) {
                    self.shelf.remove(i);
                    self.shelf_changed();
                    self.sync_timer();
                }
            }
            WM_TIMER if wp.0 == TIMER_ANIM => {
                // A 16 ms timer fires every 15-32 ms, so motion stuttered; wait for the next vsync instead.
                let _ = unsafe { DwmFlush() };
                self.tick();
                let _ = self.render();
                self.sync_timer();
            }
            WM_CHAR if self.editing.is_some() => {
                match wp.0 as u32 {
                    13 => self.finish_edit(true),
                    27 => self.finish_edit(false),
                    8 => {
                        if let Some(t) = self.editing.as_mut() {
                            t.pop();
                        }
                    }
                    c if c >= 32 => {
                        (self.queue_scroll, self.row_menu) = (0, None);
                        if let (Some(t), Some(ch)) = (self.editing.as_mut(), char::from_u32(c)) {
                            if t.chars().count() < 80 {
                                t.push(ch);
                            }
                        }
                    }
                    _ => {}
                }
                let _ = self.render();
            }
            WM_KILLFOCUS if self.editing.is_some() => self.finish_edit(true),
            WM_TIMER if wp.0 == TIMER_SLOW => {
                let now = Instant::now();
                if let Some(msg) = self.focus.tick(now, &focus::today()) {
                    self.show_toast(msg);
                }
                if let Some(msg) = self.popups.poll().pop() {
                    self.show_toast(msg);
                }
                if self.water {
                    if self.water_until.is_some_and(|u| now >= u) && !self.hover {
                        self.end_water(WATER_SNOOZE);
                    }
                } else if now >= self.water_due && !self.game && !self.hover && self.editing.is_none() {
                    self.water = true;
                    self.water_until = Some(now + WATER_SHOW);
                    self.target = 1.0;
                    self.sync_timer();
                }
                let busy = matches!(
                    unsafe { SHQueryUserNotificationState() },
                    Ok(QUNS_BUSY | QUNS_RUNNING_D3D_FULL_SCREEN | QUNS_PRESENTATION_MODE)
                );
                // Stay on screen over games and videos, but as a mini pill.
                if busy != self.game {
                    self.game = busy;
                    self.sync_timer();
                }
                if !self.anim_on {
                    let _ = self.render(); // keeps the clock current
                }
            }
            WM_MEDIA => {
                mic::set_player(&self.media.lock().unwrap().app.clone());
                let len = self.queue_list().0.len();
                self.queue_scroll = self.queue_scroll.min(len.saturating_sub(QUEUE_ROWS));
                self.tick();
                let _ = self.render();
                self.sync_timer();
            }
            WM_HOTKEY if wp.0 == HOTKEY_OCR as usize => unsafe { ocr::start(self.hwnd, WM_OCR) },
            WM_OCR => self.show_toast(if wp.0 == 1 { "Texto copiado" } else { "Nenhum texto encontrado" }),
            WM_MIC => self.show_toast(match wp.0 {
                0 => "Instale o VB-CABLE para usar",
                1 => "Música no microfone: use CABLE Output",
                _ => "Música no microfone desligada",
            }),
            WM_CONTROL => {
                let msg = match (wp.0 / 4, wp.0 % 4) {
                    (0, 1) => "Adicionada à fila",
                    (0, 2) => "Adicionada à playlist",
                    (0, _) => "Tocando",
                    (1, _) => "Precisa do Spotify Premium",
                    (3, 2) => "Só dá para adicionar em playlist sua",
                    (2, _) => {
                        // The saved login predates the playback permission: ask Spotify once more for it.
                        // The old login keeps working for the queue until the new one replaces it.
                        CONNECT_REQ.set(true);
                        "Autorize no navegador e tente de novo"
                    }
                    _ => "Não deu certo, tente de novo",
                };
                self.show_toast(msg);
                self.remote.refresh_queue();
                let _ = self.render();
            }
            WM_HUD => {
                let (level, muted) = hud::unpack(lp);
                self.show_hud(wp.0, level, muted);
            }
            WM_POWERBROADCAST if wp.0 == PBT_POWERSETTINGCHANGE as usize => {
                if let Some(level) = hud::brightness_from(lp) {
                    // The first report is the current value sent on registration, not a user change.
                    if std::mem::replace(&mut self.brightness_seen, true) {
                        self.show_hud(hud::KIND_BRIGHTNESS, level, false);
                    }
                }
                return Some(LRESULT(1));
            }
            WM_TRAY => {
                let ev = (lp.0 & 0xffff) as u32;
                if ev == WM_RBUTTONUP || ev == WM_LBUTTONUP {
                    MENU_REQ.set(true);
                }
            }
            WM_ENTERIDLE => unsafe { menu::style_window(wp, lp) },
            WM_MEASUREITEM => return Some(LRESULT(unsafe { menu::measure(lp, self.scale) } as isize)),
            WM_DRAWITEM => return Some(LRESULT(unsafe { menu::draw(lp, self.scale) } as isize)),
            WM_SPOTIFY => {
                self.spotify_on = wp.0 == 1;
                if self.spotify_on {
                    self.remote.refresh_queue();
                }
            }
            _ => return None,
        }
        Some(LRESULT(0))
    }

}

fn clock() -> (String, String) {
    let t = unsafe { GetLocalTime() };
    (
        // Thin spaces: the chunky display font sets the colon tight against the digits.
        format!("{:02}\u{2009}:\u{2009}{:02}", t.wHour, t.wMinute),
        format!("{}, {} de {}", DIAS[t.wDayOfWeek as usize % 7], t.wDay, MESES[(t.wMonth as usize + 11) % 12]),
    )
}

/// Opens the tray menu and carries out the choice. Must run with no App borrow held.
unsafe fn tray_command(hwnd: HWND) {
    let spotify_on = APP.with(|c| c.borrow().as_ref().is_some_and(|a| a.spotify_on));
    match menu::show(hwnd, spotify_on) {
        menu::QUIT => PostQuitMessage(0),
        menu::STARTUP => menu::set_startup(!menu::startup_enabled()),
        menu::OCR => ocr::start(hwnd, WM_OCR),
        menu::MIC => {
            let on = !mic::ENABLED.load(std::sync::atomic::Ordering::Relaxed);
            mic::set_enabled(on);
            let msg = match (on, mic::cable_installed()) {
                (true, false) => 0,
                (true, true) => 1,
                _ => 2,
            };
            let _ = PostMessageW(Some(hwnd), WM_MIC, WPARAM(msg), LPARAM(0));
        }
        menu::MIC_MUTE => mic::set_mute_mic(!mic::MUTE_MIC.load(std::sync::atomic::Ordering::Relaxed)),
        menu::MIC_GAIN => mic::next_gain(),
        f if (menu::FILTER_BASE..menu::FILTER_BASE + mic::FILTERS.len() as u32).contains(&f) => mic::set_filter(f - menu::FILTER_BASE),
        menu::SPOTIFY_DISCONNECT => {
            spotify::disconnect();
            let _ = PostMessageW(Some(hwnd), WM_SPOTIFY, WPARAM(0), LPARAM(0));
        }
        menu::SPOTIFY_CONNECT => connect_spotify(hwnd),
        _ => {}
    }
}

/// Starts the Spotify login: with the built-in Client ID right away, otherwise with one copied by the user.
unsafe fn connect_spotify(hwnd: HWND) {
    let builtin = (!spotify::CLIENT_ID.is_empty()).then(|| spotify::CLIENT_ID.to_string());
    let id = builtin.or_else(|| menu::clipboard_text(hwnd).map(|t| t.trim().to_string()).filter(|t| spotify::valid_client_id(t)));
    match id {
        Some(id) => {
            let raw = hwnd.0 as isize;
            spotify::connect(id, move |res| {
                let hwnd = HWND(raw as _);
                let _ = PostMessageW(Some(hwnd), WM_SPOTIFY, WPARAM(res.is_ok() as usize), LPARAM(0));
                if let Err(e) = res {
                    let msg = HSTRING::from(format!("Não foi possível conectar ao Spotify.\n\n{e}"));
                    MessageBoxW(None, &msg, w!("Ilha"), MB_ICONWARNING);
                }
            });
        }
        None => {
            let help = format!(
                "Para mostrar a fila, o Ilha usa a API do Spotify com um app seu (grátis, uma vez só):\n\n\
                 1. Abra developer.spotify.com/dashboard e clique em Create app.\n\
                 2. Em Redirect URIs, adicione exatamente:\n    {}\n\
                 3. Marque Web API e salve.\n\
                 4. Copie o Client ID do app.\n\
                 5. Volte aqui e clique de novo em Conectar Spotify.\n\n\
                 Abrir o painel do Spotify agora?",
                spotify::REDIRECT
            );
            if MessageBoxW(Some(hwnd), &HSTRING::from(help), w!("Conectar Spotify"), MB_YESNO | MB_ICONINFORMATION) == IDYES {
                ShellExecuteW(None, w!("open"), w!("https://developer.spotify.com/dashboard"), None, None, SW_SHOWNORMAL);
            }
        }
    }
}

/// The embedded app icon (resource 1, see assets/ilha.rc) at a given pixel size.
unsafe fn app_icon(size: i32) -> HICON {
    let hinst = GetModuleHandleW(None).ok().map(|m| HINSTANCE(m.0));
    LoadImageW(hinst, PCWSTR(1 as _), IMAGE_ICON, size, size, LR_DEFAULTCOLOR)
        .map(|h| HICON(h.0))
        .unwrap_or_default()
}

unsafe fn tray(hwnd: HWND, op: NOTIFY_ICON_MESSAGE) {
    let mut nid = NOTIFYICONDATAW {
        cbSize: size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: 1,
        uFlags: NIF_ICON | NIF_MESSAGE | NIF_TIP,
        uCallbackMessage: WM_TRAY,
        hIcon: app_icon(GetSystemMetrics(SM_CXSMICON)),
        ..Default::default()
    };
    for (d, s) in nid.szTip.iter_mut().zip("Ilha".encode_utf16()) {
        *d = s;
    }
    let _ = Shell_NotifyIconW(op, &nid);
}

extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    // Messages sent re-entrantly (SetWindowPos, menus) find the state borrowed and fall to DefWindowProc.
    let handled = APP.with(|cell| cell.try_borrow_mut().ok()?.as_mut()?.handle(msg, wp, lp));
    // DoDragDrop runs a modal loop that re-enters wndproc, so start it only after the borrow ends.
    if let Some(path) = DRAG_OUT.with(|d| d.borrow_mut().take()) {
        let _ = shelf::drag_out(&path);
    }
    if MENU_REQ.replace(false) {
        unsafe { tray_command(hwnd) };
    }
    if CONNECT_REQ.replace(false) {
        unsafe { connect_spotify(hwnd) };
    }
    handled.unwrap_or_else(|| unsafe { DefWindowProcW(hwnd, msg, wp, lp) })
}

fn main() -> Result<()> {
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\Ilha.SingleInstance"))?;
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return Ok(());
        }
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        let _ = OleInitialize(None); // STA + OLE, needed for drag and drop
        // 1 ms timer resolution: animation ticks arrive evenly instead of on the default ~16 ms grid.
        windows::Win32::Media::timeBeginPeriod(1);

        let hinst: HINSTANCE = GetModuleHandleW(None)?.into();
        let class = w!("IlhaNotch");
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class,
            hCursor: LoadCursorW(None, IDC_ARROW)?,
            hIcon: app_icon(GetSystemMetrics(SM_CXICON)),
            ..Default::default()
        });
        // No redirection bitmap: the window's pixels come only from the composition tree (glass + content).
        let hwnd = CreateWindowExW(
            WS_EX_NOREDIRECTIONBITMAP | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class,
            w!("Ilha"),
            WS_POPUP,
            0,
            0,
            10,
            10,
            None,
            None,
            Some(hinst),
            None,
        )?;
        // Lets the host backdrop brush blur what is behind this window.
        let on = BOOL(1);
        let _ = DwmSetWindowAttribute(hwnd, DWMWA_USE_HOSTBACKDROPBRUSH, &on as *const _ as _, size_of::<BOOL>() as u32);

        let shared = Arc::new(Mutex::new(MediaInfo::default()));
        // Posts before APP is set fall through to DefWindowProc; the next poll re-sends them.
        let remote = media::spawn(hwnd, WM_MEDIA, shared.clone());
        let mut app = App::new(hwnd, shared, remote)?;
        app.shelf = shelf::load();
        weather::spawn(app.weather.clone());
        mic::load();
        mic::start();
        app.shelf_changed();
        APP.with(|c| *c.borrow_mut() = Some(app));
        let _ = shelf::register(hwnd, |ev| {
            APP.with(|cell| {
                if let Some(app) = cell.try_borrow_mut().ok().as_deref_mut().and_then(Option::as_mut) {
                    app.on_drop(ev);
                }
            })
        });

        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        // shortcut: the tray icon is not re-added after an Explorer restart (TaskbarCreated); add it if users report a missing icon.
        tray(hwnd, NIM_ADD);
        SetTimer(Some(hwnd), TIMER_SLOW, 1000, None);
        // Win+Shift+T, like PowerToys' Text Extractor; if another app owns it, the tray menu still works.
        let _ = RegisterHotKey(Some(hwnd), HOTKEY_OCR, MOD_WIN | MOD_SHIFT | MOD_NOREPEAT, 'T' as u32);
        let _ = windows::Win32::System::DataExchange::AddClipboardFormatListener(hwnd);
        notif::spawn(hwnd, WM_NOTIF);
        let _volume = hud::watch_volume(hwnd, WM_HUD);
        hud::watch_brightness(hwnd);
        let _hook = _volume.as_ref().ok().map(hud::take_volume_keys);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        tray(hwnd, NIM_DELETE);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn buttons_hit() {
        let (cx, h) = (CANVAS_W / 2.0, HOME_H + LYRICS_H);
        let y = btn_y(h);
        assert_eq!(button_at(cx, y, h), Some(Cmd::Toggle));
        assert_eq!(button_at(cx - BTN_GAP + 5.0, y - 5.0, h), Some(Cmd::Prev));
        assert_eq!(button_at(cx + BTN_GAP, y + BTN_R - 1.0, h), Some(Cmd::Next));
        assert_eq!(button_at(cx + BTN_GAP / 2.0, y, h), None);
        assert_eq!(button_at(cx, 20.0, h), None);
        // Buttons fit inside the open notch in both heights.
        assert!(btn_y(HOME_H) + BTN_R <= HOME_H && btn_y(h) + BTN_R <= h);
    }

    #[test]
    fn lyric_seek_stays_inside_track_duration() {
        assert_eq!(lyric_seek_ms(10_000, 180_000), 10_000);
        assert_eq!(lyric_seek_ms(181_000, 180_000), 179_500);
        assert_eq!(lyric_seek_ms(10_000, 0), 10_000);
        assert_eq!(lyric_seek_ms(200, 200), 0);
    }

    #[test]
    fn seek_hit() {
        let h = HOME_H;
        let y = bar_y(h);
        assert_eq!(seek_at(BAR_X0, y, h), Some(0.0));
        assert_eq!(seek_at(BAR_X1 + 4.0, y + 8.0, h), Some(1.0));
        assert_eq!(seek_at((BAR_X0 + BAR_X1) / 2.0, y, h), Some(0.5));
        assert_eq!(seek_at((BAR_X0 + BAR_X1) / 2.0, btn_y(h), h), None);
        assert_eq!(mmss(3_725_000), "62:05");
    }

    #[test]
    fn layout_fits() {
        // Lyrics sit between the header and the progress bar; everything fits the canvas.
        assert!(LYRICS_TOP >= 54.0 && LYRICS_TOP + LYRICS_H <= bar_y(HOME_H + LYRICS_H) - 8.0);
        assert!(HOME_H + LYRICS_H <= CANVAS_H);
        assert!(switch_at(OPEN_X1 - SWITCH_DX, TAB_Y, OPEN_X1) && !switch_at(OPEN_X1 - 80.0, TAB_Y, OPEN_X1));
        assert_eq!(page_after(Page::Monitor, 1), Page::Home);
        assert_eq!(page_after(Page::Home, -1), Page::Monitor);
        // "Limpar" and the header text stay clear of the page switch.
        assert!(CLEAR.right < OPEN_X1 - SWITCH_DX - 20.0 && HEADER_END >= SWITCH_DX + 20.0);
        // The mascot fits between the header text and the page switch.
        assert!(MASCOT_DX + 12.0 <= HEADER_END && MASCOT_DX - 12.0 >= SWITCH_DX + 8.0);
        // The volume control sits clear of the "next" button.
        assert!(VOL_ICON_X - 10.0 > CANVAS_W / 2.0 + BTN_GAP + BTN_R);
        // The queue page fits the canvas with all its rows.
        assert!(QUEUE_TOP + QUEUE_ROWS as f32 * QUEUE_ROW + 10.0 <= CANVAS_H);
        // The open notch may overshoot a little on the spring; it must still fit the canvas.
        assert!((HOME_H + LYRICS_H) * 1.05 <= CANVAS_H && OPEN_W * 1.05 <= CANVAS_W);
        // Widgets, tasks and the water card fit the canvas, even with the spring's overshoot.
        assert!(WIDGET_H * 1.05 <= CANVAS_H && WATER_H * 1.05 <= CANVAS_H && WATER_W * 1.05 <= CANVAS_W);
        assert!((TASK_TOP + TASK_ROWS as f32 * TASK_ROW + 10.0) * 1.05 <= CANVAS_H);
        // The calendar's six rows end inside the widget page, below the tabs.
        assert!(58.0 + 5.0 * 12.4 + 6.5 <= WIDGET_H && 38.0 > TAB_Y + 12.0);
        assert!(WATER_BTN.bottom <= WATER_H);
    }

    #[test]
    fn scroll_bar() {
        assert_eq!(scroll_thumb(3, 0, 64.0), None);
        let (t0, b0) = scroll_thumb(100, 0, 64.0).unwrap();
        let (t1, b1) = scroll_thumb(100, 96, 64.0).unwrap();
        assert!(t0 == 66.0 && t1 > t0 && (b1 - t1 - (b0 - t0)).abs() < 1e-3);
        assert_eq!(scroll_from_bar(100, 0.0, 64.0), 0);
        assert_eq!(scroll_from_bar(100, 500.0, 64.0), 96);
    }

    #[test]
    fn motion_curves() {
        assert!((back_out(0.0)).abs() < 1e-5 && (back_out(1.0) - 1.0).abs() < 1e-5);
        assert!(back_out(0.8) > 1.0, "overshoots before settling");
        // Header starts first; everything has landed once the reveal finishes.
        assert!(stagger(0.2, 0).0 > stagger(0.2, 2).0);
        assert_eq!(stagger(1.0, 2), (1.0, 0.0));
    }

    #[test]
    fn calendar_and_task_rows() {
        // 22 Nov 2026 is a Sunday, so the 1st is too; February 2024 had 29 days.
        assert_eq!(month_grid(22, 0, 11, 2026), (0, 30));
        assert_eq!(month_grid(15, 4, 2, 2024), (4, 29));
        assert_eq!(task_at(TASK_TOP + 1.0, 3), Some(0));
        assert_eq!(task_at(TASK_TOP + TASK_ROW * 2.5, 3), Some(2));
        assert_eq!(task_at(TASK_TOP + TASK_ROW * 2.5, 2), None);
        assert_eq!(task_at(TASK_TOP - 1.0, 3), None);
    }

    #[test]
    fn long_lyrics_wrap_only_when_wrapped_text_fits() {
        assert!(lyric_wraps(301.0, 300.0, 36.0, 54.0, 18.0));
        assert!(!lyric_wraps(300.0, 300.0, 36.0, 54.0, 18.0));
        assert!(!lyric_wraps(301.0, 300.0, 18.0, 54.0, 18.0));
        assert!(!lyric_wraps(301.0, 300.0, 72.0, 54.0, 18.0));
    }

    #[test]
    fn lyric_click_target() {
        // List centred at y=90, sung line 5: the middle row is 5, one row up is 4, one down is 6.
        assert_eq!(line_under(90.0, 90.0, LINE_H, 5.0), Some(5));
        assert_eq!(line_under(90.0 - LINE_H, 90.0, LINE_H, 5.0), Some(4));
        assert_eq!(line_under(90.0 + LINE_H * 0.6, 90.0, LINE_H, 5.0), Some(6));
        // Before the first line nothing exists above it.
        assert_eq!(line_under(90.0 - LINE_H, 90.0, LINE_H, 0.0), None);
    }

    #[test]
    fn lyric_fade() {
        assert_eq!(lyric_alpha(0.0, true), 1.0);
        assert_eq!(lyric_alpha(1.0, false), TEXT_3);
        // The sung line stays bright even when the wheel has moved it off centre.
        assert_eq!(lyric_alpha(-1.0, true), 1.0);
        assert_eq!(lyric_alpha(2.5, true), 0.0);
        assert!(lyric_alpha(0.5, false) > lyric_alpha(1.5, false));
    }

    #[test]
    fn easing_ends() {
        assert_eq!(smooth(0.0), 0.0);
        assert_eq!(smooth(1.0), 1.0);
        let mut v = 0.0;
        for _ in 0..200 {
            approach(&mut v, 1.0, 0.2);
        }
        assert_eq!(v, 1.0);
    }
}
