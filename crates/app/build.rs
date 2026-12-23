fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=assets/icon.ico");
    // Windows 10 and Windows Server 2019 lack these functions, and would refuse to start the program
    // because of them. The interface library only calls them when the Windows App SDK is not part of
    // the package, which it is.
    if std::env::var("CARGO_CFG_TARGET_ENV").is_ok_and(|env| env == "msvc") {
        println!("cargo:rustc-link-arg-bins=/DELAYLOAD:api-ms-win-appmodel-runtime-l1-1-5.dll");
        println!("cargo:rustc-link-arg-bins=delayimp.lib");
    }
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
