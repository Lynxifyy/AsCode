//! Android entry point. The activity is created by `android-activity`, which
//! eframe wraps, so the same `EditorApp` runs on phones and tablets.

pub use ascode_gui;

#[cfg(target_os = "android")]
mod android {
    use eframe::NativeOptions;
    use winit::platform::android::activity::AndroidApp;

    /// A panic in the workbench would otherwise only show up as a bare
    /// SIGABRT in logcat, with no hint of what failed.
    fn install_panic_hook() {
        std::panic::set_hook(Box::new(|info| {
            let backtrace = std::backtrace::Backtrace::force_capture();
            log::error!("AsCode panicked: {info}\n{backtrace}");
            // Keep a copy where `adb shell run-as dev.ascode cat files/crash.log`
            // can reach it, since logcat rolls over quickly.
            if let Ok(dir) = std::env::var("ASCODE_DATA_DIR") {
                let report = format!("panic: {info}\n\n{backtrace}\n");
                let _ = std::fs::write(std::path::Path::new(&dir).join("crash.log"), report);
            }
        }));
    }

    #[no_mangle]
    fn android_main(app: AndroidApp) {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("AsCode"),
        );
        install_panic_hook();
        // The process working directory is "/" on Android and is not writable,
        // so the workspace lives in the app's private data directory.
        let data_dir = app
            .internal_data_path()
            .or_else(|| app.external_data_path())
            .unwrap_or_else(|| std::path::PathBuf::from("/data/data/dev.ascode/files"));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("ASCODE_DATA_DIR", &data_dir);
        log::info!("AsCode starting, workspace at {}", data_dir.display());
        // The activity pointer drives both immersive mode and the soft
        // keyboard inset; both run from the first frame, once the window is
        // attached.
        ascode_gui::android_ime::set_activity(app.activity_as_ptr());
        let options = NativeOptions {
            android_app: Some(app),
            ..Default::default()
        };
        if let Err(err) = eframe::run_native(
            "AsCode",
            options,
            Box::new(|cc| Ok(ascode_gui::startup_app(cc))),
        ) {
            log::error!("AsCode exited with error: {err}");
        }
    }
}
