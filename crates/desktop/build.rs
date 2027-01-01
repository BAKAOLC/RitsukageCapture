fn main() {
    println!("cargo:rerun-if-changed=window.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("window.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("ritsukage_window");
        for framework in [
            "AppKit",
            "ApplicationServices",
            "ScreenCaptureKit",
            "CoreGraphics",
            "CoreMedia",
            "CoreVideo",
            "Foundation",
        ] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
