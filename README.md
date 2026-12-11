# AudioHUD

Transparent, click-through, always-on-top audio visualizer (bars on opposite screen edges).

## Build (Windows 10/11)
1. Install Rust (rustup) + Visual Studio "Desktop development with C++" workload.
2. In this folder, run:  `cargo build --release`
3. Your app: `target\release\audiohud.exe`  (standalone, copy it anywhere)

## Use
- Left-click the tray icon: settings. Left-click: Settings / Turn off-on / Restart / Exit.
- Numbers in the settings window are text boxes: type a value, then press Enter, Tab or click
  elsewhere to apply it (Esc undoes what you typed). Out-of-range values are clamped.
- **Frequency range**: the bars are spread across `min`-`max` Hz (default 40-16000); sound outside
  that range does not move the bars.
- **Loudness threshold**: tick "Only react to sound above the loudness threshold" and set the level in dB
  (0 = full scale, -90 = almost silent, default -50). Each bar only reacts while its own frequency band is
  louder than the threshold. The threshold is independent of *Sensitivity*; if nothing moves,
  lower it (e.g. -60); if everything moves, raise it (e.g. -35).
- **Glow**: Whole Egde glow, Separate bar glow, Off (Default is off), strength and size can be adjusted individually.
  2 Extra Options: Glow pulses with the sound, Custom separate color for glow.
- Settings are saved to `%APPDATA%\AudioHUD\config.ini`.
- If it ever crashes, details go to `%APPDATA%\AudioHUD\crash.log`.

If the build complains about the manifest, delete `build.rs` and the
`[build-dependencies]` section of Cargo.toml (only the look of the settings window changes).

