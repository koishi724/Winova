fn main() {
    // The icon is embedded by the resource compiler, not by Cargo: without this
    // line a replaced `icons/icon.ico` keeps shipping the previous artwork.
    println!("cargo:rerun-if-changed=icons/icon.ico");

    let attributes = tauri_build::Attributes::new().windows_attributes(
        tauri_build::WindowsAttributes::new().window_icon_path("icons/icon.ico"),
    );
    if let Err(error) = tauri_build::try_build(attributes) {
        panic!("failed to run tauri-build: {error}");
    }
}
