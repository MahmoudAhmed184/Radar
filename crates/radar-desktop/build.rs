fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    // Reserve an 8 MiB main-thread stack on Windows MSVC (matching macOS/Linux defaults instead
    // of Windows' 1 MiB default) so deep Rune layout trees never overflow the stack.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        println!("cargo:rustc-link-arg-bin=radar-desktop=/STACK:8388608");
    }
}
