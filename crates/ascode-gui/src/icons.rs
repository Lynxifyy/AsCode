//! Workbench icons drawn with the painter.
//!
//! The workbench has to look like VS Code without shipping an icon font or a
//! sprite sheet, so every glyph is a handful of strokes on a 16 unit grid.

use eframe::egui::{Color32, Pos2, Rect, Shape, Stroke, Vec2};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Icon {
    Files,
    Search,
    SourceControl,
    Debug,
    Extensions,
    Account,
    Settings,
    Close,
    Ellipsis,
    ChevronDown,
    ChevronRight,
    Bell,
    Layout,
    SplitEditor,
    Minimize,
    Maximize,
    Remote,
    Branch,
    Error,
    Warning,
    Feedback,
    Refresh,
    Flask,
    Folder,
    Play,
    Stop,
    Check,
    Github,
    Sparkle,
}

struct Pen<'a> {
    painter: &'a eframe::egui::Painter,
    origin: Pos2,
    scale: f32,
    color: Color32,
    width: f32,
}

impl Pen<'_> {
    fn at(&self, x: f32, y: f32) -> Pos2 {
        self.origin + Vec2::new(x * self.scale, y * self.scale)
    }

    fn line(&self, x1: f32, y1: f32, x2: f32, y2: f32) {
        self.painter.line_segment(
            [self.at(x1, y1), self.at(x2, y2)],
            Stroke::new(self.width, self.color),
        );
    }

    fn path(&self, points: &[(f32, f32)], closed: bool) {
        let mut points: Vec<Pos2> = points.iter().map(|(x, y)| self.at(*x, *y)).collect();
        if closed {
            self.painter.add(Shape::convex_polygon(
                points,
                Color32::TRANSPARENT,
                Stroke::new(self.width, self.color),
            ));
        } else {
            if points.len() < 2 {
                return;
            }
            points.truncate(points.len());
            self.painter
                .add(Shape::line(points, Stroke::new(self.width, self.color)));
        }
    }

    fn dot(&self, x: f32, y: f32, radius: f32) {
        self.painter
            .circle_filled(self.at(x, y), radius * self.scale, self.color);
    }

    fn ring(&self, x: f32, y: f32, radius: f32) {
        self.painter.circle_stroke(
            self.at(x, y),
            radius * self.scale,
            Stroke::new(self.width, self.color),
        );
    }

    fn box_(&self, x: f32, y: f32, w: f32, h: f32) {
        self.painter.rect_stroke(
            Rect::from_min_size(self.at(x, y), Vec2::new(w * self.scale, h * self.scale)),
            0.0,
            Stroke::new(self.width, self.color),
            eframe::egui::StrokeKind::Middle,
        );
    }
}

/// Draw `icon` centred in `rect`, using at most `size` points of it.
pub fn paint(painter: &eframe::egui::Painter, rect: Rect, icon: Icon, color: Color32, stroke: f32) {
    let side = rect.width().min(rect.height());
    let scale = side / 16.0;
    let pen = Pen {
        painter,
        origin: rect.center() - Vec2::splat(side / 2.0),
        scale,
        color,
        width: stroke.max(1.0),
    };
    match icon {
        Icon::Files => {
            pen.path(&[(2.0, 1.5), (9.0, 1.5), (9.0, 4.0)], false);
            pen.path(&[(2.0, 1.5), (2.0, 13.0), (6.5, 13.0)], false);
            pen.box_(6.5, 5.0, 7.5, 9.5);
            pen.line(6.5, 5.0, 6.5, 14.5);
        }
        Icon::Search => {
            pen.ring(7.0, 7.0, 4.6);
            pen.line(10.4, 10.4, 14.2, 14.2);
        }
        Icon::SourceControl => {
            pen.ring(4.5, 3.5, 2.0);
            pen.ring(4.5, 12.5, 2.0);
            pen.ring(11.5, 6.5, 2.0);
            pen.line(4.5, 5.5, 4.5, 10.5);
            pen.path(&[(6.5, 3.5), (9.5, 5.4)], false);
            pen.path(&[(6.5, 12.5), (9.5, 8.4)], false);
        }
        Icon::Debug => {
            pen.path(&[(4.0, 2.5), (13.0, 8.0), (4.0, 13.5)], true);
        }
        Icon::Extensions => {
            pen.box_(1.5, 1.5, 5.5, 5.5);
            pen.box_(9.0, 1.5, 5.5, 5.5);
            pen.box_(1.5, 9.0, 5.5, 5.5);
            pen.box_(9.0, 9.0, 5.5, 5.5);
        }
        Icon::Account => {
            pen.ring(8.0, 5.2, 2.6);
            pen.path(
                &[
                    (2.8, 14.0),
                    (3.4, 11.4),
                    (5.4, 9.6),
                    (8.0, 9.0),
                    (10.6, 9.6),
                    (12.6, 11.4),
                    (13.2, 14.0),
                ],
                false,
            );
        }
        Icon::Settings => {
            pen.ring(8.0, 8.0, 2.3);
            for step in 0..8 {
                let angle = step as f32 * std::f32::consts::TAU / 8.0;
                let (sin, cos) = angle.sin_cos();
                pen.line(
                    8.0 + cos * 4.2,
                    8.0 + sin * 4.2,
                    8.0 + cos * 6.2,
                    8.0 + sin * 6.2,
                );
            }
        }
        Icon::Close => {
            pen.line(3.5, 3.5, 12.5, 12.5);
            pen.line(12.5, 3.5, 3.5, 12.5);
        }
        Icon::Ellipsis => {
            pen.dot(3.2, 8.0, 1.15);
            pen.dot(8.0, 8.0, 1.15);
            pen.dot(12.8, 8.0, 1.15);
        }
        Icon::ChevronDown => {
            pen.path(&[(3.5, 6.0), (8.0, 10.5), (12.5, 6.0)], false);
        }
        Icon::ChevronRight => {
            pen.path(&[(6.0, 3.5), (10.5, 8.0), (6.0, 12.5)], false);
        }
        Icon::Bell => {
            pen.path(
                &[
                    (3.5, 11.5),
                    (4.6, 9.8),
                    (4.6, 6.6),
                    (8.0, 3.4),
                    (11.4, 6.6),
                    (11.4, 9.8),
                    (12.5, 11.5),
                ],
                false,
            );
            pen.line(3.5, 11.5, 12.5, 11.5);
            pen.path(&[(6.6, 13.4), (8.0, 14.4), (9.4, 13.4)], false);
        }
        Icon::Layout => {
            pen.box_(1.5, 2.5, 13.0, 11.0);
            pen.line(6.0, 2.5, 6.0, 13.5);
        }
        Icon::SplitEditor => {
            pen.box_(1.5, 2.5, 13.0, 11.0);
            pen.line(8.0, 2.5, 8.0, 13.5);
        }
        Icon::Minimize => {
            pen.line(3.5, 11.0, 12.5, 11.0);
        }
        Icon::Maximize => {
            pen.box_(3.5, 3.5, 9.0, 9.0);
        }
        Icon::Remote => {
            pen.path(&[(2.5, 4.0), (7.5, 8.0), (2.5, 12.0)], false);
            pen.path(&[(13.5, 4.0), (8.5, 8.0), (13.5, 12.0)], false);
        }
        Icon::Branch => {
            pen.ring(5.0, 4.0, 1.9);
            pen.ring(5.0, 12.0, 1.9);
            pen.ring(11.0, 8.0, 1.9);
            pen.line(5.0, 6.0, 5.0, 10.0);
            pen.path(&[(6.8, 4.6), (9.2, 7.0)], false);
        }
        Icon::Error => {
            pen.ring(8.0, 8.0, 6.0);
            pen.line(5.6, 5.6, 10.4, 10.4);
            pen.line(10.4, 5.6, 5.6, 10.4);
        }
        Icon::Warning => {
            pen.path(&[(8.0, 2.0), (14.5, 13.5), (1.5, 13.5)], true);
            pen.line(8.0, 6.0, 8.0, 9.8);
            pen.dot(8.0, 11.8, 0.8);
        }
        Icon::Feedback => {
            pen.ring(8.0, 8.0, 6.0);
            pen.dot(5.8, 6.6, 0.85);
            pen.dot(10.2, 6.6, 0.85);
            pen.path(&[(5.4, 9.6), (8.0, 11.6), (10.6, 9.6)], false);
        }
        Icon::Flask => {
            pen.line(6.2, 2.2, 9.8, 2.2);
            pen.line(6.6, 2.2, 6.6, 6.4);
            pen.line(9.4, 2.2, 9.4, 6.4);
            pen.path(
                &[
                    (6.6, 6.4),
                    (3.4, 12.4),
                    (3.9, 13.4),
                    (12.1, 13.4),
                    (12.6, 12.4),
                    (9.4, 6.4),
                ],
                false,
            );
            pen.line(4.6, 10.4, 11.4, 10.4);
        }
        Icon::Folder => {
            pen.path(
                &[
                    (1.6, 4.4),
                    (6.2, 4.4),
                    (7.4, 6.2),
                    (14.4, 6.2),
                    (14.4, 13.0),
                    (1.6, 13.0),
                ],
                true,
            );
        }
        Icon::Play => {
            pen.path(&[(5.0, 3.0), (12.6, 8.0), (5.0, 13.0)], true);
        }
        Icon::Stop => {
            pen.path(&[(4.6, 4.6), (11.4, 4.6), (11.4, 11.4), (4.6, 11.4)], true);
        }
        Icon::Check => {
            pen.path(&[(3.2, 8.6), (6.6, 11.8), (12.8, 4.6)], false);
        }
        Icon::Github => {
            pen.ring(8.0, 8.0, 6.4);
            pen.path(
                &[
                    (4.6, 12.6),
                    (4.6, 9.4),
                    (5.6, 8.2),
                    (10.4, 8.2),
                    (11.4, 9.4),
                ],
                false,
            );
            pen.ring(6.0, 6.2, 0.9);
            pen.ring(10.0, 6.2, 0.9);
        }
        Icon::Sparkle => {
            pen.line(8.0, 2.0, 8.0, 14.0);
            pen.line(2.0, 8.0, 14.0, 8.0);
            pen.line(4.2, 4.2, 11.8, 11.8);
            pen.line(11.8, 4.2, 4.2, 11.8);
            pen.ring(8.0, 8.0, 2.2);
        }
        Icon::Refresh => {
            // Three quarters of a circle plus an arrowhead, the usual glyph.
            pen.path(
                &[
                    (13.0, 8.0),
                    (12.6, 5.4),
                    (11.2, 3.6),
                    (8.8, 2.6),
                    (6.2, 3.0),
                    (4.0, 4.6),
                    (2.9, 7.0),
                    (3.1, 9.6),
                    (4.8, 11.8),
                    (7.2, 12.9),
                ],
                false,
            );
            pen.path(&[(13.0, 8.0), (13.0, 4.6), (9.8, 5.2)], false);
        }
    }
}

/// The AsCode mark, for the title bar and the welcome page.
pub fn mark(painter: &eframe::egui::Painter, rect: Rect) {
    let side = rect.width().min(rect.height());
    let scale = side / 16.0;
    let origin = rect.center() - Vec2::splat(side / 2.0);
    let at = |x: f32, y: f32| origin + Vec2::new(x * scale, y * scale);
    let light = Color32::from_rgb(0xF5, 0xA6, 0x23);
    let dark = Color32::from_rgb(0xE0, 0x7A, 0x22);
    // Spine.
    painter.add(Shape::convex_polygon(
        vec![
            at(10.4, 1.2),
            at(15.4, 3.4),
            at(15.4, 12.6),
            at(10.4, 14.8),
            at(10.4, 1.2),
        ],
        light,
        Stroke::NONE,
    ));
    // Upper arm.
    painter.add(Shape::convex_polygon(
        vec![at(0.6, 10.0), at(10.4, 1.2), at(10.4, 6.4), at(0.6, 10.0)],
        dark,
        Stroke::NONE,
    ));
    // Lower arm.
    painter.add(Shape::convex_polygon(
        vec![at(0.6, 6.0), at(10.4, 14.8), at(10.4, 9.6), at(0.6, 6.0)],
        dark,
        Stroke::NONE,
    ));
    // Robot in the notch.
    let green = Color32::from_rgb(0x3D, 0xDC, 0x84);
    let center = at(12.2, 8.0);
    let radius = 1.5 * scale;
    painter.add(Shape::circle_filled(center, radius, green));
    painter.rect_filled(
        Rect::from_min_max(
            Pos2::new(center.x - radius, center.y),
            Pos2::new(center.x + radius, center.y + radius * 0.15),
        ),
        0.0,
        green,
    );
}
