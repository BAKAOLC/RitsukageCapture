use std::{env, fs, path::PathBuf};

#[path = "../../build/version.rs"]
mod version;

fn main() {
    let version = version::release_version();
    let numeric = version.split('-').next().unwrap();
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    match env::var("CARGO_CFG_TARGET_OS").as_deref() {
        Ok("macos") => {
            // Rust links with -nodefaultlibs. Clang's @available checks need compiler-rt.
            let clang = std::process::Command::new("xcrun")
                .args(["--sdk", "macosx", "clang", "-print-resource-dir"])
                .output()
                .expect("Cannot locate Clang for macOS");
            assert!(
                clang.status.success(),
                "Cannot locate the Clang resource directory"
            );
            let resources = String::from_utf8(clang.stdout).unwrap();
            println!(
                "cargo:rustc-link-arg={}/lib/darwin/libclang_rt.osx.a",
                resources.trim()
            );
            println!("cargo:rerun-if-changed=Info.plist");
            let plist = include_str!("Info.plist")
                .replace("@SHORT_VERSION@", numeric.rsplit_once('.').unwrap().0)
                .replace("@NUMERIC_VERSION@", numeric);
            let file = out.join("Info.plist");
            fs::write(&file, plist).unwrap();
            println!(
                "cargo:rustc-link-arg=-Wl,-sectcreate,__TEXT,__info_plist,{}",
                file.display()
            );
        }
        Ok("windows") => {
            println!("cargo:rerun-if-changed=icon.rc");
            println!("cargo:rerun-if-changed=Icon.ico");
            let defines = [
                format!("APP_VERSION={}", numeric.replace('.', ",")),
                format!("APP_FILE_VERSION=\"{numeric}\""),
                format!("APP_PRODUCT_VERSION=\"{version}\""),
                format!("APP_FLAGS={}", if numeric == version { 0 } else { 2 }),
            ];
            embed_resource::compile("icon.rc", defines)
                .manifest_required()
                .unwrap();
        }
        _ => {}
    }
}
