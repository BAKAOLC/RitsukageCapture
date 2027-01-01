#[path = "../../build/version.rs"]
mod version;

fn main() {
    println!(
        "cargo:rustc-env=RITSUKAGE_VERSION={}",
        version::release_version()
    );
}
