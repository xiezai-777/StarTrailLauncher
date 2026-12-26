//! StarTrail R9 原创原生矢量图标家族与加载器图形徽章。
//!
//! 设计原则：
//! - 统一 24×24 逻辑视图栅格（有效视觉区 2..22，光学对齐，零第三方图标/字体/Emoji 拼凑）。
//! - 原生 SVG 风格路径几何引擎（支持圆角折线、二次/三次贝塞尔、圆弧、真圆角端帽与圆角转折），
//!   直接编译为 egui Painter 抗锯齿图元，零重量级 SVG 渲染器依赖。
//! - 支持标准描边态（`IconStyle::Outline`）与选中强调填充态（`IconStyle::Filled`），
//!   在深/浅主题、磨砂表面与自定义壁纸上均保持高对比度。

use crate::ui::theme::typography::TextToken;
use crate::ui::theme::{self, Palette};
use egui::epaint::PathShape;
use egui::{
    Align2, Color32, CornerRadius, CursorIcon, Painter, Pos2, Rect, Role, Sense, Shape, Stroke,
    StrokeKind, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use startrail_core::model::LoaderType;
use std::f32::consts::{FRAC_PI_2, FRAC_PI_4, PI, TAU};
use std::sync::Arc;

/// 24 单位标准逻辑画布边长（等效 SVG `viewBox="0 0 24 24"`）。
const GRID: f32 = 24.0;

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
        Icon::Brand,
        Icon::Star,
        Icon::Sun,
        Icon::Moon,
        Icon::Home,
        Icon::Download,
        Icon::Versions,
        Icon::Logs,
        Icon::Settings,
        Icon::Refresh,
        Icon::Empty,
        Icon::Play,
        Icon::Stop,
        Icon::Plus,
        Icon::Close,
        Icon::Folder,
        Icon::File,
        Icon::User,
        Icon::Check,
        Icon::Warn,
        Icon::Error,
        Icon::Info,
        Icon::Palette,
        Icon::ChevronRight,
        Icon::Search,
        Icon::Image,
        Icon::ArrowUp,
        Icon::Trash,
        Icon::CloneIcon,
        Icon::MoreDots,
        Icon::Edit,
        Icon::Cube,
        Icon::Fabric,
        Icon::Anvil,
        Icon::Spark,
        Icon::Key,
        Icon::Terminal,
        Icon::Shield,
        Icon::Sliders,
        Icon::Export,
        Icon::Import,
    ];
}

/// 图标绘制语义形态：标准描边态 vs 选中填充强调态。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[allow(dead_code)]
pub enum IconStyle {
    /// 现代 24px 栅格圆角描边形态（未选中 / 默认交互）。
    Outline,
    /// 选中强调形态：叠加主色双色调填充或实心强调层，保留清晰轮廓与内部细节对比。
    Filled,
}

/// 轻量级 24×24 SVG 路径构造器（无堆分配冗余，直接离散化为平滑折线点列）。
struct SvgPath {
    pts: Vec<(f32, f32)>,
}

impl SvgPath {
    fn new(capacity: usize) -> Self {
        Self {
            pts: Vec::with_capacity(capacity),
        }
    }

    fn move_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.pts.push((x, y));
        self
    }

    fn line_to(&mut self, x: f32, y: f32) -> &mut Self {
        self.pts.push((x, y));
        self
    }

    #[allow(dead_code)]
    fn quad_to(&mut self, cx: f32, cy: f32, x: f32, y: f32, steps: usize) -> &mut Self {
        let Some(&(x0, y0)) = self.pts.last() else {
            self.pts.push((x, y));
            return self;
        };
        let steps = steps.max(2);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let mt = 1.0 - t;
            let px = mt * mt * x0 + 2.0 * mt * t * cx + t * t * x;
            let py = mt * mt * y0 + 2.0 * mt * t * cy + t * t * y;
            self.pts.push((px, py));
        }
        self
    }

    fn cubic_to(
        &mut self,
        c1x: f32,
        c1y: f32,
        c2x: f32,
        c2y: f32,
        x: f32,
        y: f32,
        steps: usize,
    ) -> &mut Self {
        let Some(&(x0, y0)) = self.pts.last() else {
            self.pts.push((x, y));
            return self;
        };
        let steps = steps.max(3);
        for i in 1..=steps {
            let t = i as f32 / steps as f32;
            let mt = 1.0 - t;
            let mt2 = mt * mt;
            let t2 = t * t;
            let px = mt2 * mt * x0 + 3.0 * mt2 * t * c1x + 3.0 * mt * t2 * c2x + t2 * t * x;
            let py = mt2 * mt * y0 + 3.0 * mt2 * t * c1y + 3.0 * mt * t2 * c2y + t2 * t * y;
            self.pts.push((px, py));
        }
        self
    }

    fn points(&self) -> &[(f32, f32)] {
        &self.pts
    }
}

/// 将带锐角的折线或多边形自动倒圆（等效 SVG `stroke-linejoin="round"` 与平滑圆角拐点）。
/// 若输入为凸多边形，倒圆结果数学上仍严格为凸多边形。
fn fillet_points(pts: &[(f32, f32)], radius: f32, closed: bool) -> Vec<(f32, f32)> {
    let n = pts.len();
    if n < 3 || radius <= 1e-4 {
        return pts.to_vec();
    }
    let mut out = Vec::with_capacity(n * 6);
    for i in 0..n {
        if !closed && (i == 0 || i == n - 1) {
            out.push(pts[i]);
            continue;
        }
        let prev = pts[(i + n - 1) % n];
        let curr = pts[i];
        let next = pts[(i + 1) % n];
        let ux = prev.0 - curr.0;
        let uy = prev.1 - curr.1;
        let lu = (ux * ux + uy * uy).sqrt();
        let vx = next.0 - curr.0;
        let vy = next.1 - curr.1;
        let lv = (vx * vx + vy * vy).sqrt();
        if lu < 1e-4 || lv < 1e-4 {
            out.push(curr);
            continue;
        }
        let dot = (ux * vx + uy * vy) / (lu * lv);
        if dot < -0.998 {
            out.push(curr);
            continue;
        }
        let d = radius.min(lu * 0.44).min(lv * 0.44);
        if d < 1e-3 {
            out.push(curr);
            continue;
        }
        let p0 = (curr.0 + ux / lu * d, curr.1 + uy / lu * d);
        let p2 = (curr.0 + vx / lv * d, curr.1 + vy / lv * d);
        const SUBDIV: usize = 5;
        for step in 0..=SUBDIV {
            let t = step as f32 / SUBDIV as f32;
            let mt = 1.0 - t;
            out.push((
                mt * mt * p0.0 + 2.0 * mt * t * curr.0 + t * t * p2.0,
                mt * mt * p0.1 + 2.0 * mt * t * curr.1 + t * t * p2.1,
            ));
        }
    }
    out
}

/// 生成 24×24 栅格上的精确浮点圆角矩形轮廓（避免小尺寸整数圆角跳变）。
fn rounded_rect_pts(x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) -> Vec<(f32, f32)> {
    let w = (x1 - x0).max(0.0);
    let h = (y1 - y0).max(0.0);
    let r = radius.clamp(0.0, (w * 0.5).min(h * 0.5));
    if r <= 1e-3 {
        return vec![(x0, y0), (x1, y0), (x1, y1), (x0, y1)];
    }
    const STEPS: usize = 5;
    let corners = [
        (x1 - r, y0 + r, -FRAC_PI_2, 0.0),
        (x1 - r, y1 - r, 0.0, FRAC_PI_2),
        (x0 + r, y1 - r, FRAC_PI_2, PI),
        (x0 + r, y0 + r, PI, PI + FRAC_PI_2),
    ];
    let mut pts = Vec::with_capacity(4 * (STEPS + 1));
    for (cx, cy, a0, a1) in corners {
        for i in 0..=STEPS {
            let a = a0 + (a1 - a0) * (i as f32 / STEPS as f32);
            pts.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    pts
}

/// 去除相邻重合点与非有限点，保证所有传给 epaint 的路径顶点严格有限且无零长度段。
fn clean_screen_pts(raw: Vec<Pos2>, closed: bool) -> Vec<Pos2> {
    let mut out: Vec<Pos2> = Vec::with_capacity(raw.len());
    for p in raw {
        if !p.x.is_finite() || !p.y.is_finite() {
            continue;
        }
        if let Some(&last) = out.last() {
            let dx = p.x - last.x;
            let dy = p.y - last.y;
            if dx * dx + dy * dy < 1e-4 {
                continue;
            }
        }
        out.push(p);
    }
    if closed && out.len() >= 2 {
        let first = out[0];
        let last = *out.last().unwrap();
        let dx = first.x - last.x;
        let dy = first.y - last.y;
        if dx * dx + dy * dy < 1e-4 {
            out.pop();
        }
    }
    out
}

/// 24×24 矢量图标渲染上下文：将逻辑坐标精确映射至目标矩形中央正方形，
/// 提供光学补偿线宽、真圆角端帽胶囊线段、平滑圆角折线与双色调填充辅助。
#[derive(Clone)]
struct Canvas {
    painter: Painter,
    origin: Pos2,
    scale: f32,
    sw: f32,
    color: Color32,
    filled: bool,
}

impl Canvas {
    fn new(painter: &Painter, rect: Rect, color: Color32, style: IconStyle) -> Self {
        let side = rect.width().min(rect.height()).max(1.0);
        let scale = side / GRID;
        let filled = style == IconStyle::Filled;
        // 24px 基准 1.85u 描边，小字号（12..20px）线性光学补偿，大尺寸平滑放大。
        let base_sw = (0.72 + side * 0.048)
            .max(scale * 1.85)
            .clamp(1.25, 3.4)
            .min(side * 0.22);
        let sw = if filled { base_sw * 1.05 } else { base_sw };
        let origin = pos2(rect.center().x - side * 0.5, rect.center().y - side * 0.5);
        Self {
            painter: painter.clone(),
            origin,
            scale,
            sw,
            color,
            filled,
        }
    }

    #[inline]
    fn pt(&self, x: f32, y: f32) -> Pos2 {
        pos2(self.origin.x + x * self.scale, self.origin.y + y * self.scale)
    }

    #[inline]
    fn r(&self, grid_len: f32) -> f32 {
        (grid_len * self.scale).max(0.25)
    }

    #[inline]
    fn duotone_fill(&self, strength: f32) -> Color32 {
        self.color.gamma_multiply(strength)
    }

    fn with_color(&self, color: Color32) -> Self {
        Self {
            color,
            ..self.clone()
        }
    }

    /// 精确 SVG `stroke-linecap="round"` 胶囊线段（单一凸多边形，半透明色亦无端帽叠色伪影）。
    fn line(&self, a: (f32, f32), b: (f32, f32)) {
        self.line_w(a, b, self.sw);
    }

    fn line_w(&self, a: (f32, f32), b: (f32, f32), width: f32) {
        self.capsule_pts(self.pt(a.0, a.1), self.pt(b.0, b.1), width, self.color);
    }

    fn capsule_pts(&self, p0: Pos2, p1: Pos2, width: f32, color: Color32) {
        let r = (width * 0.5).max(0.25);
        let dx = p1.x - p0.x;
        let dy = p1.y - p0.y;
        let dist = (dx * dx + dy * dy).sqrt();
        if !dist.is_finite() || dist < 1e-3 {
            self.painter.circle_filled(p0, r, color);
            return;
        }
        let angle = dy.atan2(dx);
        const CAP_STEPS: usize = 7;
        let mut pts = Vec::with_capacity((CAP_STEPS + 1) * 2);
        for i in 0..=CAP_STEPS {
            let a = angle - FRAC_PI_2 + PI * (i as f32 / CAP_STEPS as f32);
            pts.push(pos2(p1.x + r * a.cos(), p1.y + r * a.sin()));
        }
        for i in 0..=CAP_STEPS {
            let a = angle + FRAC_PI_2 + PI * (i as f32 / CAP_STEPS as f32);
            pts.push(pos2(p0.x + r * a.cos(), p0.y + r * a.sin()));
        }
        self.painter
            .add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }

    /// 半透明开放路径的外凸半圆端帽（与 PathShape::line 齐平相接，避免半透明叠加暗斑）。
    fn half_cap(&self, tip: Pos2, toward_prev: Pos2, width: f32, color: Color32) {
        let r = (width * 0.5).max(0.25);
        let ox = tip.x - toward_prev.x;
        let oy = tip.y - toward_prev.y;
        let d = (ox * ox + oy * oy).sqrt();
        if !d.is_finite() || d < 1e-4 {
            return;
        }
        let angle = oy.atan2(ox);
        const STEPS: usize = 7;
        let pts: Vec<Pos2> = (0..=STEPS)
            .map(|i| {
                let a = angle - FRAC_PI_2 + PI * (i as f32 / STEPS as f32);
                pos2(tip.x + r * a.cos(), tip.y + r * a.sin())
            })
            .collect();
        self.painter
            .add(Shape::convex_polygon(pts, color, Stroke::NONE));
    }

    /// 开放平滑曲线描边，自动附加圆角端帽。
    fn stroke_open(&self, grid_pts: &[(f32, f32)], width: f32) {
        let screen: Vec<Pos2> = grid_pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        let pts = clean_screen_pts(screen, false);
        match pts.len() {
            0 => {}
            1 => {
                self.painter.circle_filled(pts[0], (width * 0.5).max(0.25), self.color);
            },
            2 => self.capsule_pts(pts[0], pts[1], width, self.color),
            n => {
                self.painter.add(Shape::Path(PathShape::line(
                    pts.clone(),
                    Stroke::new(width, self.color),
                )));
                if self.color.a() == 255 {
                    let r = (width * 0.5).max(0.25);
                    self.painter.circle_filled(pts[0], r, self.color);
                    self.painter.circle_filled(pts[n - 1], r, self.color);
                } else {
                    self.half_cap(pts[0], pts[1], width, self.color);
                    self.half_cap(pts[n - 1], pts[n - 2], width, self.color);
                }
            }
        }
    }

    /// 闭合平滑轮廓描边。
    fn stroke_closed(&self, grid_pts: &[(f32, f32)], width: f32) {
        let screen: Vec<Pos2> = grid_pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        let pts = clean_screen_pts(screen, true);
        if pts.len() >= 3 {
            self.painter.add(Shape::Path(PathShape::closed_line(
                pts,
                Stroke::new(width, self.color),
            )));
        }
    }

    /// 倒圆折线描边（自动圆角转折 + 开放端圆角端帽）。
    fn stroke_rounded(&self, pts: &[(f32, f32)], radius: f32, closed: bool) {
        self.stroke_rounded_w(pts, radius, closed, self.sw);
    }

    fn stroke_rounded_w(&self, pts: &[(f32, f32)], radius: f32, closed: bool, width: f32) {
        let smooth = fillet_points(pts, radius, closed);
        if closed {
            self.stroke_closed(&smooth, width);
        } else {
            self.stroke_open(&smooth, width);
        }
    }

    /// 严格凸多边形抗锯齿填充。
    fn fill_convex(&self, grid_pts: &[(f32, f32)], color: Color32) {
        let screen: Vec<Pos2> = grid_pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        let pts = clean_screen_pts(screen, true);
        if pts.len() >= 3 {
            self.painter
                .add(Shape::convex_polygon(pts, color, Stroke::NONE));
        }
    }

    /// 倒圆凸多边形填充（输入须为凸多边形）。
    fn fill_rounded_convex(&self, pts: &[(f32, f32)], radius: f32, color: Color32) {
        let smooth = fillet_points(pts, radius, true);
        self.fill_convex(&smooth, color);
    }

    /// 星形可见域三角扇填充（用于任意星形凸/非凸闭合轮廓，零重叠且保证 Mesh 合法）。
    fn fill_star_fan(&self, center: (f32, f32), grid_pts: &[(f32, f32)], color: Color32) {
        let screen: Vec<Pos2> = grid_pts.iter().map(|&(x, y)| self.pt(x, y)).collect();
        let pts = clean_screen_pts(screen, true);
        if pts.len() < 3 {
            return;
        }
        let mut mesh = egui::Mesh::default();
        mesh.colored_vertex(self.pt(center.0, center.1), color);
        for &p in &pts {
            mesh.colored_vertex(p, color);
        }
        let n = pts.len() as u32;
        for i in 0..n {
            mesh.add_triangle(0, 1 + i, 1 + (i + 1) % n);
        }
        self.painter.add(Shape::Mesh(Arc::new(mesh)));
    }

    /// 精确圆角矩形描边与填充。
    fn rounded_rect_stroke(&self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32) {
        let pts = rounded_rect_pts(x0, y0, x1, y1, radius);
        self.stroke_closed(&pts, self.sw);
    }

    fn rounded_rect_fill(&self, x0: f32, y0: f32, x1: f32, y1: f32, radius: f32, color: Color32) {
        let pts = rounded_rect_pts(x0, y0, x1, y1, radius);
        self.fill_convex(&pts, color);
    }

    /// 实心圆与描边圆。
    fn circle_fill(&self, c: (f32, f32), radius: f32, color: Color32) {
        self.painter.circle_filled(self.pt(c.0, c.1), self.r(radius), color);
    }

    fn circle_stroke(&self, c: (f32, f32), radius: f32) {
        self.painter.circle_stroke(
            self.pt(c.0, c.1),
            self.r(radius),
            Stroke::new(self.sw, self.color),
        );
    }

    /// 圆角端帽圆弧描边。
    fn arc(&self, c: (f32, f32), radius: f32, a0: f32, a1: f32, steps: usize, width: f32) {
        let steps = steps.max(4);
        let pts: Vec<(f32, f32)> = (0..=steps)
            .map(|i| {
                let a = a0 + (a1 - a0) * (i as f32 / steps as f32);
                (c.0 + radius * a.cos(), c.1 + radius * a.sin())
            })
            .collect();
        self.stroke_open(&pts, width);
    }

    /// 原创内凹流线四芒星（用于星轨领航星与星火徽章）。
    fn sparkle4(&self, c: (f32, f32), outer: f32, inner: f32, rot: f32, color: Color32) {
        const STEPS: usize = 64;
        let mut pts = Vec::with_capacity(STEPS);
        for i in 0..STEPS {
            let theta = rot + TAU * (i as f32 / STEPS as f32);
            let w = 1.0 - (2.0 * (theta - rot)).sin().abs();
            let r = inner + (outer - inner) * w.powf(1.85);
            pts.push((c.0 + r * theta.cos(), c.1 + r * theta.sin()));
        }
        self.fill_star_fan(c, &pts, color);
    }

    /// 正 n 芒几何星轮廓（支持轻微圆化角点，兼顾描边与实心填充）。
    fn regular_star_pts(c: (f32, f32), outer: f32, inner: f32, n: usize, rot: f32) -> Vec<(f32, f32)> {
        let mut pts = Vec::with_capacity(n * 2);
        for i in 0..(n * 2) {
            let r = if i % 2 == 0 { outer } else { inner };
            let a = rot + PI * (i as f32) / (n as f32);
            pts.push((c.0 + r * a.cos(), c.1 + r * a.sin()));
        }
        pts
    }
}

/// 原创「星轨 StarTrail」体素方晶、单环斜倾星轨与领航四芒星徽标：
/// 以无外描边、无渐变的纯净三面体素方块为核心，环绕一条连续斜倾椭圆轨道并由右上领航星收束，
/// 在 16px / 24px 尺寸下均保持鲜明紧凑的体素启动器身份识别。
fn draw_brand(c: &Canvas) {
    // 1) 等轴测三面体素方晶（以整块六边形底面打底再叠左/顶面，消除抗锯齿接缝，无额外描边与渐变）
    let cube_cx = 11.2_f32;
    let cube_cy = 11.7_f32;
    let dx = 4.25_f32;
    let dy = 2.45_f32;
    let r = 4.9_f32;

    let center = (cube_cx, cube_cy);
    let top_v = (cube_cx, cube_cy - r);
    let tr_v = (cube_cx + dx, cube_cy - dy);
    let br_v = (cube_cx + dx, cube_cy + dy);
    let bot_v = (cube_cx, cube_cy + r);
    let bl_v = (cube_cx - dx, cube_cy + dy);
    let tl_v = (cube_cx - dx, cube_cy - dy);

    let (a_base, a_left_over, a_top_over) = if c.filled {
        (0.36, 0.46, 0.94)
    } else {
        (0.28, 0.42, 0.86)
    };
    let hex = [top_v, tr_v, br_v, bot_v, bl_v, tl_v];
    let left_face = [tl_v, center, bot_v, bl_v];
    let top_face = [top_v, tr_v, center, tl_v];

    c.fill_convex(&hex, c.duotone_fill(a_base));
    c.fill_convex(&left_face, c.duotone_fill(a_left_over));
    c.fill_convex(&top_face, c.duotone_fill(a_top_over));

    // 2) 单条连续斜倾椭圆星轨（非正圆，自方晶左侧负空间自然旋出，托绕前下方跃升至右上领航星）
    let (ox, oy) = (11.6_f32, 12.7_f32);
    let rx = 9.7_f32;
    let ry = 5.4_f32;
    let tilt = -0.52_f32;
    let (sin_tilt, cos_tilt) = tilt.sin_cos();
    let t_start = 4.08_f32;
    let t_end = -0.35_f32;
    const ORBIT_STEPS: usize = 40;
    let mut orbit = Vec::with_capacity(ORBIT_STEPS + 1);
    for i in 0..=ORBIT_STEPS {
        let frac = i as f32 / ORBIT_STEPS as f32;
        let theta = t_start + (t_end - t_start) * frac;
        let lx = rx * theta.cos();
        let ly = ry * theta.sin();
        orbit.push((
            ox + lx * cos_tilt - ly * sin_tilt,
            oy + lx * sin_tilt + ly * cos_tilt,
        ));
    }
    let orbit_sw = if c.filled { c.sw * 1.04 } else { c.sw };
    c.stroke_open(&orbit, orbit_sw);

    // 3) 轨道前端简约领航四芒星
    if let Some(&star_pos) = orbit.last() {
        c.sparkle4(star_pos, 3.30, 0.92, 0.0, c.color);
    }
}

/// 现代 45° 斜倾新月（精确双圆弧交点解析解，描边态零尖角溢出，选中态双色条带填充）。
fn draw_moon(c: &Canvas) {
    let (c1x, c1y, r1) = (12.0_f32, 12.0_f32, 8.4_f32);
    let (c2x, c2y, r2) = (15.4_f32, 8.6_f32, 6.8_f32);
    let dx = c2x - c1x;
    let dy = c2y - c1y;
    let d = (dx * dx + dy * dy).sqrt();
    let phi = dy.atan2(dx);
    let cos_alpha = ((r1 * r1 + d * d - r2 * r2) / (2.0 * r1 * d)).clamp(-1.0, 1.0);
    let alpha = cos_alpha.acos();
    let cos_beta = ((r2 * r2 + d * d - r1 * r1) / (2.0 * r2 * d)).clamp(-1.0, 1.0);
    let beta = cos_beta.acos();

    let a_bot = phi + alpha;
    let a_top = phi - alpha + TAU;
    let b_bot = phi + PI - beta;
    let b_top = phi + PI + beta;

    const STEPS: usize = 20;
    let outer: Vec<(f32, f32)> = (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let a = a_bot + (a_top - a_bot) * t;
            (c1x + r1 * a.cos(), c1y + r1 * a.sin())
        })
        .collect();
    let inner: Vec<(f32, f32)> = (0..=STEPS)
        .map(|i| {
            let t = i as f32 / STEPS as f32;
            let b = b_bot + (b_top - b_bot) * t;
            (c2x + r2 * b.cos(), c2y + r2 * b.sin())
        })
        .collect();

    let fill_strength = if c.filled { 0.42 } else { 0.16 };
    let mut mesh = egui::Mesh::default();
    let fill_col = c.duotone_fill(fill_strength);
    for i in 0..=STEPS {
        mesh.colored_vertex(c.pt(outer[i].0, outer[i].1), fill_col);
        mesh.colored_vertex(c.pt(inner[i].0, inner[i].1), fill_col);
    }
    for i in 0..STEPS {
        let a = (i * 2) as u32;
        mesh.add_triangle(a, a + 1, a + 2);
        mesh.add_triangle(a + 2, a + 1, a + 3);
    }
    c.painter.add(Shape::Mesh(Arc::new(mesh)));

    // 以两段相接的圆端弧描边，彻底消除新月尖端斜接刺突
    c.stroke_open(&outer, c.sw);
    c.stroke_open(&inner, c.sw);
}

/// 现代等轴测三面体素方块（实例导航 / 原版 Minecraft 身份标记）。
fn draw_cube(c: &Canvas) {
    let top = [(12.0, 2.8), (20.0, 7.4), (12.0, 12.0), (4.0, 7.4)];
    let left = [(4.0, 7.4), (12.0, 12.0), (12.0, 21.2), (4.0, 16.6)];
    let right = [(12.0, 12.0), (20.0, 7.4), (20.0, 16.6), (12.0, 21.2)];
    let (a_top, a_left, a_right) = if c.filled {
        (0.46, 0.28, 0.15)
    } else {
        (0.20, 0.10, 0.04)
    };
    c.fill_convex(&top, c.duotone_fill(a_top));
    c.fill_convex(&left, c.duotone_fill(a_left));
    c.fill_convex(&right, c.duotone_fill(a_right));

    let hex = [
        (12.0, 2.8),
        (20.0, 7.4),
        (20.0, 16.6),
        (12.0, 21.2),
        (4.0, 16.6),
        (4.0, 7.4),
    ];
    c.stroke_rounded(&hex, 1.5, true);
    let inner_w = c.sw * 0.94;
    c.line_w((12.0, 12.0), (4.5, 7.7), inner_w);
    c.line_w((12.0, 12.0), (19.5, 7.7), inner_w);
    c.line_w((12.0, 12.0), (12.0, 20.6), inner_w);
}

/// 精密连续 6 齿平滑齿轮（在 12..36px 下均清晰透气，零零碎短棍伪影）。
fn draw_settings(c: &Canvas) {
    let (cx, cy) = (12.0_f32, 12.0_f32);
    let r_out = 9.3_f32;
    let r_in = 6.6_f32;
    let r_hole = 3.1_f32;

    let mut raw = Vec::with_capacity(24);
    for i in 0..6 {
        let base = -FRAC_PI_2 + i as f32 * (TAU / 6.0);
        for (da, r) in [(-0.30, r_in), (-0.16, r_out), (0.16, r_out), (0.30, r_in)] {
            let a = base + da;
            raw.push((cx + r * a.cos(), cy + r * a.sin()));
        }
    }
    let smooth = fillet_points(&raw, 1.05, true);

    if c.filled && smooth.len() >= 3 {
        // 环状条带网格：精确留空中心轴孔，呈现高级双色齿轮体
        let fill_col = c.duotone_fill(0.26);
        let mut mesh = egui::Mesh::default();
        let n = smooth.len();
        for &(gx, gy) in &smooth {
            let a = (gy - cy).atan2(gx - cx);
            let ix = cx + r_hole * a.cos();
            let iy = cy + r_hole * a.sin();
            mesh.colored_vertex(c.pt(gx, gy), fill_col);
            mesh.colored_vertex(c.pt(ix, iy), fill_col);
        }
        for i in 0..n {
            let a = (i * 2) as u32;
            let b = (((i + 1) % n) * 2) as u32;
            mesh.add_triangle(a, a + 1, b);
            mesh.add_triangle(b, a + 1, b + 1);
        }
        c.painter.add(Shape::Mesh(Arc::new(mesh)));
    }

    c.stroke_closed(&smooth, c.sw);
    c.circle_stroke((cx, cy), r_hole);
}

/// 现代平滑调色盘（带有机拇指凹槽与 4 枚均匀色点）。
fn draw_palette(c: &Canvas) {
    let (cx, cy) = (12.0_f32, 12.0_f32);
    const STEPS: usize = 48;
    let mut pts = Vec::with_capacity(STEPS);
    for i in 0..STEPS {
        let a = TAU * (i as f32 / STEPS as f32);
        let da = ((a - 0.72 + PI).rem_euclid(TAU) - PI).abs();
        let indent = if da < 0.78 {
            let k = 0.5 * (1.0 + (da * PI / 0.78).cos());
            2.5 * k * k
        } else {
            0.0
        };
        let r = 8.8 - indent;
        pts.push((cx + r * a.cos(), cy + r * a.sin()));
    }
    if c.filled {
        c.fill_star_fan((cx, cy), &pts, c.duotone_fill(0.22));
    }
    c.stroke_closed(&pts, c.sw);
    for a in [2.42_f32, 3.22, 4.04, 4.88] {
        c.circle_fill((cx + 5.0 * a.cos(), cy + 5.0 * a.sin()), 1.25, c.color);
    }
}

/// 刷新双曲箭头（圆弧切向精确对齐圆角箭头，无突兀三角形块）。
fn draw_refresh(c: &Canvas) {
    let (cx, cy, r) = (12.0_f32, 12.0_f32, 7.6_f32);
    let a0 = 0.64_f32;
    let a1 = TAU - 0.54_f32;
    if c.filled {
        c.circle_fill((cx, cy), 8.8, c.duotone_fill(0.16));
    }
    c.arc((cx, cy), r, a0, a1, 28, c.sw);

    let ex = cx + r * a1.cos();
    let ey = cy + r * a1.sin();
    // 顺时针前进切向 = (-sin(a1), cos(a1))，反方向回退绘制两翼
    let back_x = a1.sin();
    let back_y = -a1.cos();
    let wing_len = 3.7_f32;
    let spread = 0.72_f32;
    let rot = |ang: f32| {
        let (s, cs) = ang.sin_cos();
        (
            ex + (back_x * cs - back_y * s) * wing_len,
            ey + (back_x * s + back_y * cs) * wing_len,
        )
    };
    let w1 = rot(spread);
    let w2 = rot(-spread);
    c.stroke_rounded(&[w1, (ex, ey), w2], 0.5, false);
}

/// 绘制指定样式的现代原生矢量图标（自动适配 24×24 光学栅格）。
#[allow(dead_code)]
pub fn paint_styled(
    painter: &Painter,
    rect: Rect,
    icon: Icon,
    color: Color32,
    style: IconStyle,
) {
    if !rect.is_positive() || !rect.width().is_finite() || !rect.height().is_finite() {
        return;
    }
    let c = Canvas::new(painter, rect, color, style);
    match icon {
        Icon::Brand => draw_brand(&c),
        Icon::Star => {
            let pts = Canvas::regular_star_pts((12.0, 12.4), 9.0, 4.1, 5, -FRAC_PI_2);
            let smooth = fillet_points(&pts, 0.75, true);
            if c.filled {
                c.fill_star_fan((12.0, 12.4), &smooth, color);
            } else {
                c.fill_star_fan((12.0, 12.4), &smooth, c.duotone_fill(0.16));
                c.stroke_closed(&smooth, c.sw);
            }
        }
        Icon::Sun => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 4.1, c.duotone_fill(0.32));
            }
            c.circle_stroke((12.0, 12.0), 4.0);
            for i in 0..8 {
                let a = i as f32 * TAU / 8.0;
                c.line(
                    (12.0 + 6.6 * a.cos(), 12.0 + 6.6 * a.sin()),
                    (12.0 + 9.4 * a.cos(), 12.0 + 9.4 * a.sin()),
                );
            }
        }
        Icon::Moon => draw_moon(&c),
        Icon::Home => {
            if c.filled {
                let hull = [
                    (5.2, 9.5),
                    (12.0, 3.6),
                    (18.8, 9.5),
                    (18.8, 20.2),
                    (5.2, 20.2),
                ];
                c.fill_rounded_convex(&hull, 1.8, c.duotone_fill(0.24));
                let mut door_fill = SvgPath::new(14);
                door_fill
                    .move_to(9.6, 20.2)
                    .line_to(9.6, 15.8)
                    .quad_to(9.6, 14.3, 11.1, 14.3, 4)
                    .line_to(12.9, 14.3)
                    .quad_to(14.4, 14.3, 14.4, 15.8, 4)
                    .line_to(14.4, 20.2);
                c.fill_convex(door_fill.points(), c.duotone_fill(0.26));
            }
            // 舒展屋檐 + 底部圆角墙体 + 拱门入口
            c.stroke_rounded(&[(3.0, 10.7), (12.0, 3.2), (21.0, 10.7)], 1.6, false);
            c.stroke_rounded(
                &[(5.2, 9.5), (5.2, 20.2), (18.8, 20.2), (18.8, 9.5)],
                2.2,
                false,
            );
            c.stroke_rounded(
                &[(9.6, 20.2), (9.6, 14.3), (14.4, 14.3), (14.4, 20.2)],
                1.5,
                false,
            );
        }
        Icon::Download => {
            if c.filled {
                c.rounded_rect_fill(4.2, 15.6, 19.8, 19.8, 2.0, c.duotone_fill(0.24));
                c.fill_rounded_convex(
                    &[(7.8, 11.2), (16.2, 11.2), (12.0, 15.4)],
                    0.6,
                    c.duotone_fill(0.28),
                );
            }
            c.line((12.0, 3.4), (12.0, 15.0));
            c.stroke_rounded(&[(7.4, 10.6), (12.0, 15.2), (16.6, 10.6)], 0.9, false);
            c.stroke_rounded(
                &[(4.0, 15.2), (4.0, 19.8), (20.0, 19.8), (20.0, 15.2)],
                2.4,
                false,
            );
        }
        Icon::Versions => {
            let top = [(12.0, 3.2), (20.4, 7.6), (12.0, 12.0), (3.6, 7.6)];
            if c.filled {
                c.fill_rounded_convex(&top, 1.4, c.duotone_fill(0.32));
            }
            c.stroke_rounded(&top, 1.4, true);
            c.stroke_rounded(&[(3.6, 12.2), (12.0, 16.6), (20.4, 12.2)], 1.4, false);
            c.stroke_rounded(&[(3.6, 16.4), (12.0, 20.8), (20.4, 16.4)], 1.4, false);
        }
        Icon::Logs => {
            let sheet = [
                (5.2, 3.0),
                (14.4, 3.0),
                (18.8, 7.4),
                (18.8, 21.0),
                (5.2, 21.0),
            ];
            if c.filled {
                c.fill_rounded_convex(&sheet, 1.6, c.duotone_fill(0.22));
            }
            c.stroke_rounded(&sheet, 1.6, true);
            c.stroke_rounded(&[(14.2, 3.2), (14.2, 7.6), (18.6, 7.6)], 0.9, false);
            c.line((8.2, 11.4), (15.8, 11.4));
            c.line((8.2, 14.4), (15.8, 14.4));
            c.line((8.2, 17.4), (13.0, 17.4));
        }
        Icon::Settings => draw_settings(&c),
        Icon::Refresh => draw_refresh(&c),
        Icon::Empty => {
            let lid = [
                (3.6, 8.2),
                (12.0, 4.4),
                (20.4, 8.2),
                (18.8, 11.4),
                (5.2, 11.4),
            ];
            if c.filled {
                c.fill_rounded_convex(&lid, 1.1, c.duotone_fill(0.26));
                c.rounded_rect_fill(5.2, 11.4, 18.8, 19.6, 1.8, c.duotone_fill(0.18));
            }
            c.stroke_rounded(&lid, 1.1, true);
            c.stroke_rounded(
                &[(5.2, 11.4), (5.2, 19.6), (18.8, 19.6), (18.8, 11.4)],
                2.0,
                false,
            );
            c.line((9.4, 15.3), (14.6, 15.3));
        }
        Icon::Play => {
            // 视觉重心右移光学居中：圆角三角形实体播放标
            let tri = if c.filled {
                [(5.8, 4.0), (20.6, 12.0), (5.8, 20.0)]
            } else {
                [(6.4, 4.4), (20.2, 12.0), (6.4, 19.6)]
            };
            c.fill_rounded_convex(&tri, 2.0, color);
        }
        Icon::Stop => {
            let inset = if c.filled { 5.0 } else { 5.5 };
            c.rounded_rect_fill(inset, inset, GRID - inset, GRID - inset, 3.0, color);
        }
        Icon::Plus => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 9.2, c.duotone_fill(0.20));
            }
            let w = if c.filled { c.sw * 1.12 } else { c.sw * 1.04 };
            c.line_w((12.0, 4.6), (12.0, 19.4), w);
            c.line_w((4.6, 12.0), (19.4, 12.0), w);
        }
        Icon::Close => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 9.0, c.duotone_fill(0.18));
            }
            let w = c.sw * 1.04;
            c.line_w((6.0, 6.0), (18.0, 18.0), w);
            c.line_w((18.0, 6.0), (6.0, 18.0), w);
        }
        Icon::Folder => {
            let contour = [
                (3.0, 6.2),
                (9.4, 6.2),
                (11.4, 8.6),
                (21.0, 8.6),
                (21.0, 19.4),
                (3.0, 19.4),
            ];
            let smooth = fillet_points(&contour, 1.7, true);
            if c.filled {
                c.fill_star_fan((8.5, 13.0), &smooth, c.duotone_fill(0.24));
            }
            c.stroke_closed(&smooth, c.sw);
        }
        Icon::File => {
            let sheet = [
                (5.4, 3.0),
                (14.4, 3.0),
                (18.6, 7.2),
                (18.6, 21.0),
                (5.4, 21.0),
            ];
            if c.filled {
                c.fill_rounded_convex(&sheet, 1.6, c.duotone_fill(0.22));
            }
            c.stroke_rounded(&sheet, 1.6, true);
            c.stroke_rounded(&[(14.2, 3.2), (14.2, 7.4), (18.4, 7.4)], 0.9, false);
            c.line((8.6, 12.4), (15.4, 12.4));
            c.line((8.6, 16.2), (13.6, 16.2));
        }
        Icon::User => {
            let mut shoulders = SvgPath::new(20);
            shoulders
                .move_to(4.4, 20.2)
                .cubic_to(4.4, 13.0, 19.6, 13.0, 19.6, 20.2, 16);
            if c.filled {
                c.circle_fill((12.0, 7.8), 3.9, c.duotone_fill(0.30));
                c.fill_convex(shoulders.points(), c.duotone_fill(0.24));
            }
            c.circle_stroke((12.0, 7.8), 3.9);
            c.stroke_open(shoulders.points(), c.sw);
        }
        Icon::Check => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 9.0, c.duotone_fill(0.20));
            }
            c.stroke_rounded_w(
                &[(4.8, 12.6), (9.8, 17.4), (19.4, 6.8)],
                1.0,
                false,
                c.sw * 1.14,
            );
        }
        Icon::Warn => {
            let tri = [(12.0, 3.2), (21.0, 19.4), (3.0, 19.4)];
            if c.filled {
                c.fill_rounded_convex(&tri, 2.0, c.duotone_fill(0.22));
            }
            c.stroke_rounded(&tri, 2.0, true);
            c.line_w((12.0, 9.2), (12.0, 13.6), c.sw * 1.08);
            c.circle_fill((12.0, 16.6), 1.05, color);
        }
        Icon::Error => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 8.8, c.duotone_fill(0.22));
            }
            c.circle_stroke((12.0, 12.0), 8.8);
            c.line((8.8, 8.8), (15.2, 15.2));
            c.line((15.2, 8.8), (8.8, 15.2));
        }
        Icon::Info => {
            if c.filled {
                c.circle_fill((12.0, 12.0), 8.8, c.duotone_fill(0.22));
            }
            c.circle_stroke((12.0, 12.0), 8.8);
            c.circle_fill((12.0, 8.0), 1.05, color);
            c.line_w((12.0, 11.2), (12.0, 16.4), c.sw * 1.08);
        }
        Icon::Palette => draw_palette(&c),
        Icon::ChevronRight => {
            c.stroke_rounded(&[(9.2, 5.6), (15.6, 12.0), (9.2, 18.4)], 1.2, false);
        }
        Icon::Search => {
            if c.filled {
                c.circle_fill((10.6, 10.6), 6.2, c.duotone_fill(0.22));
            }
            c.circle_stroke((10.6, 10.6), 6.2);
            c.line_w((15.1, 15.1), (20.2, 20.2), c.sw * 1.1);
        }
        Icon::Image => {
            if c.filled {
                c.rounded_rect_fill(3.2, 4.2, 20.8, 19.8, 2.6, c.duotone_fill(0.20));
            }
            c.rounded_rect_stroke(3.2, 4.2, 20.8, 19.8, 2.6);
            c.circle_fill((8.2, 9.0), 1.45, color);
            c.stroke_rounded(
                &[
                    (4.4, 17.8),
                    (9.6, 12.2),
                    (13.2, 15.6),
                    (16.2, 12.2),
                    (19.6, 17.8),
                ],
                1.1,
                false,
            );
        }
        Icon::ArrowUp => {
            c.line((12.0, 19.6), (12.0, 4.8));
            c.stroke_rounded(&[(6.8, 10.0), (12.0, 4.6), (17.2, 10.0)], 1.0, false);
        }
        Icon::Trash => {
            let bin = [(6.0, 6.8), (7.0, 19.6), (17.0, 19.6), (18.0, 6.8)];
            if c.filled {
                c.fill_rounded_convex(&bin, 1.8, c.duotone_fill(0.22));
            }
            c.line((4.2, 6.8), (19.8, 6.8));
            c.stroke_rounded(
                &[(9.0, 6.8), (9.0, 4.4), (15.0, 4.4), (15.0, 6.8)],
                1.1,
                false,
            );
            c.stroke_rounded(&bin, 2.0, false);
            c.line((10.0, 10.4), (10.3, 16.2));
            c.line((14.0, 10.4), (13.7, 16.2));
        }
        Icon::CloneIcon => {
            // 后层采用不交叉外露 L 框，视觉清爽利落
            let back = c.with_color(color.gamma_multiply(if c.filled { 0.72 } else { 0.58 }));
            back.stroke_rounded(
                &[(6.4, 15.4), (3.6, 15.4), (3.6, 3.6), (15.4, 3.6), (15.4, 6.4)],
                2.4,
                false,
            );
            if c.filled {
                c.rounded_rect_fill(8.6, 8.6, 20.4, 20.4, 2.4, c.duotone_fill(0.24));
            }
            c.rounded_rect_stroke(8.6, 8.6, 20.4, 20.4, 2.4);
        }
        Icon::MoreDots => {
            let r = if c.filled { 1.85 } else { 1.65 };
            c.circle_fill((5.5, 12.0), r, color);
            c.circle_fill((12.0, 12.0), r, color);
            c.circle_fill((18.5, 12.0), r, color);
        }
        Icon::Edit => {
            let body = [
                (4.2, 19.8),
                (5.2, 15.2),
                (15.4, 5.0),
                (19.0, 8.6),
                (8.8, 18.8),
            ];
            if c.filled {
                c.fill_rounded_convex(&body, 0.8, c.duotone_fill(0.24));
            }
            c.stroke_rounded(&body, 0.85, true);
            c.line((13.4, 7.0), (17.0, 10.6));
        }
        Icon::Cube => draw_cube(&c),
        Icon::Fabric => {
            // 原创几何编织卷轴纹章
            let scroll = [(6.4, 3.6), (19.4, 3.6), (17.2, 17.8), (4.2, 17.8)];
            c.fill_rounded_convex(
                &scroll,
                1.3,
                c.duotone_fill(if c.filled { 0.30 } else { 0.18 }),
            );
            c.stroke_rounded(&scroll, 1.3, true);
            c.line((7.4, 8.4), (16.4, 8.4));
            c.line((6.8, 13.0), (15.8, 13.0));
            c.line((11.8, 5.8), (10.6, 15.6));
            c.stroke_rounded(
                &[(4.2, 17.8), (6.2, 20.4), (19.0, 20.4), (17.2, 17.8)],
                1.0,
                false,
            );
        }
        Icon::Anvil => {
            // 原创圆角锻砧纹章
            let top = [(3.0, 6.2), (21.0, 6.2), (18.0, 11.2), (6.4, 11.2)];
            let waist = [(8.4, 11.2), (15.6, 11.2), (14.4, 16.0), (9.6, 16.0)];
            let base = [(5.2, 16.0), (18.8, 16.0), (20.2, 19.6), (3.8, 19.6)];
            c.fill_rounded_convex(&top, 1.1, color);
            c.fill_convex(&waist, color.gamma_multiply(0.76));
            c.fill_rounded_convex(&base, 1.1, color);
        }
        Icon::Spark => {
            // 原创几何星火棱晶纹章（NeoForge）
            c.sparkle4((10.4, 12.2), 8.0, 1.7, 0.0, color);
            c.sparkle4(
                (18.0, 6.2),
                3.4,
                0.8,
                FRAC_PI_4,
                color.gamma_multiply(if c.filled { 0.90 } else { 0.78 }),
            );
            c.circle_fill(
                (18.2, 17.8),
                1.35,
                color.gamma_multiply(if c.filled { 0.85 } else { 0.72 }),
            );
        }
        Icon::Key => {
            if c.filled {
                c.circle_fill((7.8, 12.0), 4.2, c.duotone_fill(0.26));
            }
            c.circle_stroke((7.8, 12.0), 4.2);
            c.line((12.0, 12.0), (20.8, 12.0));
            c.line((16.8, 12.0), (16.8, 15.8));
            c.line((20.2, 12.0), (20.2, 14.8));
        }
        Icon::Terminal => {
            if c.filled {
                c.rounded_rect_fill(3.0, 4.0, 21.0, 20.0, 3.0, c.duotone_fill(0.24));
            }
            c.rounded_rect_stroke(3.0, 4.0, 21.0, 20.0, 3.0);
            c.stroke_rounded(&[(7.2, 9.2), (10.6, 12.2), (7.2, 15.2)], 0.8, false);
            c.line((12.6, 15.2), (17.0, 15.2));
        }
        Icon::Shield => {
            let mut shield = SvgPath::new(32);
            shield
                .move_to(12.0, 2.8)
                .line_to(19.6, 5.6)
                .cubic_to(19.6, 12.4, 17.0, 17.8, 12.0, 21.2, 12)
                .cubic_to(7.0, 17.8, 4.4, 12.4, 4.4, 5.6, 12);
            let pts = shield.points();
            if c.filled {
                c.fill_convex(pts, c.duotone_fill(0.24));
            }
            c.stroke_closed(pts, c.sw);
            c.stroke_rounded_w(
                &[(8.8, 12.2), (11.1, 14.5), (15.6, 9.8)],
                0.7,
                false,
                c.sw * 1.08,
            );
        }
        Icon::Sliders => {
            for (y, kx) in [(6.4_f32, 8.4_f32), (12.0, 15.8), (17.6, 10.2)] {
                let r = 2.1_f32;
                c.line((3.6, y), (kx - r, y));
                c.line((kx + r, y), (20.4, y));
                if c.filled {
                    c.circle_fill((kx, y), r, c.duotone_fill(0.36));
                }
                c.circle_stroke((kx, y), r);
            }
        }
        Icon::Export => {
            if c.filled {
                c.rounded_rect_fill(4.2, 15.0, 19.8, 19.8, 2.0, c.duotone_fill(0.22));
            }
            c.line((12.0, 15.0), (12.0, 3.6));
            c.stroke_rounded(&[(7.6, 7.8), (12.0, 3.4), (16.4, 7.8)], 0.9, false);
            c.stroke_rounded(
                &[(4.0, 14.6), (4.0, 19.8), (20.0, 19.8), (20.0, 14.6)],
                2.4,
                false,
            );
        }
        Icon::Import => {
            if c.filled {
                c.rounded_rect_fill(4.2, 15.0, 19.8, 19.8, 2.0, c.duotone_fill(0.22));
            }
            c.line((12.0, 3.6), (12.0, 15.0));
            c.stroke_rounded(&[(7.6, 10.8), (12.0, 15.2), (16.4, 10.8)], 0.9, false);
            c.stroke_rounded(
                &[(4.0, 14.6), (4.0, 19.8), (20.0, 19.8), (20.0, 14.6)],
                2.4,
                false,
            );
        }
    }
}

/// Draws a crisp geometric icon centered in `rect` with `color`. Pure painter shapes.
pub fn paint(painter: &Painter, rect: Rect, icon: Icon, color: Color32) {
    paint_styled(painter, rect, icon, color, IconStyle::Outline);
}

/// 根据选中状态绘制图标：选中时自动切换至双色调/实心强调态。
#[allow(dead_code)]
pub fn paint_selected(
    painter: &Painter,
    rect: Rect,
    icon: Icon,
    color: Color32,
    selected: bool,
) {
    let style = if selected {
        IconStyle::Filled
    } else {
        IconStyle::Outline
    };
    paint_styled(painter, rect, icon, color, style);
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
        (LoaderType::Vanilla, true) => theme::rgb(0x77, 0xa8, 0x95),
        (LoaderType::Vanilla, false) => theme::rgb(0x98, 0xbb, 0xaa),
        (LoaderType::Fabric, true) => theme::rgb(0xb3, 0xa1, 0x81),
        (LoaderType::Fabric, false) => theme::rgb(0xcd, 0xb6, 0x90),
        (LoaderType::Forge, true) => theme::rgb(0x88, 0xa3, 0xc4),
        (LoaderType::Forge, false) => theme::rgb(0xa0, 0xb3, 0xd0),
        (LoaderType::NeoForge, true) => theme::rgb(0xc0, 0x91, 0x7e),
        (LoaderType::NeoForge, false) => theme::rgb(0xd1, 0xa3, 0x92),
    }
}

/// 绘制实例/版本的加载器身份图形徽章（柔和色调底卡 + 细腻内描边 + 专属填充矢量纹章）。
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
    let bg = theme::blend(
        p.surface,
        loader_art_tint(loader, p),
        if p.is_dark { 0.21 } else { 0.22 },
    );
    let fg = theme::readable_on(bg, tint);
    let r = if p.radius <= 0.5 {
        CornerRadius::same(0)
    } else {
        CornerRadius::same((p.radius.clamp(4.0, 12.0) * 0.8).round() as u8)
    };
    painter.rect_filled(rect, r, bg);
    painter.rect_stroke(
        rect,
        r,
        Stroke::new(0.8, theme::blend(bg, fg, if p.is_dark { 0.22 } else { 0.16 })),
        StrokeKind::Inside,
    );
    paint_styled(
        painter,
        rect.shrink(rect.width().min(rect.height()) * 0.14),
        loader_icon(loader),
        fg,
        IconStyle::Filled,
    );
}

/// Allocates `size` x `size` and paints the icon; returns the Response.
pub fn icon(ui: &mut Ui, kind: Icon, size: f32, color: Color32) -> egui::Response {
    icon_styled(ui, kind, size, color, IconStyle::Outline)
}

/// 按指定描边/填充形态分配并绘制图标。
#[allow(dead_code)]
pub fn icon_styled(
    ui: &mut Ui,
    kind: Icon,
    size: f32,
    color: Color32,
    style: IconStyle,
) -> egui::Response {
    let (rect, resp) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint_styled(ui.painter(), rect, kind, color, style);
    resp
}

/// 按选中状态分配并绘制图标（选中时自动呈现双色调/实心强调）。
#[allow(dead_code)]
pub fn icon_selected(
    ui: &mut Ui,
    kind: Icon,
    size: f32,
    color: Color32,
    selected: bool,
) -> egui::Response {
    icon_styled(
        ui,
        kind,
        size,
        color,
        if selected {
            IconStyle::Filled
        } else {
            IconStyle::Outline
        },
    )
}

/// 尊重减少动态效果设置：关闭动效时 0ms 瞬时切换，否则使用 120ms 顺滑响应。
fn motion_duration(ui: &Ui) -> f32 {
    let base = ui.style().animation_time;
    if !base.is_finite() || base <= 0.0 {
        0.0
    } else {
        theme::HOVER_SECS
    }
}

/// 无边框轻量化直接操作（图标 + 文字）：静默态零框线，悬停/按压平滑显露克制底板，键盘聚焦绘制清晰焦点环。
pub fn quiet_button(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    enabled: bool,
) -> bool {
    let icon_size = 14.0_f32;
    let gap = if label.is_empty() { 0.0 } else { 6.0 };
    let pad = vec2(if label.is_empty() { 6.0 } else { 6.5 }, 5.0);
    let font_id = TextToken::Button.font_id(ui.ctx());
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    let size = Vec2::new(
        (icon_size + gap + text_w + 2.0 * pad.x).ceil(),
        (icon_size.max(font_id.size) + 2.0 * pad.y).max(28.0).ceil(),
    );
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let accessible = if label.is_empty() {
        format!("{kind:?}")
    } else {
        label.to_owned()
    };

    let dur = motion_duration(ui);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("qh"), hovered, dur);
    let press_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("qp"), pressed, dur * 0.65);

    let active_t = hover_t.max(press_t);
    let fill = if !enabled || active_t <= 0.01 {
        Color32::TRANSPARENT
    } else {
        theme::blend(p.control_hover(), p.control_pressed(), press_t).gamma_multiply(active_t)
    };
    let fg = if !enabled {
        p.faint
    } else {
        theme::blend(p.muted, p.text, active_t)
    };
    let radius = p.compact_radius();
    let painter = ui.painter();
    if fill != Color32::TRANSPARENT {
        painter.rect_filled(rect, radius, fill);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            radius,
            Stroke::new(1.8, p.accent),
            StrokeKind::Outside,
        );
    }

    let press_dy = if dur > 0.0 { press_t * 0.5 } else { 0.0 };
    let ir = Rect::from_min_size(
        pos2(
            rect.left() + pad.x,
            rect.center().y - icon_size * 0.5 + press_dy,
        ),
        vec2(icon_size, icon_size),
    );
    paint(painter, ir, kind, fg);
    if !label.is_empty() {
        painter.text(
            pos2(ir.right() + gap, rect.center().y + press_dy),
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

/// 可选中的导航/筛选胶囊按钮：选中时自动切换至主色柔底 + 强调描边 + 填充态图标，
/// 完整支持悬停/按压/聚焦/禁用态与减少动态效果偏好。
#[allow(dead_code)]
pub fn toggle_button(
    ui: &mut Ui,
    kind: Icon,
    label: &str,
    p: &Palette,
    selected: bool,
    enabled: bool,
) -> bool {
    let icon_size = 15.0_f32;
    let gap = if label.is_empty() { 0.0 } else { 6.0 };
    let pad = vec2(if label.is_empty() { 8.0 } else { 10.0 }, 6.0);
    let font_id = TextToken::Button.font_id(ui.ctx());
    let text_w = if label.is_empty() {
        0.0
    } else {
        ui.fonts_mut(|f| {
            f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    let size = Vec2::new(
        (icon_size + gap + text_w + 2.0 * pad.x).ceil(),
        (icon_size.max(font_id.size) + 2.0 * pad.y).max(32.0).ceil(),
    );
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let accessible = if label.is_empty() {
        format!("{kind:?}")
    } else {
        label.to_owned()
    };

    let dur = motion_duration(ui);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("th"), hovered, dur);
    let press_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("tp"), pressed, dur * 0.65);

    let fill = if !enabled {
        p.control_disabled_bg()
    } else if selected {
        let base = theme::blend(p.accent_soft, p.accent_soft_hover(), hover_t);
        theme::blend(base, p.accent_soft_pressed(), press_t)
    } else {
        let base = theme::blend(p.control_bg(), p.control_hover(), hover_t);
        theme::blend(base, p.control_pressed(), press_t)
    };
    let stroke = if !enabled {
        Stroke::new(1.0, p.control_disabled_border())
    } else if selected {
        Stroke::new(1.0, p.control_border_selected())
    } else {
        Stroke::new(
            1.0,
            theme::blend(p.border_subtle, p.border, hover_t.max(press_t)),
        )
    };
    let icon_fg = if !enabled {
        p.faint
    } else if selected {
        theme::readable_on(fill, p.accent)
    } else {
        theme::blend(p.muted, p.text, hover_t.max(press_t))
    };
    let text_fg = if !enabled {
        p.faint
    } else if selected {
        p.accent_soft_text
    } else {
        p.text
    };

    let radius = p.control_radius();
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            radius,
            Stroke::new(1.8, p.accent),
            StrokeKind::Outside,
        );
    }

    let press_dy = if dur > 0.0 { press_t * 0.5 } else { 0.0 };
    let ir = Rect::from_min_size(
        pos2(
            rect.left() + pad.x,
            rect.center().y - icon_size * 0.5 + press_dy,
        ),
        vec2(icon_size, icon_size),
    );
    paint_selected(painter, ir, kind, icon_fg, selected && enabled);
    if !label.is_empty() {
        painter.text(
            pos2(ir.right() + gap, rect.center().y + press_dy),
            Align2::LEFT_CENTER,
            label,
            font_id,
            text_fg,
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
    button_sized(
        ui,
        kind,
        label,
        p,
        primary,
        enabled,
        13.5,
        Some(vec2(8.0, 5.0)),
    )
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
        ui.fonts_mut(|f| {
            f.layout_no_wrap(label.to_owned(), font_id.clone(), Color32::WHITE)
                .size()
                .x
        })
    };
    let size = Vec2::new(
        (icon_size + gap + text_w + 2.0 * pad.x).ceil(),
        (icon_size.max(font_id.size) + 2.0 * pad.y).ceil(),
    );
    let sense = if enabled { Sense::click() } else { Sense::hover() };
    let (rect, resp) = ui.allocate_exact_size(size, sense);
    let accessible = if label.is_empty() {
        format!("{kind:?}")
    } else {
        label.to_owned()
    };

    let dur = motion_duration(ui);
    let hovered = enabled && resp.hovered();
    let pressed = enabled && resp.is_pointer_button_down_on();
    let hover_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("bh"), hovered, dur);
    let press_t = ui
        .ctx()
        .animate_bool_with_time(resp.id.with("bp"), pressed, dur * 0.65);

    let fill = if !enabled {
        p.control_disabled_bg()
    } else if primary {
        let base = theme::blend(p.accent, p.accent_hover, hover_t);
        theme::blend(base, p.accent_pressed(), press_t)
    } else {
        let base = theme::blend(p.control_bg(), p.control_hover(), hover_t);
        theme::blend(base, p.control_pressed(), press_t)
    };
    let stroke = if !enabled {
        Stroke::new(1.0, p.control_disabled_border())
    } else if primary {
        Stroke::NONE
    } else {
        Stroke::new(
            1.0,
            theme::blend(p.border_subtle, p.border, hover_t.max(press_t)),
        )
    };
    let fg = if !enabled {
        p.faint
    } else if primary {
        p.accent_text
    } else {
        p.text
    };
    let radius = p.control_radius();
    let painter = ui.painter();
    painter.rect_filled(rect, radius, fill);
    if stroke != Stroke::NONE {
        painter.rect_stroke(rect, radius, stroke, StrokeKind::Inside);
    }
    if resp.has_focus() {
        painter.rect_stroke(
            rect.expand(1.5),
            radius,
            Stroke::new(1.8, p.accent),
            StrokeKind::Outside,
        );
    }

    let press_dy = if dur > 0.0 { press_t * 0.5 } else { 0.0 };
    let ir = Rect::from_min_size(
        pos2(
            rect.left() + pad.x,
            rect.center().y - icon_size * 0.5 + press_dy,
        ),
        vec2(icon_size, icon_size),
    );
    paint_styled(
        painter,
        ir,
        kind,
        fg,
        if primary && enabled {
            IconStyle::Filled
        } else {
            IconStyle::Outline
        },
    );
    if !label.is_empty() {
        painter.text(
            pos2(ir.right() + gap, rect.center().y + press_dy),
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
                    paint_selected(ui.painter(), r, kind, p.accent, true);
                    icon(ui, kind, size, p.text);
                }
                let _ = button(ui, kind, "测试", &p, true, true);
                let _ = button(ui, kind, "", &p, false, false);
                let _ = toggle_button(ui, kind, "切换", &p, true, true);
            }
            for loader in [
                LoaderType::Vanilla,
                LoaderType::Fabric,
                LoaderType::Forge,
                LoaderType::NeoForge,
            ] {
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
        assert!(
            shapes.len() >= 4,
            "brand should contain outer arc, inner arc, dot and star"
        );
    }

    #[test]
    fn all_icons_tessellate_to_finite_vertices() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        for style in [IconStyle::Outline, IconStyle::Filled] {
            for size in [12.0_f32, 16.0, 18.0, 24.0, 28.0] {
                let rect = Rect::from_min_size(Pos2::ZERO, vec2(1000.0, 4000.0));
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(rect),
                        ..Default::default()
                    },
                    |ui| {
                        for &kind in &Icon::ALL {
                            let (r, _) =
                                ui.allocate_exact_size(vec2(size, size), Sense::hover());
                            paint_styled(ui.painter(), r, kind, p.accent, style);
                        }
                    },
                );
                out.textures_delta.clear();
                for cp in ctx.tessellate(out.shapes, 1.0) {
                    if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                        assert!(mesh.is_valid());
                        for v in &mesh.vertices {
                            assert!(
                                v.pos.x.is_finite() && v.pos.y.is_finite(),
                                "non-finite icon vertex {:?}",
                                v.pos
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn all_icons_stay_within_24px_optical_bounds() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let box_rect = Rect::from_min_size(pos2(40.0, 40.0), vec2(24.0, 24.0));
        let allowed = box_rect.expand(2.2);
        for style in [IconStyle::Outline, IconStyle::Filled] {
            for &kind in &Icon::ALL {
                let mut out = ctx.run_ui(
                    egui::RawInput {
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(120.0, 120.0))),
                        ..Default::default()
                    },
                    |ui| {
                        paint_styled(ui.painter(), box_rect, kind, p.accent, style);
                    },
                );
                out.textures_delta.clear();
                let icon_shapes: Vec<_> = out
                    .shapes
                    .into_iter()
                    .filter(|cs| !matches!(cs.shape, Shape::Rect(_)))
                    .collect();
                assert!(
                    !icon_shapes.is_empty(),
                    "{kind:?} ({style:?}) should emit vector shapes"
                );
                for cp in ctx.tessellate(icon_shapes, 1.0) {
                    if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                        assert!(mesh.is_valid(), "{kind:?} ({style:?}) produced invalid mesh");
                        for v in &mesh.vertices {
                            assert!(
                                allowed.contains(v.pos),
                                "{kind:?} ({style:?}) vertex {:?} escaped bounds {:?}",
                                v.pos,
                                allowed
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn selected_filled_style_adds_accent_geometry_on_priority_icons() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Dark);
        let box_rect = Rect::from_min_size(pos2(16.0, 16.0), vec2(24.0, 24.0));
        for kind in [
            Icon::Home,
            Icon::Download,
            Icon::Versions,
            Icon::Terminal,
            Icon::Settings,
            Icon::User,
            Icon::Plus,
            Icon::Shield,
        ] {
            let mut out_outline = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(80.0, 80.0))),
                    ..Default::default()
                },
                |ui| paint_styled(ui.painter(), box_rect, kind, p.accent, IconStyle::Outline),
            );
            out_outline.textures_delta.clear();
            let mut out_filled = ctx.run_ui(
                egui::RawInput {
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, vec2(80.0, 80.0))),
                    ..Default::default()
                },
                |ui| paint_styled(ui.painter(), box_rect, kind, p.accent, IconStyle::Filled),
            );
            out_filled.textures_delta.clear();
            assert!(
                out_filled.shapes.len() > out_outline.shapes.len(),
                "{kind:?} filled style should add accent fill geometry ({} vs {})",
                out_filled.shapes.len(),
                out_outline.shapes.len()
            );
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
        let mut warmup = ctx.run_ui(input.clone(), |ui| {
            button(ui, Icon::Play, "启动游戏", &p, true, true);
        });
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
        let mut out = ctx.run_ui(input, |ui| {
            button(ui, Icon::Play, "启动游戏", &p, true, true);
        });
        out.textures_delta.clear();
        let clicks: Vec<_> = out
            .platform_output
            .events
            .iter()
            .filter(|e| matches!(e, egui::output::OutputEvent::Clicked(_)))
            .collect();
        assert_eq!(
            clicks.len(),
            1,
            "one allocation must produce exactly one click event"
        );
        assert!(
            clicks.iter().any(|e| matches!(
                e,
                egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("启动游戏")
            )),
            "button must expose accessible text"
        );
    }

    #[test]
    fn quiet_button_has_accessible_label_and_click_target() {
        let ctx = test_ctx();
        let p = theme::for_mode(ThemeMode::Light);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(320.0, 120.0));
        let center = pos2(36.0, 16.0);
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(center));
        let mut warmup = ctx.run_ui(input.clone(), |ui| {
            quiet_button(ui, Icon::Edit, "编辑实例", &p, true);
        });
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

    #[test]
    fn toggle_button_respects_reduced_motion_and_click_target() {
        let ctx = test_ctx();
        for t in [egui::Theme::Dark, egui::Theme::Light] {
            ctx.style_mut_of(t, |s| s.animation_time = 0.0);
        }
        let p = theme::for_mode(ThemeMode::Dark);
        let rect = Rect::from_min_size(Pos2::ZERO, vec2(320.0, 120.0));
        let center = pos2(44.0, 20.0);
        let mut input = egui::RawInput {
            screen_rect: Some(rect),
            ..Default::default()
        };
        input.events.push(egui::Event::PointerMoved(center));
        let mut warmup = ctx.run_ui(input.clone(), |ui| {
            let _ = toggle_button(ui, Icon::Home, "首页", &p, true, true);
            let _ = toggle_button(ui, Icon::Settings, "设置", &p, false, false);
        });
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
            assert_eq!(motion_duration(ui), 0.0);
            clicked = toggle_button(ui, Icon::Home, "首页", &p, true, true);
        });
        out.textures_delta.clear();
        assert!(clicked);
        assert!(out.platform_output.events.iter().any(|e| matches!(
            e,
            egui::output::OutputEvent::Clicked(info) if info.label.as_deref() == Some("首页")
        )));
    }
}
