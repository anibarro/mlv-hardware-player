//! Gives the Windows program its icon and version.

fn main() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    if std::env::var("CARGO_CFG_WINDOWS").is_ok() && std::env::var("CARGO_FEATURE_PLAYER").is_ok() {
        let mut r = winresource::WindowsResource::new();
        r.set_icon("assets/icon.ico").set("ProductName", "MLV Player").set("FileDescription", "MLV Player");
        r.compile().expect("Windows resources");
    }
}
