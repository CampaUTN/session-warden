// Embeds the logo in the Windows exe, so Explorer, the taskbar and `.warden` files show it.
fn main() {
    println!("cargo:rerun-if-changed=assets/warden.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/warden.ico");
        res.set("FileDescription", "Claude Warden");
        res.set("ProductName", "Claude Warden");
        res.compile().expect("couldn't embed the Windows icon");
    }
}
