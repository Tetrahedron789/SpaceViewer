#![cfg_attr(not(test), windows_subsystem = "windows")]

#[cfg(windows)]
mod app;
#[cfg(windows)]
mod map;
#[cfg(windows)]
mod model;
#[cfg(windows)]
mod pane;
#[cfg(windows)]
mod platform;
#[cfg(windows)]
mod view;

#[cfg(windows)]
fn main() {
    // Explorer and our own elevated restart pass a folder to scan.
    let initial = std::env::args().nth(1).filter(|path| !path.is_empty());
    platform::process::adopt_portable();
    let running = platform::process::announce();
    let launch = app::Launch { initial };
    let result = platform::process::load_runtime()
        .and_then(|()| windows_reactor::App::run_component::<app::SpaceViewer>(launch));
    model::work::finish();
    if let Err(error) = result {
        platform::process::fatal(&format!("SpaceViewer could not start.\n\n{error}"));
        std::process::exit(1);
    }
    // Setup would ask to close a program that still counts as running.
    drop(running);
    if let Err(error) = platform::update::install_pending() {
        platform::process::fatal(&format!("The update could not be installed.\n\n{error}"));
    }
}

#[cfg(not(windows))]
fn main() {
    eprintln!("SpaceViewer runs on Windows only.");
    std::process::exit(1);
}
