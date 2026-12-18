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
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        windows_version_info("ratspeakd", "Ratspeak Core Host");
        windows_version_info("ratspeakctl", "Ratspeak Core Control");
    }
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

/// Names the binary in Task Manager, firewall prompts and its file properties.
fn windows_version_info(bin: &str, description: &str) {
    let version = env!("CARGO_PKG_VERSION");
    let numeric = [
        env!("CARGO_PKG_VERSION_MAJOR"),
        env!("CARGO_PKG_VERSION_MINOR"),
        env!("CARGO_PKG_VERSION_PATCH"),
        "0",
    ]
    .join(",");
    let rc = format!(
        r#"#pragma code_page(65001)
1 VERSIONINFO
FILEVERSION {numeric}
PRODUCTVERSION {numeric}
FILEFLAGSMASK 0x3F
FILEFLAGS 0x0
FILEOS 0x40004
FILETYPE 0x1
FILESUBTYPE 0x0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "CompanyName", "Ratspeak LLC"
      VALUE "FileDescription", "{description}"
      VALUE "FileVersion", "{version}"
      VALUE "InternalName", "{bin}"
      VALUE "LegalCopyright", "Copyright © 2026 Ratspeak LLC"
      VALUE "OriginalFilename", "{bin}.exe"
      VALUE "ProductName", "Ratspeak Core"
      VALUE "ProductVersion", "{version}"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    );
    let path = std::path::Path::new(&std::env::var_os("OUT_DIR").expect("OUT_DIR"))
        .join(format!("{bin}-version.rc"));
    std::fs::write(&path, rc).expect("write the version resource");
    embed_resource::compile_for(&path, [bin], embed_resource::NONE)
        .manifest_required()
        .expect("compile the version resource");
}
