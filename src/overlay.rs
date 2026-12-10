//! The transparent, click-through, always-on-top bar windows.
//!
//! One small layered window per screen edge (not one full-screen window), so
//! the per-frame bitmap upload stays tiny.

use std::ffi::c_void;

use windows::core::*;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::settings::{ColorMode, Settings};

const CLASS: PCWSTR = w!("AudioHudOverlay");

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // Belt and braces: never take mouse input.
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn register_class() {
    unsafe {
        let hinst = GetModuleHandleW(None).unwrap_or_default();
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: hinst.into(),
            lpszClassName: CLASS,
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
}

/// What changes require rebuilding the windows (as opposed to just redrawing).
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    vertical: bool,
    sides: u8,
    max_len_pct: u32,
}

impl Layout {
    pub fn of(st: &Settings) -> Layout {
        Layout {
            vertical: st.vertical,
            sides: st.sides,
            max_len_pct: st.max_len_pct,
        }
    }
}

struct Win {
    hwnd: HWND,
    dc: HDC,
    bmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut u32,
    w: i32,
    h: i32,
    /// false = left/top edge, true = right/bottom edge
    second: bool,
}

impl Win {
    unsafe fn create(x: i32, y: i32, w: i32, h: i32, second: bool) -> Option<Win> {
        let hinst = GetModuleHandleW(None).ok()?;
        let hwnd = CreateWindowExW(
            WS_EX_LAYERED
                | WS_EX_TRANSPARENT
                | WS_EX_TOPMOST
                | WS_EX_TOOLWINDOW
                | WS_EX_NOACTIVATE,
            CLASS,
            w!("AudioHUD overlay"),
            WS_POPUP,
            x,
            y,
            w,
            h,
            None,
            None,
            Some(hinst.into()),
            None,
        )
        .ok()?;

        let screen = GetDC(None);
        let dc = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut c_void = std::ptr::null_mut();
        let bmp = CreateDIBSection(Some(dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0);
        ReleaseDC(None, screen);
        let Ok(bmp) = bmp else {
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(hwnd);
            return None;
        };
        if bits.is_null() {
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(dc);
            let _ = DestroyWindow(hwnd);
            return None;
        }
        let old = SelectObject(dc, bmp.into());
        let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
        Some(Win {
            hwnd,
            dc,
            bmp,
            old,
            bits: bits as *mut u32,
            w,
            h,
            second,
        })
    }

    fn pixels(&mut self) -> &mut [u32] {
        unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h) as usize) }
    }

    fn present(&self, alpha: u8) {
        unsafe {
            let size = SIZE {
                cx: self.w,
                cy: self.h,
            };
            let src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: alpha,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let _ = UpdateLayeredWindow(
                self.hwnd,
                None,
                None,
                Some(&size),
                Some(self.dc),
                Some(&src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
        }
    }
}

impl Drop for Win {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
            SelectObject(self.dc, self.old);
            let _ = DeleteObject(self.bmp.into());
            let _ = DeleteDC(self.dc);
        }
    }
}

pub struct Overlays {
    wins: Vec<Win>,
    pub layout: Layout,
    max_len_px: i32,
    colors: Vec<u32>,
    blank: bool,
}

impl Overlays {
    pub fn new(st: &Settings) -> Option<Overlays> {
        unsafe {
            let sw = GetSystemMetrics(SM_CXSCREEN);
            let sh = GetSystemMetrics(SM_CYSCREEN);
            let screen_dim = if st.vertical { sw } else { sh };
            let len = ((screen_dim as f32 * st.max_len_pct as f32 / 100.0).round() as i32).max(1);
            let (w, h) = if st.vertical { (len, sh) } else { (sw, len) };

            let mut wins = Vec::new();
            if st.sides != 2 {
                wins.push(Win::create(0, 0, w, h, false)?);
            }
            if st.sides != 1 {
                let (x, y) = if st.vertical { (sw - len, 0) } else { (0, sh - len) };
                wins.push(Win::create(x, y, w, h, true)?);
            }
            Some(Overlays {
                wins,
                layout: Layout::of(st),
                max_len_px: len,
                colors: Vec::new(),
                blank: false,
            })
        }
    }

    /// Re-assert "topmost" (the taskbar and other topmost windows can steal it).
    pub fn raise(&self) {
        for w in &self.wins {
            unsafe {
                let _ = SetWindowPos(
                    w.hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                );
            }
        }
    }

    pub fn render(&mut self, vals: &[f32], st: &Settings, phase: f32) {
        let n = vals.len();
        if n == 0 {
            return;
        }
        let peak = vals.iter().cloned().fold(0.0f32, f32::max);
        let blank_now = peak * (self.max_len_px as f32) < 0.5;
        if blank_now && self.blank {
            return; // nothing to draw and the windows are already empty
        }
        self.blank = blank_now;

        bar_colors(st, n, phase, &mut self.colors);
        let alpha = (st.opacity as f32 * 255.0 / 100.0).round().clamp(0.0, 255.0) as u8;
        let max_len = self.max_len_px;
        for win in &mut self.wins {
            draw(win, vals, &self.colors, st, max_len);
            win.present(alpha);
        }
    }
}

fn draw(win: &mut Win, vals: &[f32], colors: &[u32], st: &Settings, max_len: i32) {
    let (w, h, second) = (win.w, win.h, win.second);
    let px = win.pixels();
    px.fill(0);

    let n = vals.len();
    let (along, across) = if st.vertical { (h, w) } else { (w, h) };
    let slot = along as f32 / n as f32;
    let gap = slot * st.gap_pct as f32 / 100.0;
    // With both sides active the second side is INVERTED (not mirrored): its
    // frequency order runs the opposite way along the edge, so e.g. the bass
    // is at the bottom-left and the top-right.
    let invert = second && st.sides == 0;

    for j in 0..n {
        let len = ((vals[j] * max_len as f32).round() as i32).min(across);
        if len <= 0 {
            continue;
        }
        // Position along the edge. Vertical: low frequencies at the bottom.
        let mut p = if st.vertical != st.reverse { n - 1 - j } else { j };
        if invert {
            p = n - 1 - p;
        }
        let a0 = (p as f32 * slot + gap * 0.5).round() as i32;
        let mut a1 = ((p + 1) as f32 * slot - gap * 0.5).round() as i32;
        if a1 <= a0 {
            a1 = a0 + 1;
        }
        let (c0, c1) = if second { (across - len, across) } else { (0, len) };
        let (x0, x1, y0, y1) = if st.vertical {
            (c0, c1, a0, a1)
        } else {
            (a0, a1, c0, c1)
        };
        let (x0, x1) = (x0.clamp(0, w), x1.clamp(0, w));
        let (y0, y1) = (y0.clamp(0, h), y1.clamp(0, h));
        let color = colors[j];
        for y in y0..y1 {
            let row = (y * w) as usize;
            px[row + x0 as usize..row + x1 as usize].fill(color);
        }
    }
}

// ---------------------------------------------------------------------------
// Colors
// ---------------------------------------------------------------------------

fn lerp_rgb(a: u32, b: u32, t: f32) -> u32 {
    let ch = |shift: u32| {
        let ca = ((a >> shift) & 0xFF) as f32;
        let cb = ((b >> shift) & 0xFF) as f32;
        ((ca + (cb - ca) * t).round() as u32).min(255) << shift
    };
    ch(16) | ch(8) | ch(0)
}

fn hsv(h: f32, s: f32, v: f32) -> u32 {
    let h = h.rem_euclid(1.0) * 6.0;
    let i = h.floor();
    let f = h - i;
    let (p, q, t) = (v * (1.0 - s), v * (1.0 - s * f), v * (1.0 - s * (1.0 - f)));
    let (r, g, b) = match i as i32 {
        0 => (v, t, p),
        1 => (q, v, p),
        2 => (p, v, t),
        3 => (p, q, v),
        4 => (t, p, v),
        _ => (v, p, q),
    };
    let to = |x: f32| (x * 255.0).round() as u32;
    (to(r) << 16) | (to(g) << 8) | to(b)
}

/// Fills `out` with one opaque ARGB color per bar (index 0 = lowest frequency).
fn bar_colors(st: &Settings, n: usize, phase: f32, out: &mut Vec<u32>) {
    out.clear();
    let count = st.color_count.clamp(2, 6) as usize;
    for j in 0..n {
        let rgb = match st.color_mode {
            ColorMode::Gradient => {
                let t = if n > 1 { j as f32 / (n - 1) as f32 } else { 0.0 };
                let pos = t * (count - 1) as f32;
                let i = (pos.floor() as usize).min(count - 2);
                lerp_rgb(st.colors[i], st.colors[i + 1], pos - i as f32)
            }
            ColorMode::RgbFlow => hsv(j as f32 / n as f32 + phase, 1.0, 1.0),
            ColorMode::Palette => st.colors[j % count],
        };
        out.push(0xFF00_0000 | rgb);
    }
}
