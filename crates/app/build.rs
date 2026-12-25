//! Gives the Windows program its icon and name.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    winresource::WindowsResource::new()
        .set_icon("assets/icon.ico")
        .set("ProductName", "Rust Studio")
        .set("FileDescription", "Rust Studio")
        .compile()
        .expect("the Windows icon could not be added");
}
