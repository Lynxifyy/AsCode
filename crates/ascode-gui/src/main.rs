//! Desktop entry point for the AsCode workbench.

fn main() -> eframe::Result<()> {
    let options = eframe::NativeOptions {
        viewport: eframe::egui::ViewportBuilder::default()
            .with_inner_size([1280.0, 820.0])
            .with_min_inner_size([640.0, 400.0])
            .with_title("AsCode"),
        ..Default::default()
    };
    eframe::run_native(
        "AsCode",
        options,
        Box::new(|cc| Ok(Box::new(ascode_gui::EditorApp::new(cc)))),
    )
}
