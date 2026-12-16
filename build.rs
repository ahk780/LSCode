//! Puts LS Code's icon and name inside the Windows programs, so shortcuts, search, the taskbar and
//! the window's corner show them.

fn main() {
    println!("cargo:rerun-if-changed=packaging/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    if std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc") {
        // Match Linux/macOS default 8 MB main-thread stack on Windows (MSVC defaults to 1 MB).
        println!("cargo:rustc-link-arg-bin=lscode=/STACK:8388608");
    }
    let mut res = winresource::WindowsResource::new();
    res.set_icon("packaging/icon.ico");
    res.set("ProductName", "LS Code");
    res.set("FileDescription", "LS Code");
    res.set("CompanyName", "LessStrict");
    // Without the icon the programs still work, so a machine that cannot compile resources still builds.
    if let Err(e) = res.compile() {
        println!("cargo:warning=LS Code's icon could not be put into the program: {e}");
    }
}
