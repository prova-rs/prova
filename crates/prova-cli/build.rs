#![allow(clippy::disallowed_macros, reason = "a build script talks to Cargo on stdout; it prints no secrets")]
fn main() {
    configure_windows();
}

fn configure_windows() {
    static MANIFEST: &str = "../../pkg/windows/Manifest.xml";

    let Ok(target_os) = std::env::var("CARGO_CFG_TARGET_OS") else {
        return;
    };
    let Ok(target_env) = std::env::var("CARGO_CFG_TARGET_ENV") else {
        return;
    };

    if !(target_os == "windows" && target_env == "msvc") {
        return;
    }

    let Ok(mut manifest) = std::env::current_dir() else {
        return;
    };
    manifest.push(MANIFEST);
    let Some(manifest) = manifest.to_str() else {
        return;
    };

    println!("cargo:rerun-if-changed={}", MANIFEST);
    // Embed the Windows application manifest: UTF-8 code page + long-path awareness.
    println!("cargo:rustc-link-arg-bin=prova=/MANIFEST:EMBED");
    println!("cargo:rustc-link-arg-bin=prova=/MANIFESTINPUT:{manifest}");
}
