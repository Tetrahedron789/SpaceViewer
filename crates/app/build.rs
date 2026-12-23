fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // Staging the runtime needs Windows tools; cross `cargo check` skips it.
    #[cfg(windows)]
    windows_reactor_setup::as_self_contained();
}
