//! Packs the application, which `packaging/package.ps1` has staged, into the executable.

#[cfg(windows)]
#[path = "src/pack.rs"]
mod pack;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/pack.rs");
    println!("cargo:rerun-if-env-changed=SPACEVIEWER_PAYLOAD");
    let variable = |name| std::env::var(name).unwrap_or_default();
    let folder = variable("SPACEVIEWER_PAYLOAD");
    #[cfg_attr(not(windows), expect(unused_mut))]
    let mut payload = (Vec::new(), 0);
    if !folder.is_empty() {
        println!("cargo:rerun-if-changed={folder}");
        #[cfg(windows)]
        {
            payload = pack::pack(folder.as_ref()).expect("the application can be packed");
        }
    }
    let (payload, id) = payload;
    let out = std::path::PathBuf::from(variable("OUT_DIR"));
    std::fs::write(out.join("payload"), payload).expect("the payload can be written");
    println!("cargo:rustc-env=PAYLOAD_ID={id:016x}");

    // People start this from their downloads folder. Without this, a DLL that somebody has
    // placed beside it could take the place of one of Windows.
    if variable("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/DEPENDENTLOADFLAG:0x800");
    }
    #[cfg(windows)]
    winresource::WindowsResource::new()
        .set_icon("../app/assets/icon.ico")
        .set("FileDescription", "SpaceViewer")
        .set("ProductName", "SpaceViewer")
        .set_manifest(include_str!("app.manifest"))
        .compile()
        .expect("the resource compiler of the Windows SDK embeds the icon");
}
