fn main() {
    println!("cargo:rerun-if-changed=native/sysguard.c");

    let target_os = std::env::var("CARGO_CFG_TARGET_OS").unwrap_or_default();
    if target_os != "macos" {
        return;
    }

    cc::Build::new()
        .file("native/sysguard.c")
        .flag("-mmacosx-version-min=12.3")
        .flag("-O2")
        .warnings(true)
        .compile("legend_sysguard");

    // IOKit reads the GPU accelerator's performance counters. CoreFoundation
    // owns the property dictionaries returned by those calls.
    println!("cargo:rustc-link-lib=framework=IOKit");
    println!("cargo:rustc-link-lib=framework=CoreFoundation");
}
