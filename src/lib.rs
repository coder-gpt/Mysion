//! Mysion - AI chat app (egui). The same code runs on desktop and Android.
mod agent;
mod api;
mod auth;
mod app;
mod ime;
mod mail;
mod markdown;
mod media;
mod platform;
mod store;
mod update;
mod theme;

pub fn run(options: eframe::NativeOptions) -> eframe::Result {
    eframe::run_native(
        "Mysion",
        options,
        Box::new(|cc| Ok(Box::new(app::MysionApp::new(cc)))),
    )
}

#[cfg(target_os = "android")]
#[no_mangle]
fn android_main(app: android_activity::AndroidApp) {
    android_logger::init_once(android_logger::Config::default().with_max_level(log::LevelFilter::Info));
    ime::init(&app);
    platform::init(&app);
    if let Some(dir) = app.internal_data_path() {
        store::set_dir(dir);
    }
    let options = eframe::NativeOptions {
        android_app: Some(app),
        ..Default::default()
    };
    if let Err(e) = run(options) {
        log::error!("Mysion exited with error: {e}");
    }
}
