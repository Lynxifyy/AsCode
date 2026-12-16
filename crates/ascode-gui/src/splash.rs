//! The startup screen.
//!
//! It is drawn as an overlay over the workbench for the first moment, so the
//! window never flashes an empty editor. Progress is real: each step the app
//! finishes before the first frame moves the bar and changes the caption.

use std::time::Instant;

use eframe::egui::{self, Color32, Pos2, Rect, Stroke, Vec2};

use crate::icons;

/// How long the screen stays even when startup was instant, so the animation
/// is not a single-frame flash.
const MIN_VISIBLE: f32 = 1.1;
/// Fade-out length once everything is ready.
const FADE: f32 = 0.35;

pub struct Splash {
    start: Instant,
    /// 0..=1, written by the app as startup steps finish.
    progress: f32,
    /// Caption shown under the bar.
    caption: String,
    /// Frames painted so far, used to keep repainting while animating.
    finished_at: Option<Instant>,
}

impl Splash {
    pub fn new() -> Self {
        Splash {
            start: Instant::now(),
            progress: 0.0,
            caption: "Loading settings".to_string(),
            finished_at: None,
        }
    }

    /// Record a finished startup step. `progress` is the fraction complete.
    pub fn step(&mut self, progress: f32, caption: impl Into<String>) {
        self.progress = progress.clamp(0.0, 1.0);
        self.caption = caption.into();
    }

    /// Paint the overlay. Returns true once it has faded out for good.
    pub fn show(&mut self, ctx: &egui::Context) -> bool {
        let elapsed = self.start.elapsed().as_secs_f32();
        let ready = elapsed >= MIN_VISIBLE && self.progress >= 1.0;
        if ready && self.finished_at.is_none() {
            self.finished_at = Some(Instant::now());
        }
        let fade = self
            .finished_at
            .map(|at| at.elapsed().as_secs_f32() / FADE)
            .unwrap_or(0.0);
        if fade >= 1.0 {
            return true;
        }
        // The animation has to be asked for explicitly: egui only repaints on
        // input otherwise.
        ctx.request_repaint();
        let alpha = (1.0 - fade).clamp(0.0, 1.0);

        let screen = ctx.content_rect();
        let painter = ctx.layer_painter(egui::LayerId::new(
            egui::Order::Foreground,
            egui::Id::new("splash"),
        ));
        let dim = |color: Color32| {
            Color32::from_rgba_unmultiplied(
                color.r(),
                color.g(),
                color.b(),
                (color.a() as f32 * alpha) as u8,
            )
        };

        let background = Color32::from_rgb(0x14, 0x16, 0x1b);
        painter.rect_filled(screen, 0.0, dim(background));
        // A slow wash of accent colour behind the mark.
        let phase = (elapsed * 0.8).sin() * 0.5 + 0.5;
        for ring in 0..3 {
            let radius = 120.0 + ring as f32 * 54.0 + phase * 18.0;
            let alpha_ring = (18 - ring * 5) as u8;
            painter.circle_stroke(
                screen.center(),
                radius,
                Stroke::new(
                    1.0_f32,
                    dim(Color32::from_rgba_unmultiplied(
                        0x37, 0x94, 0xff, alpha_ring,
                    )),
                ),
            );
        }
        let pulse = 1.0 + (elapsed * 3.0).sin() * 0.04;
        let mark = Rect::from_center_size(
            screen.center() - Vec2::new(0.0, 34.0),
            Vec2::splat(96.0 * pulse),
        );
        painter.circle_filled(
            mark.center(),
            62.0 * pulse,
            dim(Color32::from_rgba_unmultiplied(0x37, 0x94, 0xff, 26)),
        );
        icons::mark(&painter, mark);

        painter.text(
            screen.center() + Vec2::new(0.0, 40.0),
            egui::Align2::CENTER_CENTER,
            "AsCode",
            egui::FontId::proportional(34.0),
            dim(Color32::from_rgb(0xE6, 0xE9, 0xEF)),
        );
        painter.text(
            screen.center() + Vec2::new(0.0, 70.0),
            egui::Align2::CENTER_CENTER,
            "Editing evolved. Written in Rust.",
            egui::FontId::proportional(13.5),
            dim(Color32::from_rgb(0x8A, 0x92, 0xA0)),
        );

        // Progress bar: a track, a fill that eases toward the real value, and a
        // highlight sweeping across the filled part.
        let bar = Rect::from_center_size(
            screen.center() + Vec2::new(0.0, 116.0),
            Vec2::new(280.0, 4.0),
        );
        painter.rect_filled(bar, 2.0, dim(Color32::from_rgb(0x2A, 0x2E, 0x36)));
        let shown = (elapsed * 1.6).min(self.progress).max(self.progress * 0.35);
        let fill = Rect::from_min_size(
            bar.min,
            Vec2::new(bar.width() * shown.clamp(0.0, 1.0), bar.height()),
        );
        painter.rect_filled(fill, 2.0, dim(Color32::from_rgb(0x37, 0x94, 0xff)));
        let sweep_x = fill.left() + (elapsed * 260.0) % fill.width().max(1.0);
        let sweep = Rect::from_center_size(
            Pos2::new(sweep_x, fill.center().y),
            Vec2::new(26.0, fill.height()),
        );
        painter.rect_filled(
            sweep,
            2.0,
            dim(Color32::from_rgba_unmultiplied(0x9E, 0xC8, 0xFF, 120)),
        );
        painter.text(
            bar.center() + Vec2::new(0.0, 20.0),
            egui::Align2::CENTER_CENTER,
            &self.caption,
            egui::FontId::proportional(12.0),
            dim(Color32::from_rgb(0x7D, 0x86, 0x94)),
        );
        painter.text(
            screen.right_bottom() - Vec2::new(16.0, 16.0),
            egui::Align2::RIGHT_BOTTOM,
            format!("{}%", (shown * 100.0).round() as i32),
            egui::FontId::monospace(11.0),
            dim(Color32::from_rgb(0x5A, 0x62, 0x70)),
        );
        false
    }
}

impl Default for Splash {
    fn default() -> Self {
        Splash::new()
    }
}
