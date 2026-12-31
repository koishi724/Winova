use std::{env, fs, path::PathBuf};

/// Empty ZIP end-of-central-directory record (22 bytes) so `cargo check` / `cargo test`
/// succeed even before `packaging/build-release.py` packs `payload/payload.zip`.
const EMPTY_ZIP: &[u8] = b"PK\x05\x06\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0\0";

const UAC_MANIFEST: &str = r#"<assembly xmlns="urn:schemas-microsoft-com:asm.v1" manifestVersion="1.0">
  <assemblyIdentity version="1.0.0.0" processorArchitecture="*" name="Winova.Setup" type="win32"/>
  <description>Winova Shell Installer</description>
  <dependency>
    <dependentAssembly>
      <assemblyIdentity type="win32" name="Microsoft.Windows.Common-Controls" version="6.0.0.0" processorArchitecture="*" publicKeyToken="6595b64144ccf1df" language="*"/>
    </dependentAssembly>
  </dependency>
  <trustInfo xmlns="urn:schemas-microsoft-com:asm.v3">
    <security>
      <requestedPrivileges>
        <requestedExecutionLevel level="requireAdministrator" uiAccess="false"/>
      </requestedPrivileges>
    </security>
  </trustInfo>
  <compatibility xmlns="urn:schemas-microsoft-com:compatibility.v1">
    <application>
      <supportedOS Id="{8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a}"/>
    </application>
  </compatibility>
</assembly>"#;

fn main() {
    println!("cargo:rerun-if-changed=icons/icon.ico");
    println!("cargo:rerun-if-changed=payload/payload.zip");
    println!("cargo:rerun-if-changed=ui");
    println!("cargo:rerun-if-env-changed=WINOVA_INSTALLER_EMBED_UAC");

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR missing"));
    let dest = out_dir.join("payload.zip");
    let src = PathBuf::from("payload/payload.zip");
    if src.is_file() {
        fs::copy(&src, &dest).expect("failed to copy payload/payload.zip into OUT_DIR");
    } else {
        fs::write(&dest, EMPTY_ZIP).expect("failed to write empty fallback payload.zip");
    }

    let mut win_attrs = tauri_build::WindowsAttributes::new().window_icon_path("icons/icon.ico");
    if env::var("WINOVA_INSTALLER_EMBED_UAC").as_deref() == Ok("1") {
        win_attrs = win_attrs.app_manifest(UAC_MANIFEST);
    }

    let attributes = tauri_build::Attributes::new().windows_attributes(win_attrs);
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("failed to run tauri-build: {error}");
    }
}
