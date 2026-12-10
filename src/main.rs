#![windows_subsystem = "windows"]

mod audio;
mod overlay;
mod settings;
mod ui;

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::OnceLock;
use std::time::{Duration, Instant};

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::*;
use windows::Win32::UI::HiDpi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use audio::{Analyzer, Capture};
use overlay::{Layout, Overlays};

const WM_TRAY: u32 = WM_APP + 1;
const WM_TICK: u32 = WM_APP + 2;
const TRAY_ID: u32 = 1;

const IDM_SETTINGS: usize = 1001;
const IDM_TOGGLE: usize = 1002;
const IDM_RESTART: usize = 1003;
const IDM_EXIT: usize = 1004;

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);
static TASKBAR_CREATED: AtomicU32 = AtomicU32::new(0);
/// The ticker only produces frames while this is true.
static RUNNING: AtomicBool = AtomicBool::new(false);
/// A tick message is already queued (prevents flooding the message queue).
static PENDING: AtomicBool = AtomicBool::new(false);
static TICKER: OnceLock<std::thread::Thread> = OnceLock::new();

// ---------------------------------------------------------------------------
// App state (lives on the UI thread)
// ---------------------------------------------------------------------------

struct App {
    enabled: bool,
    overlays: Option<Overlays>,
    analyzer: Analyzer,
    loopback: Option<Capture>,
    mic: Option<Capture>,
    last: Instant,
    phase: f32,
    frame: u32,
}

thread_local! {
    static APP: RefCell<App> = RefCell::new(App {
        enabled: false,
        overlays: None,
        analyzer: Analyzer::new(),
        loopback: None,
        mic: None,
        last: Instant::now(),
        phase: 0.0,
        frame: 0,
    });
}

pub fn is_enabled() -> bool {
    APP.with(|a| a.try_borrow().map(|a| a.enabled).unwrap_or(true))
}

fn apply_enabled(a: &mut App, on: bool) {
    a.enabled = on;
    if on {
        let st = settings::get();
        a.loopback = Some(Capture::start(false));
        a.mic = if st.mic { Some(Capture::start(true)) } else { None };
        a.overlays = Overlays::new(&st);
        a.last = Instant::now();
        RUNNING.store(true, Ordering::Relaxed);
        if let Some(t) = TICKER.get() {
            t.unpark();
        }
    } else {
        RUNNING.store(false, Ordering::Relaxed);
        a.loopback = None;
        a.mic = None;
        a.overlays = None;
        a.analyzer.reset();
    }
}

pub fn set_enabled(on: bool) {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            apply_enabled(&mut a, on);
        }
    });
    ui::refresh_power();
}

pub fn restart() {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            apply_enabled(&mut a, false);
            apply_enabled(&mut a, true);
        }
    });
    ui::refresh_power();
}

/// One animation frame.
fn frame() {
    let st = settings::get();
    APP.with(|cell| {
        let Ok(mut guard) = cell.try_borrow_mut() else {
            return;
        };
        let a = &mut *guard;
        if !a.enabled {
            return;
        }
        let now = Instant::now();
        let dt = now.duration_since(a.last).as_secs_f32().clamp(0.001, 0.1);
        a.last = now;

        // Microphone on/off follows the setting live.
        if st.mic && a.mic.is_none() {
            a.mic = Some(Capture::start(true));
        } else if !st.mic && a.mic.is_some() {
            a.mic = None;
        }

        // Rebuild the windows if orientation/sides/length changed.
        let layout = Layout::of(&st);
        if a.overlays.as_ref().map_or(true, |o| o.layout != layout) {
            a.overlays = Overlays::new(&st);
        }

        a.phase = (a.phase + dt * st.rgb_speed as f32 * 0.006).fract();
        a.analyzer.update(dt, &st);

        a.frame = a.frame.wrapping_add(1);
        if let Some(o) = a.overlays.as_mut() {
            o.render(&a.analyzer.vals, &st, a.phase);
            if a.frame % 60 == 0 {
                o.raise();
            }
        }
    });
}

/// Screen resolution changed: drop the windows, the next frame rebuilds them.
fn on_display_change() {
    APP.with(|a| {
        if let Ok(mut a) = a.try_borrow_mut() {
            a.overlays = None;
        }
    });
}

// ---------------------------------------------------------------------------
// Ticker thread: wakes the UI thread ~60 times per second while running
// ---------------------------------------------------------------------------

fn ticker() {
    unsafe {
        let timer = CreateWaitableTimerExW(
            None,
            PCWSTR::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS.0,
        )
        .ok();
        let mut armed = false;
        loop {
            if !RUNNING.load(Ordering::Relaxed) {
                if armed {
                    if let Some(t) = timer {
                        let _ = CancelWaitableTimer(t);
                    }
                    armed = false;
                }
                std::thread::park();
                continue;
            }
            match timer {
                Some(t) => {
                    if !armed {
                        let due: i64 = -160_000; // 16 ms, relative
                        let _ = SetWaitableTimer(t, &due, 16, None, None, false);
                        armed = true;
                    }
                    WaitForSingleObject(t, 100);
                }
                None => std::thread::sleep(Duration::from_millis(16)),
            }
            if RUNNING.load(Ordering::Relaxed) && !PENDING.swap(true, Ordering::Relaxed) {
                let h = MAIN_HWND.load(Ordering::Relaxed);
                if h != 0 {
                    let _ = PostMessageW(
                        Some(HWND(h as *mut c_void)),
                        WM_TICK,
                        WPARAM(0),
                        LPARAM(0),
                    );
                }
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Tray icon
// ---------------------------------------------------------------------------

/// Draws a small "equalizer" icon in memory.
unsafe fn make_icon() -> HICON {
    const S: i32 = 32;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: S,
            biHeight: -S,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut c_void = std::ptr::null_mut();
    let color = CreateDIBSection(None, &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
    let mask = CreateBitmap(S, S, 1, 1, None);
    let (Ok(color), false) = (color, bits.is_null()) else {
        return LoadIconW(None, IDI_APPLICATION).unwrap_or_default();
    };
    let px = std::slice::from_raw_parts_mut(bits as *mut u32, (S * S) as usize);
    px.fill(0);
    let heights = [12, 22, 28, 18, 25];
    let cols = [0xFF00E5FFu32, 0xFF35C8FF, 0xFF8F7BFF, 0xFFD34BE6, 0xFFFF2BD6];
    for (i, (&hgt, &c)) in heights.iter().zip(cols.iter()).enumerate() {
        let x0 = 2 + i as i32 * 6;
        for y in (S - 2 - hgt)..(S - 2) {
            for x in x0..x0 + 4 {
                px[(y * S + x) as usize] = c;
            }
        }
    }
    let info = ICONINFO {
        fIcon: TRUE,
        xHotspot: 0,
        yHotspot: 0,
        hbmMask: mask,
        hbmColor: color,
    };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

unsafe fn tray_data(hwnd: HWND, flags: NOTIFY_ICON_DATA_FLAGS) -> NOTIFYICONDATAW {
    let mut nid = NOTIFYICONDATAW {
        cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
        hWnd: hwnd,
        uID: TRAY_ID,
        uFlags: flags,
        uCallbackMessage: WM_TRAY,
        ..Default::default()
    };
    let tip: Vec<u16> = "AudioHUD".encode_utf16().collect();
    nid.szTip[..tip.len()].copy_from_slice(&tip);
    nid
}

thread_local! {
    static TRAY_ICON: std::cell::Cell<isize> = const { std::cell::Cell::new(0) };
}

unsafe fn add_tray(hwnd: HWND) {
    let mut icon = TRAY_ICON.with(|i| i.get());
    if icon == 0 {
        let h = make_icon();
        icon = h.0 as isize;
        TRAY_ICON.with(|i| i.set(icon));
    }
    let mut nid = tray_data(hwnd, NIF_MESSAGE | NIF_ICON | NIF_TIP);
    nid.hIcon = HICON(icon as *mut c_void);
    let _ = Shell_NotifyIconW(NIM_ADD, &nid);
}

unsafe fn remove_tray(hwnd: HWND) {
    let nid = tray_data(hwnd, NOTIFY_ICON_DATA_FLAGS(0));
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

unsafe fn tray_menu(hwnd: HWND) {
    let Ok(menu) = CreatePopupMenu() else {
        return;
    };
    let toggle = if is_enabled() { w!("Turn off") } else { w!("Turn on") };
    let _ = AppendMenuW(menu, MF_STRING, IDM_SETTINGS, w!("Settings..."));
    let _ = AppendMenuW(menu, MF_STRING, IDM_TOGGLE, toggle);
    let _ = AppendMenuW(menu, MF_STRING, IDM_RESTART, w!("Restart"));
    let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
    let _ = AppendMenuW(menu, MF_STRING, IDM_EXIT, w!("Exit"));

    let mut pt = POINT::default();
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd); // required so the menu closes when clicking elsewhere
    let cmd = TrackPopupMenu(
        menu,
        TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_BOTTOMALIGN,
        pt.x,
        pt.y,
        None,
        hwnd,
        None,
    );
    let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
    let _ = DestroyMenu(menu);

    match cmd.0 as usize {
        IDM_SETTINGS => ui::open(),
        IDM_TOGGLE => set_enabled(!is_enabled()),
        IDM_RESTART => restart(),
        IDM_EXIT => {
            settings::save();
            let _ = DestroyWindow(hwnd);
        }
        _ => {}
    }
}

// ---------------------------------------------------------------------------
// Main window (hidden; owns the tray icon and receives ticks)
// ---------------------------------------------------------------------------

unsafe extern "system" fn main_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TICK => {
            PENDING.store(false, Ordering::Relaxed);
            frame();
            LRESULT(0)
        }
        WM_TRAY => {
            match (lp.0 as u32) & 0xFFFF {
                WM_LBUTTONUP => ui::open(),
                WM_RBUTTONUP | WM_CONTEXTMENU => tray_menu(hwnd),
                _ => {}
            }
            LRESULT(0)
        }
        WM_DISPLAYCHANGE => {
            on_display_change();
            LRESULT(0)
        }
        WM_DESTROY => {
            remove_tray(hwnd);
            PostQuitMessage(0);
            LRESULT(0)
        }
        m if m == TASKBAR_CREATED.load(Ordering::Relaxed) && m != 0 => {
            add_tray(hwnd); // Explorer restarted
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        let _ = std::fs::write(settings::dir().join("crash.log"), format!("{info}"));
    }));

    unsafe {
        // Only one copy at a time.
        let _mutex = CreateMutexW(None, true, w!("Local\\AudioHudSingleInstance"));
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return;
        }

        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_SYSTEM_AWARE);
        settings::load();
        if settings::get().autostart {
            settings::apply_autostart(true); // keeps the path correct if the exe moved
        }

        overlay::register_class();
        ui::init();
        TASKBAR_CREATED.store(RegisterWindowMessageW(w!("TaskbarCreated")), Ordering::Relaxed);

        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let class = w!("AudioHudMain");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(main_proc),
            hInstance: hinst.into(),
            lpszClassName: class,
            ..Default::default()
        };
        RegisterClassW(&wc);
        let Ok(hwnd) = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            class,
            w!("AudioHUD"),
            WS_OVERLAPPED,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst.into()),
            None,
        ) else {
            return;
        };
        MAIN_HWND.store(hwnd.0 as isize, Ordering::Relaxed);

        add_tray(hwnd);
        let _ = TICKER.set(std::thread::spawn(ticker).thread().clone());
        set_enabled(true);

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            if ui::is_dialog_message(&mut msg) {
                continue;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        settings::save();
    }
}
