//! Settings: shared state + simple key=value config file in %APPDATA%\AudioHUD.

use std::path::PathBuf;
use std::sync::Mutex;

/// Frequency range limits (Hz) for the adjustable reaction range.
pub const FREQ_LOW: u32 = 20;
pub const FREQ_HIGH: u32 = 20000;
/// The upper frequency must always be at least this far above the lower one.
pub const FREQ_SPAN: u32 = 50;
/// Lowest loudness threshold (dB relative to full scale).
pub const GATE_DB_MIN: i32 = -90;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ColorMode {
    /// Smooth gradient across the bars through 2-6 colors.
    Gradient,
    /// Rainbow that flows along the bars.
    RgbFlow,
    /// Bar 1 = color 1, bar 2 = color 2, ... then repeats (c1, c2, c1, c2 / c1, c2, c3 ...).
    Palette,
    /// Each bar takes a random color from the set, re-picked when it drops.
    Random,
}

#[derive(Clone, Copy, Debug)]
pub struct Settings {
    /// true = bars on the left/right edges, false = top/bottom edges.
    pub vertical: bool,
    /// 0 = both sides (inverted: the second side runs low->high in the opposite
    /// direction), 1 = left/top only, 2 = right/bottom only.
    pub sides: u8,
    pub reverse: bool,
    pub bars: u32,
    /// Max bar length as % of the screen (0..=50).
    pub max_len_pct: u32,
    pub gap_pct: u32,
    pub opacity: u32,
    pub sensitivity: u32,
    /// How slowly bars fall (milliseconds). Rises are always fast.
    pub smoothing_ms: u32,
    /// Frequency range (Hz) the bars react to. All bars are spread across it;
    /// sound outside of it is ignored.
    pub freq_min: u32,
    pub freq_max: u32,
    /// Loudness threshold mode: a bar only reacts while its frequency band is
    /// louder than `gate_db`.
    pub gate: bool,
    /// Threshold in dB relative to full scale (0 = loudest, negative = quieter).
    pub gate_db: i32,
    pub mic: bool,
    pub color_mode: ColorMode,
    /// 0xRRGGBB
    /// Index 6 is the custom glow color.
    pub colors: [u32; 7],
    /// 0 = off, 1 = around each bar, 2 = whole edge
    pub glow_mode: u8,
    pub glow_size: u32,
    pub glow_strength: u32,
    pub glow_pulse: bool,
    pub glow_own: bool,
    pub repick_pct: u32,
    pub color_count: u32,
    pub rgb_speed: u32,
    pub autostart: bool,
}

impl Settings {
    pub const DEFAULT: Settings = Settings {
        vertical: true,
        sides: 0,
        reverse: false,
        bars: 20,
        max_len_pct: 15,
        gap_pct: 30,
        opacity: 85,
        sensitivity: 50,
        smoothing_ms: 140,
        freq_min: 40,
        freq_max: 16000,
        gate: false,
        gate_db: -50,
        mic: true,
        color_mode: ColorMode::Gradient,
        colors: [0x00E5FF, 0xFF2BD6, 0xFFD400, 0x7CFF4D, 0xFF5A36, 0x6A5CFF, 0x00E5FF],
        glow_mode: 0,
        glow_size: 30,
        glow_strength: 30,
        glow_pulse: true,
        glow_own: false,
        repick_pct: 5,
        color_count: 2,
        rgb_speed: 25,
        autostart: false,
    };

    fn clamp(&mut self) {
        self.sides = self.sides.min(2);
        self.bars = self.bars.clamp(1, 200);
        self.max_len_pct = self.max_len_pct.min(50);
        self.gap_pct = self.gap_pct.min(80);
        self.opacity = self.opacity.clamp(5, 100);
        self.sensitivity = self.sensitivity.min(100);
        self.smoothing_ms = self.smoothing_ms.clamp(10, 1000);
        self.freq_min = self.freq_min.clamp(FREQ_LOW, FREQ_HIGH - FREQ_SPAN);
        self.freq_max = self.freq_max.clamp(self.freq_min + FREQ_SPAN, FREQ_HIGH);
        self.gate_db = self.gate_db.clamp(GATE_DB_MIN, 0);
        self.color_count = self.color_count.clamp(2, 6);
        self.rgb_speed = self.rgb_speed.clamp(1, 100);
        self.glow_mode = self.glow_mode.min(2);
        self.glow_size = self.glow_size.clamp(4, 100);
        self.glow_strength = self.glow_strength.clamp(1, 100);
        self.repick_pct = self.repick_pct.min(50);
        for c in self.colors.iter_mut() {
            *c &= 0xFF_FFFF;
        }
    }
}

static SETTINGS: Mutex<Settings> = Mutex::new(Settings::DEFAULT);

pub fn get() -> Settings {
    *SETTINGS.lock().unwrap_or_else(|e| e.into_inner())
}

pub fn update<F: FnOnce(&mut Settings)>(f: F) {
    let mut g = SETTINGS.lock().unwrap_or_else(|e| e.into_inner());
    f(&mut g);
    g.clamp();
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let d = base.join("AudioHUD");
    let _ = std::fs::create_dir_all(&d);
    d
}

fn path() -> PathBuf {
    dir().join("config.ini")
}

pub fn save() {
    let s = get();
    let mode = match s.color_mode {
        ColorMode::Gradient => "gradient",
        ColorMode::RgbFlow => "rgb",
        ColorMode::Palette => "palette",
        ColorMode::Random => "random",
    };
    let colors: Vec<String> = s.colors.iter().map(|c| format!("{:06X}", c)).collect();
    let text = format!(
        "vertical={}\nsides={}\nreverse={}\nbars={}\nmax_len_pct={}\ngap_pct={}\nopacity={}\nsensitivity={}\nsmoothing_ms={}\nfreq_min={}\nfreq_max={}\ngate={}\ngate_db={}\nmic={}\ncolor_mode={}\ncolors={}\ncolor_count={}\nrgb_speed={}\nautostart={}\n",
        s.vertical, s.sides, s.reverse, s.bars, s.max_len_pct, s.gap_pct, s.opacity,
        s.sensitivity, s.smoothing_ms, s.freq_min, s.freq_max, s.gate, s.gate_db, s.mic, mode, colors.join(","), s.color_count,
        s.rgb_speed, s.autostart
    );
    let glow = format!(
        "glow_mode={}\nglow_size={}\nglow_strength={}\nglow_pulse={}\nglow_own={}\nrepick_pct={}\n",
        s.glow_mode, s.glow_size, s.glow_strength, s.glow_pulse, s.glow_own, s.repick_pct
    );
    let _ = std::fs::write(path(), text + &glow);
}

pub fn load() {
    let Ok(text) = std::fs::read_to_string(path()) else {
        return;
    };
    update(|s| {
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let (k, v) = (k.trim(), v.trim());
            let num = v.parse::<u32>().ok();
            let snum = v.parse::<i32>().ok();
            let flag = v.parse::<bool>().ok();
            match k {
                "vertical" => flag.map(|b| s.vertical = b).unwrap_or(()),
                "sides" => num.map(|n| s.sides = n.min(2) as u8).unwrap_or(()),
                "reverse" => flag.map(|b| s.reverse = b).unwrap_or(()),
                "bars" => num.map(|n| s.bars = n).unwrap_or(()),
                "max_len_pct" => num.map(|n| s.max_len_pct = n).unwrap_or(()),
                "gap_pct" => num.map(|n| s.gap_pct = n).unwrap_or(()),
                "opacity" => num.map(|n| s.opacity = n).unwrap_or(()),
                "sensitivity" => num.map(|n| s.sensitivity = n).unwrap_or(()),
                "smoothing_ms" => num.map(|n| s.smoothing_ms = n).unwrap_or(()),
                "freq_min" => num.map(|n| s.freq_min = n).unwrap_or(()),
                "freq_max" => num.map(|n| s.freq_max = n).unwrap_or(()),
                "gate" => flag.map(|b| s.gate = b).unwrap_or(()),
                "gate_db" => snum.map(|n| s.gate_db = n).unwrap_or(()),
                "mic" => flag.map(|b| s.mic = b).unwrap_or(()),
                "color_mode" => {
                    s.color_mode = match v {
                        "rgb" => ColorMode::RgbFlow,
                        "palette" => ColorMode::Palette,
                        "random" => ColorMode::Random,
                        _ => ColorMode::Gradient,
                    }
                }
                "colors" => {
                    for (i, part) in v.split(',').enumerate().take(7) {
                        if let Ok(c) = u32::from_str_radix(part.trim(), 16) {
                            s.colors[i] = c;
                        }
                    }
                }
                "color_count" => num.map(|n| s.color_count = n).unwrap_or(()),
                "rgb_speed" => num.map(|n| s.rgb_speed = n).unwrap_or(()),
                "autostart" => flag.map(|b| s.autostart = b).unwrap_or(()),
                "glow_mode" => num.map(|n| s.glow_mode = n.min(2) as u8).unwrap_or(()),
                "glow_size" => num.map(|n| s.glow_size = n).unwrap_or(()),
                "glow_strength" => num.map(|n| s.glow_strength = n).unwrap_or(()),
                "glow_pulse" => flag.map(|b| s.glow_pulse = b).unwrap_or(()),
                "glow_own" => flag.map(|b| s.glow_own = b).unwrap_or(()),
                "repick_pct" => num.map(|n| s.repick_pct = n).unwrap_or(()),
                _ => {}
            }
        }
    });
}

/// Adds/removes the HKCU "Run" entry so the app starts with Windows.
pub fn apply_autostart(on: bool) {
    use std::os::windows::process::CommandExt;
    use std::process::Command;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    const KEY: &str = r"HKCU\Software\Microsoft\Windows\CurrentVersion\Run";
    let mut cmd = Command::new("reg");
    if on {
        let Ok(exe) = std::env::current_exe() else {
            return;
        };
        cmd.args(["add", KEY, "/v", "AudioHUD", "/t", "REG_SZ", "/d"])
            .arg(format!("\"{}\"", exe.display()))
            .arg("/f");
    } else {
        cmd.args(["delete", KEY, "/v", "AudioHUD", "/f"]);
    }
    let _ = cmd.creation_flags(CREATE_NO_WINDOW).status();
}
