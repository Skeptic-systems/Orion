fn main() {
    println!("cargo:rerun-if-changed=assets/images/icon.ico");
    #[cfg(windows)]
    winresource::WindowsResource::new()
        // GPUI loads its window icon from resource 1.
        .set_icon_with_id("assets/images/icon.ico", "1")
        .compile()
        .expect("the icon is embedded");
}
