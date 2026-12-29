fn main() {
    println!("cargo:rerun-if-changed=shim/LegendMac.m");
    println!("cargo:rerun-if-changed=shim/LegendMac.h");
    println!("cargo:rerun-if-changed=shim/LegendNative.swift");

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

    let swift = build_swift_native();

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
        "Carbon",
        "WebKit",
    ] {
        println!("cargo:rustc-link-lib=framework={framework}");
    }
    println!("cargo:rustc-link-lib=objc");

    // Swift's autolink records pull in the system Swift runtime libraries.
    // Add the OS and toolchain Swift library directories so the final link
    // resolves them, including libswiftCompatibility56 on older toolchains.
    println!("cargo:rustc-link-search=native=/usr/lib/swift");
    if let Some(swift_lib_dir) = swift.lib_dir {
        println!("cargo:rustc-link-search=native={}", swift_lib_dir.display());
    }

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

struct SwiftBuild {
    /// Directory that holds toolchain Swift compatibility libraries.
    lib_dir: Option<std::path::PathBuf>,
}

/// Compile `LegendNative.swift` into a static archive and tell Cargo to link
/// it. The module cache lives under the workspace target directory so the
/// first build warms the SDK's Swift interfaces and later builds stay fast.
fn build_swift_native() -> SwiftBuild {
    use std::path::PathBuf;
    use std::process::Command;

    let manifest_dir = PathBuf::from(
        std::env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR is set by Cargo"),
    );
    let out_dir = PathBuf::from(std::env::var("OUT_DIR").expect("OUT_DIR is set by Cargo"));
    let target = std::env::var("TARGET").unwrap_or_default();
    let swift_target = match target.as_str() {
        "x86_64-apple-darwin" => "x86_64-apple-macos12.3",
        "aarch64-apple-darwin" => "arm64-apple-macos12.3",
        other => panic!("unsupported macOS target for the Swift native layer: {other}"),
    };

    let swiftc = Command::new("xcrun")
        .args(["--find", "swiftc"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| path.trim().to_owned())
        .unwrap_or_else(|| "swiftc".to_owned());
    let sdk = Command::new("xcrun")
        .args(["--show-sdk-path"])
        .output()
        .ok()
        .filter(|output| output.status.success())
        .and_then(|output| String::from_utf8(output.stdout).ok())
        .map(|path| path.trim().to_owned())
        .expect("xcrun --show-sdk-path failed; install the Xcode Command Line Tools");

    let toolchain_usr = PathBuf::from(&swiftc)
        .parent()
        .and_then(|bin| bin.parent())
        .map(PathBuf::from);
    let lib_dir = toolchain_usr
        .map(|usr| usr.join("lib/swift/macosx"))
        .filter(|dir| dir.is_dir());

    let target_dir = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| manifest_dir.join("../../target"));
    let module_cache = target_dir.join("legend-swift-module-cache");
    std::fs::create_dir_all(&module_cache).expect("could not create Swift module cache directory");

    let object = out_dir.join("LegendNative.o");
    let status = Command::new(&swiftc)
        .args([
            "-emit-object",
            "-parse-as-library",
            "-O",
            "-target",
            swift_target,
            "-sdk",
            &sdk,
            "-module-name",
            "LegendNative",
            "-module-cache-path",
            &module_cache.to_string_lossy(),
            "-o",
            &object.to_string_lossy(),
            "shim/LegendNative.swift",
        ])
        .current_dir(&manifest_dir)
        .status()
        .unwrap_or_else(|error| panic!("could not run {swiftc}: {error}"));
    if !status.success() {
        panic!("swiftc failed to compile shim/LegendNative.swift");
    }

    let archive = out_dir.join("liblegend_native.a");
    let _ = std::fs::remove_file(&archive);
    let status = Command::new("/usr/bin/ar")
        .args(["rcs", &archive.to_string_lossy(), &object.to_string_lossy()])
        .status()
        .expect("could not run ar for the Swift native library");
    if !status.success() {
        panic!("ar failed to archive the Swift native library");
    }

    println!("cargo:rustc-link-search=native={}", out_dir.display());
    println!("cargo:rustc-link-lib=static=legend_native");

    SwiftBuild { lib_dir }
}
