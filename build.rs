/// The version shown in the file's properties, from Cargo.toml.
fn version_rc(version: &str) -> String {
    let numbers = version.split(['-', '+']).next().unwrap_or("").replace('.', ",");
    format!(
        r#"1 VERSIONINFO
FILEVERSION {numbers},0
PRODUCTVERSION {numbers},0
BEGIN
  BLOCK "StringFileInfo"
  BEGIN
    BLOCK "040904B0"
    BEGIN
      VALUE "FileDescription", "bashtab"
      VALUE "FileVersion", "{version}"
      VALUE "ProductName", "bashtab"
      VALUE "ProductVersion", "{version}"
      VALUE "OriginalFilename", "bashtab.exe"
    END
  END
  BLOCK "VarFileInfo"
  BEGIN
    VALUE "Translation", 0x409, 1200
  END
END
"#
    )
}

fn main() {
    let out = std::env::var("OUT_DIR").unwrap();
    let version = std::env::var("CARGO_PKG_VERSION").unwrap();
    std::fs::write(std::path::Path::new(&out).join("version.rc"), version_rc(&version)).unwrap();
    println!("cargo:rerun-if-env-changed=CARGO_PKG_VERSION");
    println!("cargo:rerun-if-changed=res/bashtab.rc");
    println!("cargo:rerun-if-changed=icon.ico");
    println!("cargo:rerun-if-changed=res/bashtab.manifest");
    println!("cargo:rerun-if-changed=fast-rc.sh");
    println!("cargo:rerun-if-changed=ssh-tab.sh");
    embed_resource::compile("res/bashtab.rc", embed_resource::ParamsIncludeDirs([&out]))
        .manifest_optional()
        .unwrap();
}
