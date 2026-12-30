//! Embeds the application icon and version strings into `rustunion.exe` as a Windows resource.

fn main() {
    println!("cargo:rerun-if-changed=assets/rustunion.ico");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }
    let mut resource = winresource::WindowsResource::new();
    // `set_icon` embeds the icon group as resource id 1; `APP_ICON_RESOURCE` in
    // `src/app_ui.rs` loads that id, so keep the two in sync.
    resource.set_icon("assets/rustunion.ico");
    resource.set("ProductName", "RustUnion");
    resource.set("FileDescription", "RustUnion remote desktop");
    resource.set("OriginalFilename", "rustunion.exe");
    resource.set("LegalCopyright", "GPL-3.0-or-later");
    if let Err(error) = resource.compile() {
        panic!(
            "could not embed the Windows icon resource (the Windows SDK rc.exe is required): {error}"
        );
    }
}
