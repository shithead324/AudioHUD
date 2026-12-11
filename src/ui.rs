//! Minimal native Win32 settings window (created on open, destroyed on close).

use std::cell::Cell;
use std::sync::atomic::{AtomicIsize, Ordering};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Controls::Dialogs::*;
use windows::Win32::UI::Controls::*;
use windows::Win32::UI::HiDpi::GetDpiForSystem;
use windows::Win32::UI::Input::KeyboardAndMouse::{EnableWindow, GetFocus};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::settings::{self, ColorMode, Settings, FREQ_HIGH, FREQ_LOW, FREQ_SPAN, GATE_DB_MIN};

const CLASS: PCWSTR = w!("AudioHudSettings");

static UI_HWND: AtomicIsize = AtomicIsize::new(0);

thread_local! {
    static FONT: Cell<isize> = const { Cell::new(0) };
    /// X offset of the column being built.
    static COL: Cell<i32> = const { Cell::new(0) };
}

// Control IDs
const ID_POWER: i32 = 100;
const ID_RESTART: i32 = 101;
const ID_ORIENT: i32 = 110;
const ID_SIDES: i32 = 111;
const ID_REVERSE: i32 = 112;
const ID_MIC: i32 = 113;
const ID_MODE: i32 = 114;
const ID_AUTOSTART: i32 = 115;
const ID_GATE: i32 = 116;
const ID_GLOWPULSE: i32 = 117;
const ID_GLOWOWN: i32 = 118;
const ID_GLOWMODE: i32 = 119;
// 120..=133 are the numeric text boxes (keep them contiguous, see `is_field`).
const ID_BARS: i32 = 120;
const ID_LEN: i32 = 121;
const ID_GAP: i32 = 122;
const ID_OPACITY: i32 = 123;
const ID_SENS: i32 = 124;
const ID_SMOOTH: i32 = 125;
const ID_COLCOUNT: i32 = 126;
const ID_SPEED: i32 = 127;
const ID_FMIN: i32 = 128;
const ID_FMAX: i32 = 129;
const ID_GATEDB: i32 = 130;
const ID_GLOWSIZE: i32 = 131;
const ID_GLOWSTR: i32 = 132;
const ID_REPICK: i32 = 133;
const ID_SW0: i32 = 140; // 140..=146 color swatches (146 = glow)
const ID_SW6: i32 = 146;

// Win32 values not re-exported conveniently by the windows crate.
const EM_SETSEL: u32 = 0x00B1;
const EM_SETLIMITTEXT: u32 = 0x00C5;
/// Sent by the dialog manager when Enter is pressed (no default button here).
const ID_ENTER: i32 = 1;
/// Sent by the dialog manager when Esc is pressed.
const ID_ESC: i32 = 2;

const TIMER_SAVE: usize = 1;

fn sc(v: i32) -> i32 {
    let dpi = unsafe { GetDpiForSystem() } as i32;
    v * dpi.max(96) / 96
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn hwnd_from(v: isize) -> HWND {
    HWND(v as *mut std::ffi::c_void)
}

fn bgr(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | ((rgb >> 16) & 0xFF))
}

fn from_bgr(c: COLORREF) -> u32 {
    ((c.0 & 0xFF) << 16) | (c.0 & 0xFF00) | ((c.0 >> 16) & 0xFF)
}

// ---------------------------------------------------------------------------
// Public API
// ---------------------------------------------------------------------------

pub fn init() {
    unsafe {
        let icc = INITCOMMONCONTROLSEX {
            dwSize: std::mem::size_of::<INITCOMMONCONTROLSEX>() as u32,
            dwICC: ICC_STANDARD_CLASSES,
        };
        let _ = InitCommonControlsEx(&icc);
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(ui_proc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as usize as *mut std::ffi::c_void),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

/// Opens the settings window (or brings it to the front if already open).
pub fn open() {
    unsafe {
        let existing = UI_HWND.load(Ordering::Relaxed);
        if existing != 0 {
            let h = hwnd_from(existing);
            let _ = ShowWindow(h, SW_SHOW);
            let _ = SetForegroundWindow(h);
            return;
        }
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let style = WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_MINIMIZEBOX;
        let mut rc = RECT {
            left: 0,
            top: 0,
            right: sc(836),
            bottom: sc(632),
        };
        let _ = AdjustWindowRect(&mut rc, style, false);
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            CLASS,
            w!("AudioHUD settings"),
            style | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            rc.right - rc.left,
            rc.bottom - rc.top,
            None,
            None,
            Some(hinst.into()),
            None,
        );
        if let Ok(h) = hwnd {
            UI_HWND.store(h.0 as isize, Ordering::Relaxed);
            let _ = SetForegroundWindow(h);
        }
    }
}

/// Lets Tab/Enter/arrow keys work in the settings window. Returns true if consumed.
pub fn is_dialog_message(msg: &mut MSG) -> bool {
    let h = UI_HWND.load(Ordering::Relaxed);
    if h == 0 {
        return false;
    }
    unsafe { IsDialogMessageW(hwnd_from(h), msg).as_bool() }
}

/// Call when the on/off state changed so the button text stays correct.
pub fn refresh_power() {
    let h = UI_HWND.load(Ordering::Relaxed);
    if h != 0 {
        unsafe { update_power_text(hwnd_from(h)) };
    }
}

// ---------------------------------------------------------------------------
// Window procedure
// ---------------------------------------------------------------------------

unsafe extern "system" fn ui_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            build(hwnd);
            LRESULT(0)
        }
        WM_COMMAND => {
            on_command(hwnd, wp, lp);
            LRESULT(0)
        }
        WM_DRAWITEM => {
            draw_swatch(lp);
            LRESULT(1)
        }
        WM_TIMER => {
            if wp.0 == TIMER_SAVE {
                let _ = KillTimer(Some(hwnd), TIMER_SAVE);
                settings::save();
            }
            LRESULT(0)
        }
        WM_CLOSE => {
            // Don't lose a value that was typed but not confirmed yet.
            if let Some(id) = focused_field(hwnd) {
                commit_field(hwnd, id);
            }
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            let _ = KillTimer(Some(hwnd), TIMER_SAVE);
            settings::save();
            UI_HWND.store(0, Ordering::Relaxed);
            FONT.with(|f| {
                let v = f.replace(0);
                if v != 0 {
                    let _ = DeleteObject(HGDIOBJ(v as *mut std::ffi::c_void));
                }
            });
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

// ---------------------------------------------------------------------------
// Building the controls
// ---------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
unsafe fn ctl(
    parent: HWND,
    class: PCWSTR,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    ctl_ex(parent, WINDOW_EX_STYLE(0), class, text, style, x, y, w, h, id)
}

#[allow(clippy::too_many_arguments)]
unsafe fn ctl_ex(
    parent: HWND,
    ex_style: WINDOW_EX_STYLE,
    class: PCWSTR,
    text: &str,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    id: i32,
) -> HWND {
    let t = wide(text);
    let hinst = GetModuleHandleW(None).unwrap_or_default();
    let hwnd = CreateWindowExW(
        ex_style,
        class,
        PCWSTR(t.as_ptr()),
        WINDOW_STYLE(style | WS_CHILD.0 | WS_VISIBLE.0),
        sc(x + COL.with(|c| c.get())),
        sc(y),
        sc(w),
        sc(h),
        Some(parent),
        Some(HMENU(id as usize as *mut std::ffi::c_void)),
        Some(hinst.into()),
        None,
    )
    .unwrap_or_default();
    let font = FONT.with(|f| f.get());
    if font != 0 {
        SendMessageW(hwnd, WM_SETFONT, Some(WPARAM(font as usize)), Some(LPARAM(1)));
    }
    hwnd
}

unsafe fn label(parent: HWND, text: &str, y: i32) {
    ctl(parent, w!("STATIC"), text, 0, 16, y + 4, 130, 20, -1);
}

unsafe fn combo(parent: HWND, y: i32, id: i32, items: &[&str], sel: usize) {
    let h = ctl(
        parent,
        w!("COMBOBOX"),
        "",
        (CBS_DROPDOWNLIST | CBS_HASSTRINGS) as u32 | WS_TABSTOP.0 | WS_VSCROLL.0,
        150,
        y,
        250,
        200,
        id,
    );
    for it in items {
        let t = wide(it);
        SendMessageW(h, CB_ADDSTRING, Some(WPARAM(0)), Some(LPARAM(t.as_ptr() as isize)));
    }
    SendMessageW(h, CB_SETCURSEL, Some(WPARAM(sel)), Some(LPARAM(0)));
}

unsafe fn checkbox(parent: HWND, y: i32, id: i32, text: &str, checked: bool) {
    let h = ctl(
        parent,
        w!("BUTTON"),
        text,
        BS_AUTOCHECKBOX as u32 | WS_TABSTOP.0,
        16,
        y,
        380,
        24,
        id,
    );
    SendMessageW(
        h,
        BM_SETCHECK,
        Some(WPARAM(if checked { 1 } else { 0 })),
        Some(LPARAM(0)),
    );
}

// ---------------------------------------------------------------------------
// Numeric text boxes
// ---------------------------------------------------------------------------

/// The text boxes are the controls with ids ID_BARS..=ID_GATEDB.
fn is_field(id: i32) -> bool {
    (ID_BARS..=ID_REPICK).contains(&id)
}

/// Unit + allowed range shown to the right of a text box.
fn hint(id: i32) -> String {
    match id {
        ID_BARS => "(1 to 200)".into(),
        ID_LEN => "% of screen (0 to 50)".into(),
        ID_GAP => "% (0 to 80)".into(),
        ID_OPACITY => "% (5 to 100)".into(),
        ID_SENS => "(0 to 100)".into(),
        ID_SMOOTH => "ms (10 to 1000)".into(),
        ID_COLCOUNT => "(2 to 6)".into(),
        ID_SPEED => "(1 to 100)".into(),
        ID_FMIN | ID_FMAX => format!("Hz ({FREQ_LOW} to {FREQ_HIGH})"),
        ID_GATEDB => format!("dB ({GATE_DB_MIN} to 0)"),
        ID_GLOWSIZE => "px (4 to 100)".into(),
        ID_GLOWSTR => "% (1 to 100)".into(),
        ID_REPICK => "% of length (0 to 50)".into(),
        _ => String::new(),
    }
}

fn field_get(s: &Settings, id: i32) -> i32 {
    match id {
        ID_BARS => s.bars as i32,
        ID_LEN => s.max_len_pct as i32,
        ID_GAP => s.gap_pct as i32,
        ID_OPACITY => s.opacity as i32,
        ID_SENS => s.sensitivity as i32,
        ID_SMOOTH => s.smoothing_ms as i32,
        ID_COLCOUNT => s.color_count as i32,
        ID_SPEED => s.rgb_speed as i32,
        ID_FMIN => s.freq_min as i32,
        ID_FMAX => s.freq_max as i32,
        ID_GATEDB => s.gate_db,
        ID_GLOWSIZE => s.glow_size as i32,
        ID_GLOWSTR => s.glow_strength as i32,
        ID_REPICK => s.repick_pct as i32,
        _ => 0,
    }
}

/// Stores a typed value. `Settings::clamp` (run by `settings::update`) enforces
/// the final ranges; the frequency fields additionally clamp the edited field
/// against the other one so the other field never changes by surprise.
fn field_set(s: &mut Settings, id: i32, v: i32) {
    let u = v.max(0) as u32;
    match id {
        ID_BARS => s.bars = u,
        ID_LEN => s.max_len_pct = u,
        ID_GAP => s.gap_pct = u,
        ID_OPACITY => s.opacity = u,
        ID_SENS => s.sensitivity = u,
        ID_SMOOTH => s.smoothing_ms = u,
        ID_COLCOUNT => s.color_count = u,
        ID_SPEED => s.rgb_speed = u,
        ID_FMIN => {
            let hi = s.freq_max.saturating_sub(FREQ_SPAN).max(FREQ_LOW);
            s.freq_min = u.max(FREQ_LOW).min(hi);
        }
        ID_FMAX => {
            let lo = s.freq_min + FREQ_SPAN;
            s.freq_max = u.max(lo).min(FREQ_HIGH);
        }
        ID_GATEDB => s.gate_db = v,
        ID_GLOWSIZE => s.glow_size = u,
        ID_GLOWSTR => s.glow_strength = u,
        ID_REPICK => s.repick_pct = u,
        _ => {}
    }
}

/// A single-line numeric edit box showing the current value of field `id`.
unsafe fn edit(parent: HWND, x: i32, y: i32, w: i32, id: i32) {
    // The threshold is negative, so it can't use ES_NUMBER (digits only).
    let number = if id == ID_GATEDB { 0 } else { ES_NUMBER as u32 };
    let value = field_get(&settings::get(), id);
    let h = ctl_ex(
        parent,
        WS_EX_CLIENTEDGE,
        w!("EDIT"),
        &value.to_string(),
        ES_AUTOHSCROLL as u32 | number | WS_TABSTOP.0,
        x,
        y,
        w,
        23,
        id,
    );
    SendMessageW(h, EM_SETLIMITTEXT, Some(WPARAM(6)), Some(LPARAM(0)));
}

/// Label + text box + unit/range hint.
unsafe fn numbox(parent: HWND, y: i32, id: i32, text: &str) {
    label(parent, text, y);
    edit(parent, 150, y, 70, id);
    ctl(parent, w!("STATIC"), &hint(id), 0, 228, y + 4, 180, 20, -1);
}

unsafe fn field_text(hwnd: HWND, id: i32) -> Option<String> {
    let h = GetDlgItem(Some(hwnd), id).ok()?;
    let mut buf = [0u16; 32];
    let n = (GetWindowTextW(h, &mut buf).max(0) as usize).min(buf.len());
    Some(String::from_utf16_lossy(&buf[..n]))
}

/// Rewrites every text box with the value that is really in effect (this also
/// shows clamping, and reverts text that wasn't a valid number).
unsafe fn refresh_fields(hwnd: HWND) {
    let st = settings::get();
    for id in ID_BARS..=ID_REPICK {
        let want = field_get(&st, id).to_string();
        if field_text(hwnd, id).as_deref() != Some(want.as_str()) {
            let t = wide(&want);
            if let Ok(h) = GetDlgItem(Some(hwnd), id) {
                let _ = SetWindowTextW(h, PCWSTR(t.as_ptr()));
            }
        }
    }
}

/// Applies what was typed into text box `id`.
unsafe fn commit_field(hwnd: HWND, id: i32) {
    let typed = field_text(hwnd, id).and_then(|t| t.trim().parse::<i32>().ok());
    if let Some(v) = typed {
        settings::update(|s| field_set(s, id, v));
        if id == ID_COLCOUNT {
            update_enabled(hwnd);
        }
        mark_dirty(hwnd);
    }
    refresh_fields(hwnd);
}

/// The text box that currently has keyboard focus, if any.
unsafe fn focused_field(hwnd: HWND) -> Option<i32> {
    let f = GetFocus();
    if f.0.is_null() || GetParent(f).ok() != Some(hwnd) {
        return None;
    }
    let id = GetDlgCtrlID(f);
    is_field(id).then_some(id)
}

unsafe fn select_all(hwnd: HWND, id: i32) {
    if let Ok(h) = GetDlgItem(Some(hwnd), id) {
        SendMessageW(h, EM_SETSEL, Some(WPARAM(0)), Some(LPARAM(-1)));
    }
}

unsafe fn build(hwnd: HWND) {
    // Segoe UI 9pt
    let font = CreateFontW(
        -sc(12),
        0,
        0,
        0,
        400,
        0,
        0,
        0,
        DEFAULT_CHARSET,
        OUT_DEFAULT_PRECIS,
        CLIP_DEFAULT_PRECIS,
        CLEARTYPE_QUALITY,
        0,
        w!("Segoe UI"),
    );
    FONT.with(|f| f.set(font.0 as isize));

    let st = settings::get();
    let row = |n: i32| 58 + n * 30;

    ctl(hwnd, w!("BUTTON"), "", WS_TABSTOP.0, 16, 14, 150, 30, ID_POWER);
    ctl(hwnd, w!("BUTTON"), "Restart", WS_TABSTOP.0, 176, 14, 100, 30, ID_RESTART);
    update_power_text(hwnd);

    label(hwnd, "Orientation", row(0));
    combo(
        hwnd,
        row(0),
        ID_ORIENT,
        &["Vertical bars (left / right)", "Horizontal bars (top / bottom)"],
        if st.vertical { 0 } else { 1 },
    );
    label(hwnd, "Sides", row(1));
    combo(
        hwnd,
        row(1),
        ID_SIDES,
        &["Both sides (inverted)", "Left / top only", "Right / bottom only"],
        st.sides as usize,
    );
    checkbox(hwnd, row(2), ID_REVERSE, "Reverse bar order", st.reverse);

    numbox(hwnd, row(3), ID_BARS, "Bars per side");
    numbox(hwnd, row(4), ID_LEN, "Bar length");
    numbox(hwnd, row(5), ID_GAP, "Bar gap");
    numbox(hwnd, row(6), ID_OPACITY, "Opacity");
    numbox(hwnd, row(7), ID_SENS, "Sensitivity");
    numbox(hwnd, row(8), ID_SMOOTH, "Fall smoothing");

    // Frequency range: [min] - [max] Hz on one row.
    label(hwnd, "Frequency range", row(9));
    edit(hwnd, 150, row(9), 64, ID_FMIN);
    ctl(hwnd, w!("STATIC"), "\u{2013}", 1 /* SS_CENTER */, 216, row(9) + 4, 14, 20, -1);
    edit(hwnd, 232, row(9), 64, ID_FMAX);
    ctl(hwnd, w!("STATIC"), &hint(ID_FMAX), 0, 302, row(9) + 4, 112, 20, -1);

    checkbox(
        hwnd,
        row(10),
        ID_GATE,
        "Only react to sound above the loudness threshold",
        st.gate,
    );
    numbox(hwnd, row(11), ID_GATEDB, "Loudness threshold");

    checkbox(hwnd, row(12), ID_MIC, "React to microphone too (blended)", st.mic);

    label(hwnd, "Color mode", row(13));
    combo(
        hwnd,
        row(13),
        ID_MODE,
        &["Gradient", "RGB flow", "Per-bar colors (c1, c2, c1, c2 ...)", "Random (changes when a bar drops)"],
        match st.color_mode {
            ColorMode::Gradient => 0,
            ColorMode::RgbFlow => 1,
            ColorMode::Palette => 2,
            ColorMode::Random => 3,
        },
    );
    numbox(hwnd, row(14), ID_COLCOUNT, "Number of colors");

    label(hwnd, "Colors", row(15));
    for i in 0..6 {
        ctl(
            hwnd,
            w!("BUTTON"),
            "",
            BS_OWNERDRAW as u32 | WS_TABSTOP.0,
            150 + i * 42,
            row(15),
            36,
            26,
            ID_SW0 + i,
        );
    }

    numbox(hwnd, row(16), ID_SPEED, "RGB flow speed");
    checkbox(hwnd, row(17), ID_AUTOSTART, "Start with Windows", st.autostart);

    ctl(
        hwnd,
        w!("STATIC"),
        "Type a value, then press Enter (or click elsewhere) to apply it.",
        0,
        16,
        row(18),
        388,
        18,
        -1,
    );

    // Right column: glow and random colors.
    COL.with(|c| c.set(416));
    label(hwnd, "Edge glow", row(0));
    combo(hwnd, row(0), ID_GLOWMODE, &["Off", "Around each bar", "Whole edge"], st.glow_mode as usize);
    numbox(hwnd, row(1), ID_GLOWSIZE, "Glow size");
    numbox(hwnd, row(2), ID_GLOWSTR, "Glow strength");
    checkbox(hwnd, row(3), ID_GLOWPULSE, "Glow pulses with the sound", st.glow_pulse);
    checkbox(hwnd, row(4), ID_GLOWOWN, "Use one custom glow color", st.glow_own);
    label(hwnd, "Glow color", row(5));
    ctl(hwnd, w!("BUTTON"), "", BS_OWNERDRAW as u32 | WS_TABSTOP.0, 150, row(5), 36, 26, ID_SW6);
    numbox(hwnd, row(7), ID_REPICK, "Random: re-pick at");
    COL.with(|c| c.set(0));

    update_enabled(hwnd);
}

unsafe fn update_power_text(hwnd: HWND) {
    let on = crate::is_enabled();
    let t = wide(if on { "Turn off" } else { "Turn on" });
    let _ = SetDlgItemTextW(hwnd, ID_POWER, PCWSTR(t.as_ptr()));
}

/// Shows/hides/disables controls that don't apply to the chosen color mode.
unsafe fn update_enabled(hwnd: HWND) {
    let st = settings::get();
    let uses_palette = st.color_mode != ColorMode::RgbFlow;
    let set = |id: i32, enable: bool| {
        if let Ok(h) = GetDlgItem(Some(hwnd), id) {
            let _ = EnableWindow(h, enable);
        }
    };
    set(ID_COLCOUNT, uses_palette);
    set(ID_SPEED, !uses_palette);
    set(ID_GATEDB, st.gate);
    let glow = st.glow_mode != 0;
    for id in [ID_GLOWSIZE, ID_GLOWSTR, ID_GLOWPULSE, ID_GLOWOWN] {
        set(id, glow);
    }
    set(ID_SW6, glow && st.glow_own);
    set(ID_REPICK, st.color_mode == ColorMode::Random);
    if let Ok(h) = GetDlgItem(Some(hwnd), ID_SW6) {
        let _ = InvalidateRect(Some(h), None, true);
    }
    for i in 0..6 {
        if let Ok(h) = GetDlgItem(Some(hwnd), ID_SW0 + i) {
            let _ = ShowWindow(h, if (i as u32) < st.color_count { SW_SHOW } else { SW_HIDE });
            let _ = EnableWindow(h, uses_palette);
            let _ = InvalidateRect(Some(h), None, true);
        }
    }
}

// ---------------------------------------------------------------------------
// Handling input
// ---------------------------------------------------------------------------

fn mark_dirty(hwnd: HWND) {
    unsafe {
        SetTimer(Some(hwnd), TIMER_SAVE, 600, None);
    }
}

unsafe fn combo_sel(hwnd: HWND, id: i32) -> i32 {
    match GetDlgItem(Some(hwnd), id) {
        Ok(h) => SendMessageW(h, CB_GETCURSEL, Some(WPARAM(0)), Some(LPARAM(0))).0 as i32,
        Err(_) => 0,
    }
}

unsafe fn checked(hwnd: HWND, id: i32) -> bool {
    match GetDlgItem(Some(hwnd), id) {
        Ok(h) => SendMessageW(h, BM_GETCHECK, Some(WPARAM(0)), Some(LPARAM(0))).0 == 1,
        Err(_) => false,
    }
}

unsafe fn on_command(hwnd: HWND, wp: WPARAM, _lp: LPARAM) {
    let id = (wp.0 & 0xFFFF) as i32;
    let code = ((wp.0 >> 16) & 0xFFFF) as u32;
    if UI_HWND.load(Ordering::Relaxed) == 0 {
        return; // window not fully created yet / already being destroyed
    }
    if is_field(id) {
        // Typed values are applied when the box loses focus (Tab, click
        // elsewhere, closing the window) or on Enter - not on every keystroke,
        // so half-typed numbers never reach the visualizer.
        if code == EN_KILLFOCUS {
            commit_field(hwnd, id);
        }
        return;
    }
    match id {
        ID_ENTER if code == BN_CLICKED => {
            if let Some(f) = focused_field(hwnd) {
                commit_field(hwnd, f);
                select_all(hwnd, f);
            }
        }
        ID_ESC if code == BN_CLICKED => {
            // Revert the box to the value in effect.
            if let Some(f) = focused_field(hwnd) {
                refresh_fields(hwnd);
                select_all(hwnd, f);
            }
        }
        ID_POWER if code == BN_CLICKED => {
            crate::set_enabled(!crate::is_enabled());
        }
        ID_RESTART if code == BN_CLICKED => {
            crate::restart();
        }
        ID_ORIENT if code == CBN_SELCHANGE => {
            let v = combo_sel(hwnd, id) == 0;
            settings::update(|s| s.vertical = v);
            mark_dirty(hwnd);
        }
        ID_SIDES if code == CBN_SELCHANGE => {
            let v = combo_sel(hwnd, id).clamp(0, 2) as u8;
            settings::update(|s| s.sides = v);
            mark_dirty(hwnd);
        }
        ID_MODE if code == CBN_SELCHANGE => {
            let v = match combo_sel(hwnd, id) {
                1 => ColorMode::RgbFlow,
                2 => ColorMode::Palette,
                3 => ColorMode::Random,
                _ => ColorMode::Gradient,
            };
            settings::update(|s| s.color_mode = v);
            update_enabled(hwnd);
            mark_dirty(hwnd);
        }
        ID_GATE if code == BN_CLICKED => {
            let v = checked(hwnd, id);
            settings::update(|s| s.gate = v);
            update_enabled(hwnd);
            mark_dirty(hwnd);
        }
        ID_REVERSE if code == BN_CLICKED => {
            let v = checked(hwnd, id);
            settings::update(|s| s.reverse = v);
            mark_dirty(hwnd);
        }
        ID_MIC if code == BN_CLICKED => {
            let v = checked(hwnd, id);
            settings::update(|s| s.mic = v);
            mark_dirty(hwnd);
        }
        ID_AUTOSTART if code == BN_CLICKED => {
            let v = checked(hwnd, id);
            settings::update(|s| s.autostart = v);
            settings::apply_autostart(v);
            mark_dirty(hwnd);
        }
        ID_GLOWMODE if code == CBN_SELCHANGE => {
            let v = combo_sel(hwnd, id).clamp(0, 2) as u8;
            settings::update(|s| s.glow_mode = v);
            update_enabled(hwnd);
            mark_dirty(hwnd);
        }
        ID_GLOWPULSE | ID_GLOWOWN if code == BN_CLICKED => {
            let v = checked(hwnd, id);
            settings::update(|s| {
                if id == ID_GLOWPULSE {
                    s.glow_pulse = v;
                } else {
                    s.glow_own = v;
                }
            });
            update_enabled(hwnd);
            mark_dirty(hwnd);
        }
        ID_SW0..=ID_SW6 if code == BN_CLICKED => {
            pick_color(hwnd, (id - ID_SW0) as usize);
        }
        _ => {}
    }
}

unsafe fn pick_color(hwnd: HWND, index: usize) {
    let current = settings::get().colors[index];
    let mut custom = [COLORREF(0x00FF_FFFF); 16];
    let mut cc = CHOOSECOLORW {
        lStructSize: std::mem::size_of::<CHOOSECOLORW>() as u32,
        hwndOwner: hwnd,
        rgbResult: bgr(current),
        lpCustColors: custom.as_mut_ptr(),
        Flags: CC_RGBINIT | CC_FULLOPEN | CC_ANYCOLOR,
        ..Default::default()
    };
    if ChooseColorW(&mut cc).as_bool() {
        let rgb = from_bgr(cc.rgbResult);
        settings::update(|s| s.colors[index] = rgb);
        if let Ok(h) = GetDlgItem(Some(hwnd), ID_SW0 + index as i32) {
            let _ = InvalidateRect(Some(h), None, true);
        }
        mark_dirty(hwnd);
    }
}

unsafe fn draw_swatch(lp: LPARAM) {
    let dis = &*(lp.0 as *const DRAWITEMSTRUCT);
    let id = dis.CtlID as i32;
    if !(ID_SW0..=ID_SW6).contains(&id) {
        return;
    }
    let index = (id - ID_SW0) as usize;
    let disabled = dis.itemState.0 & ODS_DISABLED.0 != 0;
    let rgb = settings::get().colors[index];
    let rc = dis.rcItem;

    let fill = if disabled {
        CreateSolidBrush(COLORREF(0x00D0_D0D0))
    } else {
        CreateSolidBrush(bgr(rgb))
    };
    let border = CreateSolidBrush(COLORREF(0x0060_6060));
    FillRect(dis.hDC, &rc, fill);
    FrameRect(dis.hDC, &rc, border);
    if dis.itemState.0 & ODS_FOCUS.0 != 0 {
        let inner = RECT {
            left: rc.left + 2,
            top: rc.top + 2,
            right: rc.right - 2,
            bottom: rc.bottom - 2,
        };
        let _ = DrawFocusRect(dis.hDC, &inner);
    }
    let _ = DeleteObject(fill.into());
    let _ = DeleteObject(border.into());
}
