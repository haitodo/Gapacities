#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--image-worker") {
        std::process::exit(gapacities_lib::image_sanitizer::run_worker_stdio_loop());
    }
    if gapacities_lib::browser_clipper::should_run_as_native_host() {
        std::process::exit(gapacities_lib::browser_clipper::run_native_host_stdio_loop());
    }
    gapacities_lib::run();
}
