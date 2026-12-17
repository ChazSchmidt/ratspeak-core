fn main() {
    // The standalone terminal distribution has no GUI bundle to supply its
    // privacy usage descriptions. Embed them in the command-line host itself.
    println!("cargo::rerun-if-changed=resources/macos-cli-Info.plist");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        let plist = std::path::Path::new(
            &std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"),
        )
        .join("resources/macos-cli-Info.plist");
        for argument in ["-sectcreate", "__TEXT", "__info_plist"] {
            println!("cargo::rustc-link-arg-bin=ratspeakd=-Wl,{argument}");
        }
        println!(
            "cargo::rustc-link-arg-bin=ratspeakd=-Wl,{}",
            plist.display()
        );
    }
    // ratspeakd and ratspeakctl must run on PCs without the VC++ redistributable,
    // as Tauri's own binaries do; a no-op off MSVC.
    static_vcruntime::metabuild();
    // Test binaries got Common Controls v6 through Tauri's MockRuntime
    // (tauri-apps/tauri#13419). The host no longer links Tauri; drop this once
    // a Windows test run confirms no other dependency imports it.
    println!("cargo::rerun-if-changed=tests/windows-test-manifest.xml");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows")
        && std::env::var("CARGO_CFG_TARGET_ENV").as_deref() == Ok("msvc")
    {
        let manifest = std::path::Path::new(
            &std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"),
        )
        .join("tests/windows-test-manifest.xml");
        println!("cargo::rustc-link-arg-tests=/MANIFEST:EMBED");
        println!(
            "cargo::rustc-link-arg-tests=/MANIFESTINPUT:{}",
            manifest.display()
        );
    }
}
