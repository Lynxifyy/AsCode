//! Workbench colours and the small widgets the chrome is built from.
//!
//! The values follow the Dark+ and Light+ themes that ship with VS Code so the
//! workbench reads the same as the editor it mirrors.

use eframe::egui::{Color32, Response, Sense, Ui, Vec2};

#[derive(Debug, Clone, Copy)]
pub struct Colors {
    pub title_bar: Color32,
    pub activity_bar: Color32,
    pub side_bar: Color32,
    pub editor: Color32,
    pub tab_bar: Color32,
    pub tab_active: Color32,
    pub status: Color32,
    pub status_text: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub accent: Color32,
    pub hover: Color32,
    pub active: Color32,
    pub link: Color32,
    pub panel: Color32,
}

impl Colors {
    pub const fn dark() -> Self {
        Self {
            title_bar: Color32::from_rgb(0x3C, 0x3C, 0x3C),
            activity_bar: Color32::from_rgb(0x33, 0x33, 0x33),
            side_bar: Color32::from_rgb(0x25, 0x25, 0x26),
            editor: Color32::from_rgb(0x1E, 0x1E, 0x1E),
            tab_bar: Color32::from_rgb(0x25, 0x25, 0x26),
            tab_active: Color32::from_rgb(0x1E, 0x1E, 0x1E),
            status: Color32::from_rgb(0x00, 0x7A, 0xCC),
            status_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            border: Color32::from_rgb(0x1B, 0x1B, 0x1B),
            text: Color32::from_rgb(0xCC, 0xCC, 0xCC),
            muted: Color32::from_rgb(0x8C, 0x8C, 0x8C),
            accent: Color32::from_rgb(0x00, 0x7A, 0xCC),
            hover: Color32::from_rgb(0x2A, 0x2D, 0x2E),
            active: Color32::from_rgb(0x37, 0x37, 0x38),
            link: Color32::from_rgb(0x37, 0x94, 0xFF),
            panel: Color32::from_rgb(0x1E, 0x1E, 0x1E),
        }
    }

    pub const fn light() -> Self {
        Self {
            title_bar: Color32::from_rgb(0xDD, 0xDD, 0xDD),
            activity_bar: Color32::from_rgb(0x2C, 0x2C, 0x2C),
            side_bar: Color32::from_rgb(0xF3, 0xF3, 0xF3),
            editor: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            tab_bar: Color32::from_rgb(0xEC, 0xEC, 0xEC),
            tab_active: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            status: Color32::from_rgb(0x00, 0x5F, 0xB8),
            status_text: Color32::from_rgb(0xFF, 0xFF, 0xFF),
            border: Color32::from_rgb(0xCE, 0xCE, 0xCE),
            text: Color32::from_rgb(0x33, 0x33, 0x33),
            muted: Color32::from_rgb(0x6E, 0x76, 0x81),
            accent: Color32::from_rgb(0x00, 0x5F, 0xB8),
            hover: Color32::from_rgb(0xE8, 0xE8, 0xE8),
            active: Color32::from_rgb(0xDD, 0xDD, 0xDD),
            link: Color32::from_rgb(0x00, 0x66, 0xB8),
            panel: Color32::from_rgb(0xFF, 0xFF, 0xFF),
        }
    }

    pub fn for_dark(dark: bool) -> Self {
        if dark {
            Self::dark()
        } else {
            Self::light()
        }
    }
}

/// An icon button with the square hit area the chrome uses.
pub fn icon_button(
    ui: &mut Ui,
    icon: super::icons::Icon,
    size: f32,
    color: Color32,
    hover: Color32,
) -> Response {
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    if response.hovered() {
        ui.painter().rect_filled(rect, 3.0, hover);
    }
    super::icons::paint(
        ui.painter(),
        rect.shrink(size * 0.28),
        icon,
        color,
        (size / 16.0).max(1.0),
    );
    response
}
