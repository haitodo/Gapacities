#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--image-worker") {
        std::process::exit(gapacities_lib::image_sanitizer::run_worker_stdio_loop());
    }
    gapacities_lib::run();
}
