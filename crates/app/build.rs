fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Staging the runtime and compiling resources need Windows tools; a cross `cargo check`
    // skips both.
    #[cfg(windows)]
    {
        windows_reactor_setup::as_self_contained();
        winresource::WindowsResource::new()
            .set_icon("assets/icon.ico")
            .set("FileDescription", "SpaceViewer")
            .set("ProductName", "SpaceViewer")
            .compile()
            .expect("the resource compiler of the Windows SDK embeds the icon");
    }
}
