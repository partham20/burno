// The IOKit glue is C against Apple's own headers (SCSITaskLib.h), so the COM-style vtables are
// never hand-copied into Rust. Built only when the target is macOS.
fn main() {
    println!("cargo:rerun-if-changed=src/iokit.c");
    println!("cargo:rerun-if-env-changed=BURNO_CHECK_ONLY");
    // BURNO_CHECK_ONLY=1: type-check the Rust side from another OS (no Apple SDK, nothing links).
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") || std::env::var_os("BURNO_CHECK_ONLY").is_some()
    {
        return;
    }
    cc::Build::new().file("src/iokit.c").warnings(true).extra_warnings(true).compile("burno_iokit");
    for f in ["IOKit", "CoreFoundation"] {
        println!("cargo:rustc-link-lib=framework={f}");
    }
}
