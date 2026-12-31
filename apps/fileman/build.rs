fn main() {
    println!("cargo:rerun-if-changed=../../assets/brand/winova-fileman.ico");
    let mut resources = winresource::WindowsResource::new();
    resources.set_icon("../../assets/brand/winova-fileman.ico");
    resources.set("ProductName", "Winova");
    resources.set("FileDescription", "Winova Fileman");
    if let Err(error) = resources.compile() {
        println!("cargo:warning=failed to embed fileman icon: {error}");
    }
}
