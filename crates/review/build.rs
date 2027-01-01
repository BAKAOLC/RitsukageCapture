fn main() {
    println!("cargo:rerun-if-changed=reader.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("reader.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("ritsukage_review");
        for fw in [
            "AVFoundation",
            "AVFAudio",
            "Foundation",
            "CoreMedia",
            "CoreGraphics",
            "CoreVideo",
            "AudioToolbox",
        ] {
            println!("cargo:rustc-link-lib=framework={fw}");
        }
    }
}
