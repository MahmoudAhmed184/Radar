use std::path::Path;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_OS");
    println!("cargo:rerun-if-env-changed=CARGO_CFG_TARGET_ENV");

    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    // Reserve an 8 MiB main-thread stack on Windows MSVC (matching macOS/Linux defaults instead
    // of Windows' 1 MiB default) so deep Rune layout trees never overflow the stack.
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        println!("cargo:rustc-link-arg-bin=radar-desktop=/STACK:8388608");
    }

    let icon = Path::new("../../deploy/desktop/dev.radar.desktop.ico");
    let manifest = Path::new("../../deploy/windows/radar-desktop.exe.manifest");
    let version = env!("CARGO_PKG_VERSION");

    let resources = rune_update::win_install::resources::Resources::new(
        icon,
        manifest,
        "radar-desktop.exe",
        version,
    )
    .names(
        "Radar: Freelance Job Monitor",
        "Radar",
        "Mahmoud Ahmed",
    );

    if let Err(err) = rune_update::win_install::resources::embed(&resources) {
        panic!("failed to embed Windows executable resources: {err}");
    }
}
