fn main() {
    println!("cargo:rustc-check-cfg=cfg(native_ui)");
    println!("cargo:rustc-cfg=native_ui");
    let icon = "../../src-tauri/icons/icon.ico";
    println!("cargo:rerun-if-changed={icon}");
    println!("cargo:rustc-env=SLINT_EMBED_RESOURCES=true");
    tauri_winres::WindowsResource::new()
        .set_icon(icon)
        .set("ProductName", "Civitai Companion 2")
        .set("FileDescription", "Civitai Companion 2")
        .compile()
        .expect("Windows application resources");
}
