fn main() {
    println!("cargo:rerun-if-changed=print.m");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        cc::Build::new()
            .file("print.m")
            .flag("-fobjc-arc")
            .flag("-fblocks")
            .compile("ritsukage_document_print");
        println!("cargo:rustc-link-lib=framework=AppKit");
        println!("cargo:rustc-link-lib=framework=Foundation");
    }
}
