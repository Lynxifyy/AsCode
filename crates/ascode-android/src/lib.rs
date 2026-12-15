//! Android entry point. The activity is created by `android-activity`, which
//! eframe wraps, so the same `EditorApp` runs on phones and tablets.

pub use ascode_gui;

#[cfg(target_os = "android")]
mod android {
    use eframe::NativeOptions;
    use winit::platform::android::activity::AndroidApp;

    /// Tablets keep a taskbar and a navigation bar over the app, which would
    /// cover the status bar, so the workbench asks for immersive fullscreen.
    fn hide_system_bars(app: &AndroidApp) {
        use jni::objects::{JObject, JValue};
        let context = ndk_context::android_context();
        let vm = match unsafe { jni::JavaVM::from_raw(context.vm().cast()) } {
            Ok(vm) => vm,
            Err(error) => {
                log::warn!("no JavaVM: {error}");
                return;
            }
        };
        let mut env = match vm.attach_current_thread() {
            Ok(env) => env,
            Err(error) => {
                log::warn!("cannot attach thread: {error}");
                return;
            }
        };
        // `ndk_context` only carries the Application; the Activity comes from
        // android-activity itself.
        let activity = unsafe { JObject::from_raw(app.activity_as_ptr().cast()) };
        let name = (|| -> Option<String> {
            let class = env.get_object_class(&activity).ok()?;
            let value = env
                .call_method(&class, "getName", "()Ljava/lang/String;", &[])
                .ok()?
                .l()
                .ok()?;
            let text = env.get_string((&value).into()).ok()?;
            Some(text.to_string_lossy().into_owned())
        })()
        .unwrap_or_else(|| "<unknown>".into());
        log::info!("activity context is {name}");
        let hidden = (|| -> jni::errors::Result<()> {
            let window = env
                .call_method(&activity, "getWindow", "()Landroid/view/Window;", &[])?
                .l()?;
            let decor = env
                .call_method(&window, "getDecorView", "()Landroid/view/View;", &[])?
                .l()?;
            let controller = env
                .call_method(
                    &decor,
                    "getWindowInsetsController",
                    "()Landroid/view/WindowInsetsController;",
                    &[],
                )?
                .l()?;
            let bars = env
                .call_static_method("android/view/WindowInsets$Type", "systemBars", "()I", &[])?
                .i()?;
            env.call_method(&controller, "hide", "(I)V", &[JValue::Int(bars)])?;
            let swipe = env
                .get_static_field(
                    "android/view/WindowInsetsController",
                    "BEHAVIOR_SHOW_TRANSIENT_BARS_BY_SWIPE",
                    "I",
                )?
                .i()?;
            env.call_method(
                &controller,
                "setSystemBarsBehavior",
                "(I)V",
                &[JValue::Int(swipe)],
            )?;
            Ok(())
        })();
        match hidden {
            Ok(()) => log::info!("system bars hidden"),
            Err(error) => log::warn!("immersive mode failed: {error}"),
        }
    }

    #[no_mangle]
    fn android_main(app: AndroidApp) {
        android_logger::init_once(
            android_logger::Config::default()
                .with_max_level(log::LevelFilter::Info)
                .with_tag("AsCode"),
        );
        // The process working directory is "/" on Android and is not writable,
        // so the workspace lives in the app's private data directory.
        let data_dir = app
            .internal_data_path()
            .or_else(|| app.external_data_path())
            .unwrap_or_else(|| std::path::PathBuf::from("/data/data/dev.ascode/files"));
        let _ = std::fs::create_dir_all(&data_dir);
        std::env::set_var("ASCODE_DATA_DIR", &data_dir);
        log::info!("AsCode starting, workspace at {}", data_dir.display());
        hide_system_bars(&app);
        ascode_gui::android_ime::set_activity(app.activity_as_ptr());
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
