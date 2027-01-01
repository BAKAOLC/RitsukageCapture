fn main() {
    println!("cargo:rerun-if-changed=camera.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("camera.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("ritsukage_camera_av");
        for framework in ["AVFoundation", "Foundation", "CoreMedia", "CoreVideo"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    }
}
