fn main() {
    println!("cargo:rerun-if-changed=rg_error.h");
    println!("cargo:rerun-if-changed=native_writer.m");
    println!("cargo:rerun-if-changed=native_audio.m");
    if std::env::var_os("CARGO_CFG_TARGET_OS").as_deref() == Some(std::ffi::OsStr::new("macos")) {
        cc::Build::new()
            .file("native_writer.m")
            .file("native_audio.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .include(".")
            .compile("ritsukage_macos_writer");
        println!("cargo:rustc-link-lib=framework=AVFoundation");
        println!("cargo:rustc-link-lib=framework=AVFAudio");
        println!("cargo:rustc-link-lib=framework=CoreMedia");
        println!("cargo:rustc-link-lib=framework=CoreVideo");
        println!("cargo:rustc-link-lib=framework=AudioToolbox");
        println!("cargo:rustc-link-lib=framework=ScreenCaptureKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
        println!("cargo:rustc-link-lib=framework=Accelerate");
        println!("cargo:rustc-link-lib=framework=VideoToolbox");
    }
}
