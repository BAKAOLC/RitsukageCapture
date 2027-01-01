pub fn release_version() -> String {
    println!("cargo:rerun-if-changed=../../Cargo.toml");
    let workspace: toml::Table = toml::from_str(include_str!("../Cargo.toml")).unwrap();
    let version = workspace["workspace"]["metadata"]["release"]["version"]
        .as_str()
        .unwrap();
    let (numeric, suffix) = version.split_at(version.find('-').unwrap_or(version.len()));
    let (cargo, revision) = numeric.rsplit_once('.').expect("missing version revision");
    revision.parse::<u16>().expect("invalid version revision");
    assert_eq!(format!("{cargo}{suffix}"), env!("CARGO_PKG_VERSION"));
    version.to_owned()
}
