//! Android entry point. The activity is created by `android-activity`, which
//! eframe wraps, so the same `EditorApp` runs on phones and tablets.

pub use ascode_gui;

#[cfg(target_os = "android")]
mod android {
    use eframe::NativeOptions;
    use winit::platform::android::activity::AndroidApp;

    #[no_mangle]
    fn android_main(app: AndroidApp) {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("AsCode"),
        );
        log::info!("AsCode starting");
        let options = NativeOptions {
            android_app: Some(app),
            ..Default::default()
        };
        if let Err(err) = eframe::run_native(
            "AsCode",
            options,
            Box::new(|cc| Ok(Box::new(ascode_gui::EditorApp::new(cc)))),
        ) {
            log::error!("AsCode exited with error: {err}");
        }
    }
}
