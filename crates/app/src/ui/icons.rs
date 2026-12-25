//! 原创几何图标集与加载器图形徽章：全部由 egui Painter 基本图元绘制，
//! 不使用 Unicode 符号、图标字体或外部资源；坐标归一化至 0..1，保证 12..36 px 锐利可读。

use crate::ui::theme::{self, Palette};
use crate::ui::theme::typography::TextToken;
use egui::epaint::PathShape;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Painter, Pos2, Rect, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use startrail_core::model::LoaderType;
use std::sync::Arc;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum Icon {
    Brand,
    Star,
    Sun,
    Moon,
    Home,
    Download,
    Versions,
    Logs,
    Settings,
    Refresh,
    Empty,
    Play,
    Stop,
    Plus,
    Close,
    Folder,
    File,
    User,
    Check,
    Warn,
    Error,
    Info,
    Palette,
    ChevronRight,
    Search,
    Image,
    ArrowUp,
    Trash,
    CloneIcon,
    MoreDots,
    Edit,
    Cube,
    Fabric,
    Anvil,
    Spark,
    Key,
    Terminal,
    Shield,
    Sliders,
    Export,
    Import,
}

impl Icon {
    #[allow(dead_code)]
    pub const ALL: [Icon; 41] = [
        Icon::Brand, Icon::Star, Icon::Sun, Icon::Moon, Icon::Home, Icon::Download,
        Icon::Versions, Icon::Logs, Icon::Settings, Icon::Refresh, Icon::Empty,
        Icon::Play, Icon::Stop, Icon::Plus, Icon::Close, Icon::Folder, Icon::File,
        Icon::User, Icon::Check, Icon::Warn, Icon::Error, Icon::Info, Icon::Palette,
        Icon::ChevronRight, Icon::Search, Icon::Image, Icon::ArrowUp, Icon::Trash,
        Icon::CloneIcon, Icon::MoreDots, Icon::Edit, Icon::Cube, Icon::Fabric,
        Icon::Anvil, Icon::Spark, Icon::Key, Icon::Terminal, Icon::Shield,
        Icon::Sliders, Icon::Export, Icon::Import,
    ];
}

/// 归一化绘图上下文：把 0..1 的逻辑坐标映射到矩形中央正方形。
#[derive(Clone)]
struct G {
    painter: Painter,
    origin: Pos2,
    side: f32,
    sw: f32,
    color: Color32,
}

impl G {
    fn new(painter: &Painter, rect: Rect, color: Color32) -> Self {
        let side = rect.width().min(rect.height()).max(1.0);
        let sw = (side * 0.081).clamp(1.35, 2.0);
        let origin = pos2(rect.center().x - side * 0.5, rect.center().y - side * 0.5);
        Self {
            painter: painter.clone(),
            origin,
            side,
            sw,
            color,
        }
    }
    fn p(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.origin.x + x * self.side, self.origin.y + y * self.side)
    }
    fn line(&self, a: (f32, f32), b: (f32, f32)) {
        self.stroked_line(a, b, self.sw);
    }
    fn stroked_line(&self, a: (f32, f32), b: (f32, f32), width: f32) {
        self.painter.line_segment(
            [self.p(a.0, a.1), self.p(b.0, b.1)],
            Stroke::new(width, self.color),
        );
    }
    fn path(&self, pts: &[(f32, f32)], closed: bool) {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        let shape = if closed && v.len() >= 3 {
            PathShape::closed_line(v, Stroke::new(self.sw, self.color))
        } else {
            PathShape::line(v, Stroke::new(self.sw, self.color))
        };
        self.painter.add(Shape::Path(shape));
    }
    fn polygon(&self, pts: &[(f32, f32)], color: Color32) {
        let v: Vec<Pos2> = pts.iter().map(|&(x, y)| self.p(x, y)).collect();
        self.painter.add(Shape::convex_polygon(v, color, Stroke::NONE));
    }
    fn circle_fill(&self, c: (f32, f32), r: f32, color: Color32) {
        self.painter.circle_filled(self.p(c.0, c.1), r * self.side, color);
    }
    fn circle_stroke(&self, c: (f32, f32), r: f32) {
        self.painter.circle_stroke(self.p(c.0, c.1), r * self.side, Stroke::new(self.sw, self.color));
    }
    fn with_color(&self, color: Color32) -> Self {
        Self { color, ..self.clone() }
    }
    fn arc(&self, c: (f32, f32), r: f32, a0: f32, a1: f32, steps: usize, width: f32) {
        let pts: Vec<Pos2> = (0..=steps)
            .map(|i| {
                let t = a0 + (a1 - a0) * (i as f32 / steps as f32);
                self.p(c.0 + r * t.cos(), c.1 + r * t.sin())
            })
            .collect();
        self.painter.add(Shape::Path(PathShape::line(pts, Stroke::new(width, self.color))));
    }
    /// 用三角形网格绘制凹多边形星形（n 个尖角）。
    fn star(&self, c: (f32, f32), outer: f32, inner: f32, n: usize, rot: f32, color: Color32) {
        let mut mesh = egui::Mesh::default();
        let ci = mesh.vertices.len() as u32;
        mesh.colored_vertex(self.p(c.0, c.1), color);
        for i in 0..(n * 2) {
            let r = if i % 2 == 0 { outer } else { inner };
            let a = rot + std::f32::consts::PI * (i as f32) / (n as f32);
            mesh.colored_vertex(self.p(c.0 + r * a.cos(), c.1 + r * a.sin()), color);
        }
        for i in 0..(n * 2) {
            let a = ci + 1 + i as u32;
            let b = ci + 1 + ((i + 1) % (n * 2)) as u32;
            mesh.add_triangle(ci, a, b);
        }
        self.painter.add(Shape::Mesh(Arc::new(mesh)));
    }
}

/// 原创「星轨 StarTrail」双弧四芒星徽标：克制利落的外主轨 + 纤细内伴轨 + 起点星尘 + 领航四芒星。
fn brand(g: &G) {
    let cx = 0.50_f32;
    let cy = 0.52_f32;
    let r_outer = 0.36_f32;
    let a0 = -0.46_f32;
    let a1 = 3.56_f32;
    g.arc((cx, cy), r_outer, a0, a1, 32, g.sw * 1.1);
    let inner = g.with_color(g.color.gamma_multiply(0.48));
    inner.arc((cx, cy), 0.22, 0.42, 3.05, 22, (g.sw * 0.78).max(1.0));
    // 轨迹起点微星
    g.circle_fill((cx + r_outer * a0.cos(), cy + r_outer * a0.sin()), 0.048, g.color.gamma_multiply(0.85));
    // 弧末端领航四芒星
    let sx = cx + r_outer * a1.cos();
    let sy = cy + r_outer * a1.sin();
    g.star((sx, sy), 0.175, 0.042, 4, -std::f32::consts::FRAC_PI_4, g.color);
}

/// 绘制一枚弯月：两条圆弧围成的条带网格。
fn moon(g: &G) {
    let (cx, cy, r) = (0.50_f32, 0.50_f32, 0.34_f32);
    let (bx, br) = (0.66_f32, 0.32_f32);
    let d = bx - cx;
    let xrel = (d * d + r * r - br * br) / (2.0 * d);
    let max_dy = (r * r - xrel * xrel).max(0.0).sqrt();
    let steps = 20;
    let mut mesh = egui::Mesh::default();
    for i in 0..=steps {
        let dy = -r + 2.0 * r * (i as f32 / steps as f32);
        let half = (r * r - dy * dy).max(0.0).sqrt();
        let xl = cx - half;
        let bite = if dy.abs() <= max_dy {
            bx - (br * br - dy * dy).max(0.0).sqrt()
        } else {
            f32::INFINITY
        };
        let xr = bite.min(cx + half).max(xl);
        mesh.colored_vertex(g.p(xl, cy + dy), g.color);
        mesh.colored_vertex(g.p(xr, cy + dy), g.color);
    }
    for i in 0..steps {
        let a = (i * 2) as u32;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 2, a + 1, a + 3);
    }
    g.painter.add(Shape::Mesh(Arc::new(mesh)));
}

/// 等轴测三面体素方块（官方原版 Minecraft 身份图形标记）。
fn iso_cube(g: &G) {
    let top_c = g.color;
    let left_c = g.color.gamma_multiply(0.70);
    let right_c = g.color.gamma_multiply(0.45);
    let top = [(0.50, 0.12), (0.86, 0.31), (0.50, 0.50), (0.14, 0.31)];
    let left = [(0.14, 0.31), (0.50, 0.50), (0.50, 0.88), (0.14, 0.69)];
    let right = [(0.50, 0.50), (0.86, 0.31), (0.86, 0.69), (0.50, 0.88)];
    g.polygon(&top, top_c);
    g.polygon(&left, left_c);
    g.polygon(&right, right_c);
    g.path(&[(0.50, 0.12), (0.86, 0.31), (0.86, 0.69), (0.50, 0.88), (0.14, 0.69), (0.14, 0.31)], true);
}

/// Draws a crisp geometric icon centered in `rect` with `color`. Pure painter shapes.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    if !rect.is_positive() {
        return;
    }
    let g = G::new(painter, rect, color);
    match icon {
        Icon::Brand => brand(&g),
        Icon::Star => g.star((0.5, 0.5), 0.36, 0.155, 5, -std::f32::consts::FRAC_PI_2, color),
        Icon::Sun => {
            g.circle_fill((0.5, 0.5), 0.145, color);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                g.line((0.5 + 0.23 * a.cos(), 0.5 + 0.23 * a.sin()),
                       (0.5 + 0.38 * a.cos(), 0.5 + 0.38 * a.sin()));
            }
        }
        Icon::Moon => moon(&g),
        Icon::Home => {
            g.path(&[(0.14, 0.49), (0.5, 0.16), (0.86, 0.49)], false);
            g.path(&[(0.22, 0.45), (0.22, 0.84), (0.78, 0.84), (0.78, 0.45)], false);
            g.path(&[(0.42, 0.84), (0.42, 0.61), (0.58, 0.61), (0.58, 0.84)], false);
        }
        Icon::Download => {
            g.line((0.5, 0.16), (0.5, 0.64));
            g.path(&[(0.33, 0.48), (0.5, 0.65), (0.67, 0.48)], false);
            g.path(&[(0.20, 0.74), (0.20, 0.85), (0.80, 0.85), (0.80, 0.74)], false);
        }
        Icon::Versions => {
            g.path(&[(0.5, 0.16), (0.84, 0.32), (0.5, 0.48), (0.16, 0.32)], true);
            g.path(&[(0.16, 0.52), (0.5, 0.68), (0.84, 0.52)], false);
            g.path(&[(0.16, 0.69), (0.5, 0.85), (0.84, 0.69)], false);
        }
        Icon::Logs => {
            g.path(&[(0.24, 0.14), (0.62, 0.14), (0.78, 0.30), (0.78, 0.86),
                     (0.24, 0.86)], true);
            g.line((0.62, 0.14), (0.62, 0.30));
            g.line((0.62, 0.30), (0.78, 0.30));
            g.line((0.34, 0.46), (0.66, 0.46));
            g.line((0.34, 0.60), (0.66, 0.60));
            g.line((0.34, 0.74), (0.56, 0.74));
        }
        Icon::Settings => {
            g.circle_stroke((0.5, 0.5), 0.23);
            g.circle_stroke((0.5, 0.5), 0.09);
            for i in 0..8 {
                let a = i as f32 * std::f32::consts::TAU / 8.0;
                g.stroked_line((0.5 + 0.29 * a.cos(), 0.5 + 0.29 * a.sin()),
                               (0.5 + 0.42 * a.cos(), 0.5 + 0.42 * a.sin()), g.sw * 1.35);
            }
        }
        Icon::Refresh => {
            let a0 = -0.55_f32;
            let a1 = 4.05_f32;
            g.arc((0.5, 0.5), 0.33, a0, a1, 24, g.sw);
            let ex = 0.5 + 0.33 * a1.cos();
            let ey = 0.5 + 0.33 * a1.sin();
            let tx = -a1.sin();
            let ty = a1.cos();
            let nx = a1.cos();
            let ny = a1.sin();
            g.polygon(
                &[
                    (ex + tx * 0.10, ey + ty * 0.10),
                    (ex - tx * 0.10 + nx * 0.09, ey - ty * 0.10 + ny * 0.09),
                    (ex - tx * 0.10 - nx * 0.09, ey - ty * 0.10 - ny * 0.09),
                ],
                color,
            );
        }
        Icon::Empty => {
            g.path(&[(0.14, 0.32), (0.5, 0.19), (0.86, 0.32), (0.80, 0.44),
                     (0.20, 0.44)], true);
            g.path(&[(0.20, 0.44), (0.20, 0.82), (0.80, 0.82), (0.80, 0.44)], false);
            g.line((0.38, 0.63), (0.62, 0.63));
        }
        Icon::Play => g.polygon(&[(0.28, 0.16), (0.86, 0.50), (0.28, 0.84)], color),
        Icon::Stop => g.polygon(&[(0.24, 0.24), (0.76, 0.24), (0.76, 0.76), (0.24, 0.76)], color),
        Icon::Plus => {
            g.line((0.5, 0.16), (0.5, 0.84));
            g.line((0.16, 0.5), (0.84, 0.5));
        }
        Icon::Close => {
            g.line((0.22, 0.22), (0.78, 0.78));
            g.line((0.78, 0.22), (0.22, 0.78));
        }
        Icon::Folder => {
            g.path(&[(0.12, 0.28), (0.42, 0.28), (0.50, 0.38), (0.88, 0.38),
                     (0.88, 0.80), (0.12, 0.80)], true);
        }
        Icon::File => {
            g.path(&[(0.24, 0.14), (0.62, 0.14), (0.78, 0.30), (0.78, 0.86),
                     (0.24, 0.86)], true);
            g.path(&[(0.62, 0.14), (0.62, 0.30), (0.78, 0.30)], false);
            g.line((0.34, 0.50), (0.68, 0.50));
            g.line((0.34, 0.66), (0.68, 0.66));
        }
        Icon::User => {
            g.circle_stroke((0.5, 0.32), 0.15);
            g.arc((0.5, 0.88), 0.31, std::f32::consts::PI, std::f32::consts::TAU, 18, g.sw);
            g.line((0.19, 0.88), (0.81, 0.88));
        }
        Icon::Check => {
            g.stroked_line((0.19, 0.52), (0.41, 0.75), g.sw * 1.2);
            g.stroked_line((0.41, 0.75), (0.83, 0.27), g.sw * 1.2);
        }
        Icon::Warn => {
            g.path(&[(0.5, 0.15), (0.88, 0.83), (0.12, 0.83)], true);
            g.stroked_line((0.5, 0.40), (0.5, 0.62), g.sw * 1.15);
            g.circle_fill((0.5, 0.73), 0.045, color);
        }
        Icon::Error => {
            g.circle_stroke((0.5, 0.5), 0.36);
            g.line((0.36, 0.36), (0.64, 0.64));
            g.line((0.64, 0.36), (0.36, 0.64));
        }
        Icon::Info => {
            g.circle_stroke((0.5, 0.5), 0.36);
            g.circle_fill((0.5, 0.32), 0.048, color);
            g.stroked_line((0.5, 0.46), (0.5, 0.71), g.sw * 1.15);
        }
        Icon::Palette => {
            g.circle_stroke((0.5, 0.5), 0.36);
            for i in 0..4 {
                let a = 3.35 + i as f32 * 0.43;
                g.circle_fill((0.5 + 0.22 * a.cos(), 0.5 + 0.22 * a.sin()), 0.045, color);
            }
            g.circle_fill((0.64, 0.64), 0.075, color);
        }
        Icon::ChevronRight => g.path(&[(0.38, 0.20), (0.64, 0.50), (0.38, 0.80)], false),
        Icon::Search => {
            g.circle_stroke((0.43, 0.43), 0.26);
            g.stroked_line((0.62, 0.62), (0.84, 0.84), g.sw * 1.15);
        }
        Icon::Image => {
            g.path(&[(0.14, 0.20), (0.86, 0.20), (0.86, 0.80), (0.14, 0.80)], true);
            g.circle_fill((0.32, 0.36), 0.055, color);
            g.path(&[(0.18, 0.73), (0.43, 0.48), (0.58, 0.63), (0.71, 0.47), (0.82, 0.73)], false);
        }
        Icon::ArrowUp => {
            g.line((0.5, 0.84), (0.5, 0.20));
            g.path(&[(0.30, 0.40), (0.5, 0.19), (0.70, 0.40)], false);
        }
        Icon::Trash => {
            g.line((0.20, 0.28), (0.80, 0.28));
            g.path(&[(0.38, 0.28), (0.42, 0.17), (0.58, 0.17), (0.62, 0.28)], false);
            g.path(&[(0.26, 0.32), (0.30, 0.85), (0.70, 0.85), (0.74, 0.32)], false);
            g.line((0.42, 0.44), (0.42, 0.73));
            g.line((0.58, 0.44), (0.58, 0.73));
        }
        Icon::CloneIcon => {
            let back = g.with_color(color.gamma_multiply(0.55));
            back.path(&[(0.14, 0.14), (0.64, 0.14), (0.64, 0.64), (0.14, 0.64)], true);
            g.path(&[(0.36, 0.36), (0.86, 0.36), (0.86, 0.86), (0.36, 0.86)], true);
        }
        Icon::MoreDots => {
            g.circle_fill((0.22, 0.50), 0.075, color);
            g.circle_fill((0.50, 0.50), 0.075, color);
            g.circle_fill((0.78, 0.50), 0.075, color);
        }
        Icon::Edit => {
            g.path(&[(0.20, 0.80), (0.26, 0.58), (0.66, 0.18), (0.82, 0.34), (0.42, 0.74)], true);
            g.line((0.58, 0.26), (0.74, 0.42));
        }
        Icon::Cube => iso_cube(&g),
        Icon::Fabric => {
            // 原创几何编织卷轴纹章
            g.polygon(&[(0.24, 0.16), (0.80, 0.16), (0.72, 0.76), (0.16, 0.76)], color.gamma_multiply(0.18));
            g.path(&[(0.24, 0.16), (0.80, 0.16), (0.72, 0.76), (0.16, 0.76)], true);
            g.line((0.30, 0.36), (0.70, 0.36));
            g.line((0.28, 0.56), (0.68, 0.56));
            g.line((0.49, 0.24), (0.44, 0.68));
            g.path(&[(0.16, 0.76), (0.26, 0.86), (0.80, 0.86), (0.72, 0.76)], false);
        }
        Icon::Anvil => {
            // 原创几何锻砧纹章
            g.polygon(&[(0.14, 0.28), (0.86, 0.28), (0.74, 0.48), (0.26, 0.48)], color);
            g.polygon(&[(0.34, 0.48), (0.66, 0.48), (0.60, 0.68), (0.40, 0.68)], color.gamma_multiply(0.75));
            g.polygon(&[(0.22, 0.68), (0.78, 0.68), (0.84, 0.82), (0.16, 0.82)], color);
        }
        Icon::Spark => {
            // 原创几何星火棱晶纹章（NeoForge）
            g.star((0.46, 0.48), 0.34, 0.11, 4, 0.0, color);
            g.star((0.76, 0.26), 0.14, 0.045, 4, std::f32::consts::FRAC_PI_4, color.gamma_multiply(0.75));
            g.circle_fill((0.76, 0.74), 0.06, color.gamma_multiply(0.70));
        }
        Icon::Key => {
            g.circle_stroke((0.34, 0.50), 0.18);
            g.line((0.52, 0.50), (0.86, 0.50));
            g.line((0.72, 0.50), (0.72, 0.66));
            g.line((0.84, 0.50), (0.84, 0.64));
        }
        Icon::Terminal => {
            g.path(&[(0.14, 0.20), (0.86, 0.20), (0.86, 0.80), (0.14, 0.80)], true);
            g.path(&[(0.26, 0.38), (0.42, 0.50), (0.26, 0.62)], false);
            g.line((0.48, 0.62), (0.72, 0.62));
        }
        Icon::Shield => {
            g.path(&[(0.50, 0.14), (0.82, 0.26), (0.78, 0.58), (0.50, 0.86), (0.22, 0.58), (0.18, 0.26)], true);
            g.stroked_line((0.36, 0.50), (0.47, 0.61), g.sw * 1.1);
            g.stroked_line((0.47, 0.61), (0.66, 0.38), g.sw * 1.1);
        }
        Icon::Sliders => {
            for (y, cx) in [(0.28, 0.36), (0.50, 0.66), (0.72, 0.44)] {
                g.line((0.16, y), (0.84, y));
                g.circle_fill((cx, y), 0.075, color);
            }
        }
        Icon::Export => {
            g.line((0.50, 0.62), (0.50, 0.18));
            g.path(&[(0.33, 0.34), (0.50, 0.17), (0.67, 0.34)], false);
            g.path(&[(0.20, 0.68), (0.20, 0.84), (0.80, 0.84), (0.80, 0.68)], false);
        }
        Icon::Import => {
            g.line((0.50, 0.18), (0.50, 0.62));
            g.path(&[(0.33, 0.46), (0.50, 0.63), (0.67, 0.46)], false);
            g.path(&[(0.20, 0.68), (0.20, 0.84), (0.80, 0.84), (0.80, 0.68)], false);
        }
    }
}

/// 根据加载器返回专属几何图标。
pub fn loader_icon(loader: LoaderType) -> Icon {
    match loader {
        LoaderType::Vanilla => Icon::Cube,
        LoaderType::Fabric => Icon::Fabric,
        LoaderType::Forge => Icon::Anvil,
        LoaderType::NeoForge => Icon::Spark,
    }
}

/// 加载器语义识别色（在深浅模式下均保持清晰可读）。
pub fn loader_color(loader: LoaderType, p: &Palette) -> Color32 {
    if p.is_dark {
        match loader {
            LoaderType::Vanilla => theme::rgb(0x52, 0xd6, 0x8a),
            LoaderType::Fabric => theme::rgb(0xe8, 0xc7, 0x86),
            LoaderType::Forge => theme::rgb(0x7c, 0xae, 0xff),
            LoaderType::NeoForge => theme::rgb(0xf6, 0x93, 0x5c),
        }
    } else {
        match loader {
            LoaderType::Vanilla => theme::rgb(0x16, 0x85, 0x4e),
            LoaderType::Fabric => theme::rgb(0x9a, 0x6b, 0x16),
            LoaderType::Forge => theme::rgb(0x24, 0x5d, 0xc4),
            LoaderType::NeoForge => theme::rgb(0xc7, 0x52, 0x18),
        }
    }
}

/// 低饱和度插画色：区分加载器主题而不把高对比文字色铺满封面。
pub fn loader_art_tint(loader: LoaderType, p: &Palette) -> Color32 {
    match (loader, p.is_dark) {
        (LoaderType::Vanilla, true) => theme::rgb(0x77,0xa8,0x95),
        (LoaderType::Vanilla, false) => theme::rgb(0x98,0xbb,0xaa),
        (LoaderType::Fabric, true) => theme::rgb(0xb3,0xa1,0x81),
        (LoaderType::Fabric, false) => theme::rgb(0xcd,0xb6,0x90),
        (LoaderType::Forge, true) => theme::rgb(0x88,0xa3,0xc4),
        (LoaderType::Forge, false) => theme::rgb(0xa0,0xb3,0xd0),
        (LoaderType::NeoForge, true) => theme::rgb(0xc0,0x91,0x7e),
        (LoaderType::NeoForge, false) => theme::rgb(0xd1,0xa3,0x92),
    }
}

/// 绘制实例/版本的加载器身份图形徽章（无外框柔和色调底卡 + 专属几何纹章）。
pub fn loader_emblem(
    painter: &Painter,
    rect: Rect,
    loader: LoaderType,
    custom_accent: Option<Color32>,
    p: &Palette,
) {
    if !rect.is_positive() {
        return;
    }
    let tint = custom_accent.unwrap_or_else(|| loader_color(loader, p));
    let bg = theme::blend(p.surface, loader_art_tint(loader, p), if p.is_dark { 0.21 } else { 0.22 });
    let fg = theme::readable_on(bg, tint);
    let r = CornerRadius::same((p.radius.clamp(4.0, 12.0) * 0.8).round() as u8);
    painter.rect_filled(rect, r, bg);
    paint(painter, rect.shrink(rect.width().min(rect.height()) * 0.13), loader_icon(loader), fg);
}

/// Allocates `size` x `size` and paints the icon; returns the Response.
pub fn icon(ui: &mut Ui, kind: Icon, size: f32, color: Color32) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint(ui.painter(), rect, kind, color);
    resp
}

/// 无边框轻量化直接操作（图标 + 文字）：静默态零框线，悬停显露克制色调底板，键盘聚焦绘制清晰焦点环。
pub fn quiet_button(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    enabled: bool,
) -> bool {
    let icon_size = 14.0_f32;
    let gap = if label.is_empty() { 0.0 } else { 5.5 };
    let pad = vec2(if label.is_empty() { 6.0 } else { 6.5 }, 5.0);
    let font_id = TextToken::Button.font_id(ui.ctx());
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x)
    };
    let size = Vec2::new(
        (icon_size + gap + text_w + 2.0 * pad.x).ceil(),
        (icon_size.max(font_id.size) + 2.0 * pad.y).max(28.0).ceil(),
    );
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let accessible = if label.is_empty() { format!("{kind:?}") } else { label.to_owned() };

    let fill = if !enabled {
        Color32::TRANSPARENT
    } else if resp.hovered() {
        p.surface_alt
    } else {
        Color32::TRANSPARENT
    };
    let fg = if !enabled {
        p.faint
    } else if resp.hovered() {
        p.text
    } else {
        p.muted
    };
    let radius = CornerRadius::same((p.radius - 2.0).clamp(4.0, 10.0) as u8);
    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(rect.expand(1.0), radius, Stroke::new(1.6, p.accent), StrokeKind::Outside);
    }

    let ir = Rect::from_min_size(
        pos2(rect.left() + pad.x, rect.center().y - icon_size * 0.5),
        vec2(icon_size, icon_size),
    );
    paint(painter, ir, kind, fg);
    if !label.is_empty() {
        painter.text(
            pos2(ir.right() + gap, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font_id,
            fg,
        );
    }
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, accessible.clone()));
    enabled && resp.clicked()
}

/// Icon + optional text button. `primary` uses p.accent fill + p.accent_text text/icon.
/// Allocates the button rect exactly once with the effective sense and registers accessible text.
pub fn button(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    primary: bool,
    enabled: bool,
) -> bool {
    button_sized(ui, kind, label, p, primary, enabled, 14.5, None)
}

/// 窄列内的紧凑图标按钮：保持完整文本与可访问标签，同时减少内边距避免溢出。
pub fn compact_button(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    primary: bool,
    enabled: bool,
) -> bool {
    button_sized(ui, kind, label, p, primary, enabled, 13.5, Some(vec2(8.0, 5.0)))
}

fn button_sized(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    primary: bool,
    enabled: bool,
    icon_size: f32,
    compact_pad: Option<Vec2>,
) -> bool {
    let gap = if label.is_empty() { 0.0 } else { 6.0 };
    let pad = compact_pad.unwrap_or_else(|| ui.style().spacing.button_padding);
    let font_id = TextToken::Button.font_id(ui.ctx());
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE).size().x)
    };
    let size = Vec2::new(
        (icon_size + gap + text_w + 2.0 * pad.x).ceil(),
        (icon_size.max(font_id.size) + 2.0 * pad.y).ceil(),
    );
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let accessible = if label.is_empty() { format!("{kind:?}") } else { label.to_owned() };

    let fill = if !enabled {
        p.surface_alt
    } else if primary {
        if resp.hovered() { p.accent_hover } else { p.accent }
    } else if resp.hovered() {
        p.surface_elevated
    } else {
        p.surface_alt
    };
    let stroke = if !enabled || primary || p.is_dark {
        Stroke::NONE
    } else if resp.hovered() {
        Stroke::new(0.8, p.border)
    } else {
        Stroke::new(0.8, p.border_subtle)
    };
    let fg = if !enabled {
        p.faint
    } else if primary {
        p.accent_text
    } else {
        p.text
    };
    let radius = CornerRadius::same((p.radius - 2.0).clamp(4.0, 12.0) as u8);
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    if resp.has_focus() {
        painter.rect_stroke(rect.expand(1.5), radius, Stroke::new(1.6, p.accent), StrokeKind::Outside);
    }

    let ir = Rect::from_min_size(
        pos2(rect.left() + pad.x, rect.center().y - icon_size * 0.5),
        vec2(icon_size, icon_size),
    );
    paint(painter, ir, kind, fg);
    if !label.is_empty() {
        painter.text(
            pos2(ir.right() + gap, rect.center().y),
            Align2::LEFT_CENTER,
            label,
            font_id,
            fg,
        );
    }
    let resp = if enabled {
        resp.on_hover_cursor(CursorIcon::PointingHand)
    } else {
        resp
    };
    resp.widget_info(|| WidgetInfo::labeled(Role::Button, enabled, accessible.clone()));
    enabled && resp.clicked()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use startrail_core::model::ThemeMode;

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        crate::ui::theme::install_system_font(&ctx);
        ctx
    }

    #[test]
    fn paint_all_icons_without_panic() {
        let ctx = test_ctx();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(900.0, 700.0)));
        let mut out = ctx.run_ui(input, |ui| {
            let p = theme::for_mode(ThemeMode::Dark);
            for &kind in &Icon::ALL {
                for size in [12.0_f32, 18.0, 28.0] {
                    let r = Rect::from_min_size(ui.cursor().min, vec2(size, size));
                    paint(ui.painter(), r, kind, p.accent);
                    icon(ui, kind, size, p.text);
                }
                let _ = button(ui, kind, "测试", &p, true, true);
                let _ = button(ui, kind, "", &p, false, false);
            }
            for loader in [LoaderType::Vanilla, LoaderType::Fabric, LoaderType::Forge, LoaderType::NeoForge] {
                let r = Rect::from_min_size(pos2(10.0, 10.0), vec2(36.0, 36.0));
                loader_emblem(ui.painter(), r, loader, None, &p);
            }
            paint(ui.painter(), Rect::NOTHING, Icon::Brand, p.accent);
        });
        out.textures_delta.clear();
    }

    #[test]
    fn brand_is_distinct_star_trail_emblem() {
        let ctx = test_ctx();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(200.0, 200.0)));
        let mut out = ctx.run_ui(input, |ui| {
            paint(
                ui.painter(),
                Rect::from_min_size(pos2(10.0, 10.0), vec2(32.0, 32.0)),
                Icon::Brand,
                Color32::WHITE,
            );
        });
        out.textures_delta.clear();
        let shapes: Vec<_> = out
            .shapes
            .iter()
            .map(|cs| &cs.shape)
            .filter(|s| !matches!(s, Shape::Rect(_)))
            .collect();
        assert!(shapes.len() >= 4, "brand should contain outer arc, inner arc, dot and star");
    }

    #[test]
    fn all_icons_tessellate_to_finite_vertices() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        for size in [12.0_f32, 18.0, 28.0] {
            let rect = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 4000.0));
            let mut out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(rect), ..Default::default() },
                |ui| {
                    for &kind in &Icon::ALL {
                        let (r, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
                        paint(ui.painter(), r, kind, p.accent);
                    }
                },
            );
            out.textures_delta.clear();
            for cp in ctx.tessellate(out.shapes, 1.0) {
                if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                    assert!(mesh.is_valid());
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite(), "non-finite icon vertex {:?}", v.pos);
                    }
                }
            }
        }
    }

    #[test]
    fn button_has_single_hit_rect_and_accessible_label() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(400.0, 300.0));
        let center = pos2(50.0, 20.0);
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(center));
        let mut warmup = ctx.run_ui(input.clone(), |ui| { button(ui, Icon::Play, "启动游戏", &p, true, true); });
        warmup.textures_delta.clear();
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut out = ctx.run_ui(input, |ui| { button(ui, Icon::Play, "启动游戏", &p, true, true); });
        out.textures_delta.clear();
        let clicks: Vec<_> = out.platform_output.events.iter().filter(|e| matches!(e, egui::output::OutputEvent::Clicked(_))).collect();
        assert_eq!(clicks.len(), 1, "one allocation must produce exactly one click event");
        assert!(clicks.iter().any(|e| matches!(e, egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("启动游戏"))),
            "button must expose accessible text");
    }

    #[test]
    fn quiet_button_has_accessible_label_and_click_target() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Light);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(320.0, 120.0));
        let center = pos2(36.0, 16.0);
        let mut input = egui::RawInput { screen_rect: Some(rect), ..Default::default() };
        input.events.push(egui::Event::PointerMoved(center));
        let mut warmup = ctx.run_ui(input.clone(), |ui| { quiet_button(ui, Icon::Edit, "编辑实例", &p, true); });
        warmup.textures_delta.clear();
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: true,
            modifiers: Default::default(),
        });
        input.events.push(egui::Event::PointerButton {
            pos: center,
            button: egui::PointerButton::Primary,
            pressed: false,
            modifiers: Default::default(),
        });
        let mut clicked = false;
        let mut out = ctx.run_ui(input, |ui| {
            clicked = quiet_button(ui, Icon::Edit, "编辑实例", &p, true);
        });
        out.textures_delta.clear();
        assert!(clicked);
        assert!(out.platform_output.events.iter().any(|e| matches!(
            e,
            egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("编辑实例")
        )));
    }
}
