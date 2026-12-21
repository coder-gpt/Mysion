//! Desktop entry point (handy for development). Android uses `android_main` in lib.rs.
fn main() -> eframe::Result {
    #[cfg(not(target_os = "android"))]
    env_logger::init();
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_title("Mysion")
            .with_inner_size([430.0, 820.0])
            .with_min_inner_size([320.0, 480.0]),
        ..Default::default()
    };
    mysion::run(options)
}
