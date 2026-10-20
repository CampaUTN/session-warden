fn main() {
    // The commit the binary was built from, shown in About and `warden --version`.
    let commit = std::process::Command::new("git")
        .args(["rev-parse", "--short", "HEAD"])
        .output()
        .ok()
        .filter(|o| o.status.success())
        .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
        .unwrap_or_else(|| "unknown".into());
    println!("cargo:rustc-env=WARDEN_COMMIT={}", commit);
    println!("cargo:rerun-if-changed=.git/HEAD");
    println!("cargo:rerun-if-changed=.git/refs/heads");

    // Embeds the logo in the Windows exe, so Explorer, the taskbar and `.warden` files show it.
    println!("cargo:rerun-if-changed=assets/warden.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
        let mut res = winresource::WindowsResource::new();
        res.set_icon("assets/warden.ico");
        res.set("FileDescription", "Session Warden");
        res.set("ProductName", "Session Warden");
        res.compile().expect("couldn't embed the Windows icon");
    }
}
