// Embeds a Windows manifest: modern (themed) controls + system DPI awareness.
// If this ever causes a build problem, you can delete this file and the
// [build-dependencies] section in Cargo.toml - the app still works,
// the settings window just looks old-style.
use embed_manifest::manifest::DpiAwareness;
use embed_manifest::{embed_manifest, new_manifest};

fn main() {
    if std::env::var_os("CARGO_CFG_WINDOWS").is_some() {
        embed_manifest(new_manifest("AudioHUD").dpi_awareness(DpiAwareness::System))
            .expect("unable to embed manifest file");
    }
    println!("cargo:rerun-if-changed=build.rs");
}
