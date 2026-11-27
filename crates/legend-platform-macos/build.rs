fn main() {
    println!("cargo:rerun-if-changed=shim/LegendMac.m");
    println!("cargo:rerun-if-changed=shim/LegendMac.h");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    cc::Build::new()
        .file("shim/LegendMac.m")
        .flag("-fobjc-arc")
        .flag("-fobjc-exceptions")
        .flag("-fblocks")
        .flag("-mmacosx-version-min=12.3")
        .flag("-Wno-deprecated-declarations")
        .flag("-Wno-unused-parameter")
        .compile("legend_mac");

    for framework in [
        "Foundation",
        "AppKit",
        "CoreFoundation",
        "CoreGraphics",
        "CoreMedia",
        "CoreVideo",
        "CoreAudio",
        "AudioToolbox",
        "AVFoundation",
        "VideoToolbox",
        "ScreenCaptureKit",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=objc");

    // Clang lowers @available checks in the shim to calls to
    // ___isPlatformVersionAtLeast. Rust's final link does not pull in
    // compiler-rt, so link the macOS builtins archive that provides it.
    let resource_dir = std::process::Command::new("clang")
        .arg("--print-resource-dir")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| path.trim().to_owned())
        .expect("clang --print-resource-dir failed");
    let builtins_dir = std::path::PathBuf::from(resource_dir).join("lib/darwin");
    if !builtins_dir.join("libclang_rt.osx.a").exists() {
        panic!(
            "libclang_rt.osx.a not found under {}; install the Xcode Command Line Tools",
            builtins_dir.display()
        );
    }

    println!("cargo:rustc-link-search=native={}", builtins_dir.display());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}
