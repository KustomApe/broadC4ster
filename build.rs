// Embeds an Info.plist into the binary so macOS shows the right privacy
// descriptions (camera, microphone, screen recording) for a bare executable,
// as installed by the Homebrew formula. The app bundle (scripts/bundle.sh)
// fills in the same template.
fn main() {
    let template = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("packaging/Info.plist");
    println!("cargo:rerun-if-changed={}", template.display());
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos") {
        return;
    }
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    let plist = std::fs::read_to_string(&template)
        .expect("packaging/Info.plist")
        .replace("@version@", &version)
        .replace("@build@", "1");
    let out = std::path::Path::new(&std::env::var("OUT_DIR").unwrap()).join("Info.plist");
    std::fs::write(&out, plist).unwrap();
    println!("cargo:rustc-link-arg-bins=-Wl,-sectcreate,__TEXT,__info_plist,{}", out.display());
}
