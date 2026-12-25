//! 原创程序化「星轨 StarTrail」视觉艺术引擎：
//! - 三段式大气天空渐变网格 + 星云/极光羽化光带
//! - 可一眼辨识的双层发光同心星轨弧 + 领航四芒星彗头 + 星座连线
//! - 主题差异化天体（行星环/新月/星盘/紫月）与等轴测三面光影体素浮岛/晶体方碑
//! - 分层低多边形光影群山与地平线薄雾 + 迷你预设预览渲染
//! 全部几何由确定性 PRNG 生成，所有圆弧与连线经 Liang-Barsky 严格裁剪并拆分去重，
//! 保证 egui painter / tessellator 仅收到有限、非退化、严格位于目标矩形内的顶点。

use crate::ui::theme::Palette;
use egui::epaint::PathShape;
use egui::{
    Align, Color32, CornerRadius, Layout, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use startrail_core::model::{AppearancePreset, AppearanceSettings, MotionPreference};
use std::sync::Arc;

trait ToF32 {
    fn to_f32(self) -> f32;
}
impl ToF32 for f32 {
    fn to_f32(self) -> f32 { self }
}
impl ToF32 for f64 {
    fn to_f32(self) -> f32 { self as f32 }
}
impl ToF32 for u8 {
    fn to_f32(self) -> f32 { self as f32 }
}
impl ToF32 for u16 {
    fn to_f32(self) -> f32 { self as f32 }
}

/// 确定性 splitmix64 PRNG（不依赖外部 rand crate）。
struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Self(seed)
    }
    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }
    fn next_f32(&mut self) -> f32 {
        ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32)
    }
    fn range(&mut self, lo: f32, hi: f32) -> f32 {
        lo + (hi - lo) * self.next_f32()
    }
}

fn fnv1a(s: &str) -> u64 {
    let mut h = 0xcbf2_9ce4_8422_2325_u64;
    for b in s.as_bytes() {
        h ^= *b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

fn clamp_pos(p: Pos2, r: Rect) -> Pos2 {
    pos2(p.x.clamp(r.left(), r.right()), p.y.clamp(r.top(), r.bottom()))
}

fn inside_margin(p: Pos2, r: Rect, m: f32) -> bool {
    p.x.is_finite()
        && p.y.is_finite()
        && p.x >= r.left() + m
        && p.x <= r.right() - m
        && p.y >= r.top() + m
        && p.y <= r.bottom() - m
}

/// 小于该长度的折线段视为重复点/零长段；egui 对零长段求法线会得到 NaN。
const MIN_SEG_LEN: f32 = 0.20;

/// Liang-Barsky 单段矩形裁剪；返回裁剪后的端点，完全在矩形外或退化时返回 None。
fn clip_segment(a: Pos2, b: Pos2, rect: Rect) -> Option<(Pos2, Pos2)> {
    let dx = b.x - a.x;
    let dy = b.y - a.y;
    if !dx.is_finite() || !dy.is_finite() {
        return None;
    }
    let (mut t0, mut t1) = (0.0_f32, 1.0_f32);
    for (p, q) in [
        (-dx, a.x - rect.left()),
        (dx, rect.right() - a.x),
        (-dy, a.y - rect.top()),
        (dy, rect.bottom() - a.y),
    ] {
        if p == 0.0 {
            if q < 0.0 {
                return None;
            }
        } else {
            let t = q / p;
            if p < 0.0 {
                if t > t1 {
                    return None;
                }
                t0 = t0.max(t);
            } else {
                if t < t0 {
                    return None;
                }
                t1 = t1.min(t);
            }
        }
    }
    if t1 <= t0 {
        return None;
    }
    let s = clamp_pos(pos2(a.x + t0 * dx, a.y + t0 * dy), rect);
    let e = clamp_pos(pos2(a.x + t1 * dx, a.y + t1 * dy), rect);
    if (e - s).length_sq() < MIN_SEG_LEN * MIN_SEG_LEN {
        return None;
    }
    Some((s, e))
}

/// 清理单条连续折线：去掉重复/零长段，并在接近 180° 的回折处拆分，
/// 使 egui `add_open_points` 的斜接法线长度始终显著大于零。
fn append_clean_run(runs: &mut Vec<Vec<Pos2>>, run: Vec<Pos2>) {
    let mut clean: Vec<Pos2> = Vec::with_capacity(run.len());
    for p in run {
        if let Some(&last) = clean.last() {
            if (p - last).length_sq() < MIN_SEG_LEN * MIN_SEG_LEN {
                continue;
            }
        }
        clean.push(p);
    }
    if clean.len() < 2 {
        return;
    }
    let mut start = 0;
    for i in 1..clean.len() - 1 {
        let d0 = clean[i] - clean[i - 1];
        let d1 = clean[i + 1] - clean[i];
        let l0 = d0.length();
        let l1 = d1.length();
        if l0 > 0.0 && l1 > 0.0 && d0.dot(d1) / (l0 * l1) < -0.5 {
            if i - start >= 1 {
                runs.push(clean[start..=i].to_vec());
            }
            start = i;
        }
    }
    if clean.len() - start >= 2 {
        runs.push(clean[start..].to_vec());
    }
}

/// 将原始折线按段裁剪到 `rect`，出界处断开为独立子路径，永不把点强行钳制到角点。
fn clipped_polyline(points: &[Pos2], rect: Rect) -> Vec<Vec<Pos2>> {
    let mut runs: Vec<Vec<Pos2>> = Vec::new();
    let mut current: Vec<Pos2> = Vec::new();
    let min_sq = MIN_SEG_LEN * MIN_SEG_LEN;
    for pair in points.windows(2) {
        match clip_segment(pair[0], pair[1], rect) {
            None => {
                if current.len() >= 2 {
                    append_clean_run(&mut runs, std::mem::take(&mut current));
                } else {
                    current.clear();
                }
            }
            Some((s, e)) => {
                if let Some(&last) = current.last() {
                    if (s - last).length_sq() >= min_sq {
                        append_clean_run(&mut runs, std::mem::take(&mut current));
                        current.push(s);
                    }
                } else {
                    current.push(s);
                }
                current.push(e);
            }
        }
    }
    if current.len() >= 2 {
        append_clean_run(&mut runs, current);
    }
    runs
}

fn mix(a: Color32, b: Color32, t: f32) -> Color32 {
    let t = t.clamp(0.0, 1.0);
    let [ar, ag, ab, aa] = a.to_array();
    let [br, bg, bb, ba] = b.to_array();
    let m = |x: u8, y: u8| ((x as f32 * (1.0 - t) + y as f32 * t).round() as u8).min(255);
    Color32::from_rgba_premultiplied(m(ar, br), m(ag, bg), m(ab, bb), m(aa, ba))
}

fn with_alpha(c: Color32, alpha: f32) -> Color32 {
    let [r, g, b, a] = c.to_array();
    let k = alpha.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (r as f32 * k).round() as u8,
        (g as f32 * k).round() as u8,
        (b as f32 * k).round() as u8,
        (a as f32 * k).round() as u8,
    )
}

/// 按外观亮度（乘法提亮/压暗）与不透明度（向 p.bg 混合）统一调整艺术色；亮度仅线性应用一次。
fn apply_look(c: Color32, bg: Color32, brightness: f32, opacity: f32) -> Color32 {
    let [r, g, b, a] = c.to_srgba_unmultiplied();
    let lift = |x: u8| ((x as f32 * brightness).round() as u32).min(255) as u8;
    let adjusted = Color32::from_rgba_unmultiplied(lift(r), lift(g), lift(b), a);
    mix(bg, adjusted, opacity)
}

fn push_tri(mesh: &mut Mesh, a: Pos2, b: Pos2, c: Pos2, color: Color32) {
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(a, color);
    mesh.colored_vertex(b, color);
    mesh.colored_vertex(c, color);
    mesh.add_triangle(i, i + 1, i + 2);
}

fn push_quad(mesh: &mut Mesh, a: Pos2, b: Pos2, c: Pos2, d: Pos2, color: Color32) {
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(a, color);
    mesh.colored_vertex(b, color);
    mesh.colored_vertex(c, color);
    mesh.colored_vertex(d, color);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
}

fn grid_mesh(rect: Rect, cols: usize, rows: usize, color_at: impl Fn(f32, f32) -> Color32) -> Shape {
    let mut mesh = Mesh::default();
    let mut idx = Vec::with_capacity((cols + 1) * (rows + 1));
    for j in 0..=rows {
        let ty = j as f32 / rows as f32;
        for i in 0..=cols {
            let tx = i as f32 / cols as f32;
            let pos = pos2(
                rect.left() + rect.width() * tx,
                rect.top() + rect.height() * ty,
            );
            idx.push(mesh.vertices.len() as u32);
            mesh.colored_vertex(pos, color_at(tx, ty));
        }
    }
    let stride = (cols + 1) as u32;
    for j in 0..rows {
        for i in 0..cols {
            let a = idx[j * stride as usize + i as usize];
            let b = a + 1;
            let c = idx[(j + 1) * stride as usize + i as usize];
            let d = c + 1;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(c, b, d);
        }
    }
    Shape::Mesh(Arc::new(mesh))
}

/// 三段式渐变天空 + 天极径向微光。
fn sky_mesh(rect: Rect, p: &Palette, pole_uv: (f32, f32), look: impl Fn(Color32) -> Color32) -> Shape {
    grid_mesh(rect, 8, 8, |tx, ty| {
        let base = if ty < 0.52 {
            mix(p.sky_top, p.sky_mid, ty / 0.52)
        } else {
            mix(p.sky_mid, p.sky_bottom, (ty - 0.52) / 0.48)
        };
        let dx = (tx - pole_uv.0) * 1.15;
        let dy = (ty - pole_uv.1) * 1.35;
        let dist = (dx * dx + dy * dy).sqrt();
        let glow = (1.0 - dist * 1.35).clamp(0.0, 1.0).powf(1.8);
        let lit = mix(base, p.nebula, glow * if p.is_dark { 0.24 } else { 0.14 });
        look(lit)
    })
}

/// 羽化星云/极光光带：上下边界与两端 alpha 平滑归零，呈柔美银河/极光层。
fn nebula_ribbon_mesh(
    rect: Rect,
    _p: &Palette,
    time: f32,
    y_start: f32,
    y_end: f32,
    half_thickness: f32,
    wave_amp: f32,
    alpha_peak: f32,
    tint: Color32,
    look: impl Fn(Color32) -> Color32,
) -> Shape {
    let steps = 20_usize;
    let mut mesh = Mesh::default();
    let base_col = look(tint);
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let x = rect.left() + rect.width() * t;
        let wave = (t * std::f32::consts::TAU * 1.15 + time * 0.12).sin() * wave_amp * rect.height();
        let cy = rect.top() + rect.height() * (y_start + (y_end - y_start) * t) + wave;
        let env = (t * std::f32::consts::PI).sin().max(0.0).powf(0.85);
        let thick = rect.height() * half_thickness * (0.65 + 0.35 * env);
        let y_top = (cy - thick).clamp(rect.top(), rect.bottom());
        let y_mid = cy.clamp(rect.top(), rect.bottom());
        let y_bot = (cy + thick).clamp(rect.top(), rect.bottom());
        let zero = Color32::TRANSPARENT;
        let core = with_alpha(base_col, alpha_peak * env);
        mesh.colored_vertex(pos2(x, y_top), zero);
        mesh.colored_vertex(pos2(x, y_mid), core);
        mesh.colored_vertex(pos2(x, y_bot), zero);
    }
    for i in 0..steps {
        let k = (i * 3) as u32;
        // 上半羽化带
        mesh.add_triangle(k, k + 3, k + 1);
        mesh.add_triangle(k + 1, k + 3, k + 4);
        // 下半羽化带
        mesh.add_triangle(k + 1, k + 4, k + 2);
        mesh.add_triangle(k + 2, k + 4, k + 5);
    }
    Shape::Mesh(Arc::new(mesh))
}

/// 柔光径向光晕（严格限制在 rect 内的三角扇，中心不透明、边缘透明）。
fn radial_glow_mesh(rect: Rect, center: Pos2, radius: f32, color: Color32, alpha: f32) -> Option<Shape> {
    if radius <= 1.0 || alpha <= 0.002 || !center.x.is_finite() || !center.y.is_finite() {
        return None;
    }
    let c = clamp_pos(center, rect);
    let segs = 24_usize;
    let mut mesh = Mesh::default();
    mesh.colored_vertex(c, with_alpha(color, alpha));
    for i in 0..=segs {
        let ang = (i as f32 / segs as f32) * std::f32::consts::TAU;
        let pt = clamp_pos(pos2(center.x + radius * ang.cos(), center.y + radius * ang.sin()), rect);
        mesh.colored_vertex(pt, Color32::TRANSPARENT);
    }
    for i in 0..segs {
        mesh.add_triangle(0, (i + 1) as u32, (i + 2) as u32);
    }
    Some(Shape::Mesh(Arc::new(mesh)))
}

/// 四芒星闪耀（纯三角网格，严格位于 rect 内）。
fn four_point_star_shape(rect: Rect, center: Pos2, outer: f32, inner: f32, color: Color32) -> Option<Shape> {
    if !inside_margin(center, rect, outer + 0.5) || outer <= 0.5 {
        return None;
    }
    let mut mesh = Mesh::default();
    mesh.colored_vertex(center, color);
    for i in 0..8 {
        let r = if i % 2 == 0 { outer } else { inner };
        let a = -std::f32::consts::FRAC_PI_2 + i as f32 * std::f32::consts::FRAC_PI_4;
        mesh.colored_vertex(pos2(center.x + r * a.cos(), center.y + r * a.sin()), color);
    }
    for i in 0..8 {
        let a = 1 + i as u32;
        let b = 1 + ((i + 1) % 8) as u32;
        mesh.add_triangle(0, a, b);
    }
    Some(Shape::Mesh(Arc::new(mesh)))
}

/// 等轴测三面体素方块（顶面高光 + 左面中调 + 右面暗面），严格校验所有顶点位于 rect 内。
fn push_iso_cube(
    mesh: &mut Mesh,
    rect: Rect,
    top_center: Pos2,
    rx: f32,
    ry: f32,
    height: f32,
    top_c: Color32,
    left_c: Color32,
    right_c: Color32,
) {
    let t_n = pos2(top_center.x, top_center.y - ry);
    let t_e = pos2(top_center.x + rx, top_center.y);
    let t_s = pos2(top_center.x, top_center.y + ry);
    let t_w = pos2(top_center.x - rx, top_center.y);
    let b_e = pos2(t_e.x, t_e.y + height);
    let b_s = pos2(t_s.x, t_s.y + height);
    let b_w = pos2(t_w.x, t_w.y + height);
    let pts = [t_n, t_e, t_s, t_w, b_e, b_s, b_w];
    if pts.iter().any(|q| !inside_margin(*q, rect, 0.5)) {
        return;
    }
    push_quad(mesh, t_n, t_e, t_s, t_w, top_c);
    push_quad(mesh, t_w, t_s, b_s, b_w, left_c);
    push_quad(mesh, t_s, t_e, b_e, b_s, right_c);
}

/// 绘制体素浮岛/晶体建筑群（每套主题拥有独立轮廓：星港天文台 / 青森阶梯岛 / 琥珀烽火塔 / 暮紫浮晶群）。
fn voxel_island_shapes(
    rect: Rect,
    p: &Palette,
    hero_mode: bool,
    time: f32,
    look: impl Fn(Color32) -> Color32,
) -> Vec<Shape> {
    let min_dim = rect.width().min(rect.height());
    if min_dim < 70.0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    let unit = if hero_mode {
        (min_dim * 0.056).clamp(7.0, 15.0)
    } else {
        (min_dim * 0.028).clamp(7.0, 14.0)
    };
    let rx = unit;
    let ry = unit * 0.52;
    let h = unit * 0.92;

    let bob = (time * 0.9).sin() * (unit * 0.14);
    let anchor = if hero_mode {
        pos2(rect.left() + rect.width() * 0.65, rect.top() + rect.height() * 0.58 + bob)
    } else {
        pos2(rect.left() + rect.width() * 0.82, rect.top() + rect.height() * 0.54 + bob)
    };

    let c_top = look(p.voxel_top);
    let c_left = look(p.voxel_left);
    let c_right = look(p.voxel_right);
    let c_beacon = look(p.trail_bright);
    let c_beacon_l = look(p.trail);
    let c_beacon_r = look(p.accent);

    // 浮岛底座微弱托光
    if let Some(glow) = radial_glow_mesh(
        rect,
        pos2(anchor.x, anchor.y + h * 1.4),
        unit * 4.2,
        look(p.nebula),
        if p.is_dark { 0.22 } else { 0.14 },
    ) {
        out.push(glow);
    }

    let mut mesh = Mesh::default();
    let place = |mesh: &mut Mesh, gx: f32, gy: f32, gz: f32, scale: f32, beacon: bool| {
        let cx = anchor.x + (gx - gy) * rx * 0.98;
        let cy = anchor.y + (gx + gy) * ry * 0.98 - gz * h * 0.96;
        let (tc, lc, rc) = if beacon {
            (c_beacon, c_beacon_l, c_beacon_r)
        } else {
            (c_top, c_left, c_right)
        };
        push_iso_cube(mesh, rect, pos2(cx, cy), rx * scale, ry * scale, h * scale, tc, lc, rc);
    };

    // 按由后到前、由下到上的画家顺序堆叠等轴测体素块
    match p.preset {
        AppearancePreset::Starport => {
            // 底部锥尖浮岛基座
            place(&mut mesh, 0.0, 0.0, -2.0, 0.85, false);
            place(&mut mesh, 0.0, 0.0, -1.0, 1.0, false);
            place(&mut mesh, -1.0, 0.0, -1.0, 0.95, false);
            place(&mut mesh, 0.0, -1.0, -1.0, 0.95, false);
            // 中层观测台平台
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (-1.0, 0.0), (1.0, -1.0), (0.0, 0.0), (-1.0, 1.0), (1.0, 0.0), (0.0, 1.0)] {
                place(&mut mesh, gx, gy, 0.0, 1.0, false);
            }
            // 星港发光信标塔
            place(&mut mesh, 0.0, 0.0, 1.0, 0.95, false);
            place(&mut mesh, 0.0, 0.0, 2.0, 0.78, true);
            // 轨道伴飞体素小块
            place(&mut mesh, -2.4, -1.2, 1.8, 0.48, true);
            place(&mut mesh, 2.3, -1.8, 2.2, 0.42, false);
        }
        AppearancePreset::Aomori => {
            // 青森层叠梯田浮岛 + 几何雪松 + 灯笼块
            place(&mut mesh, 0.0, 0.0, -1.7, 0.9, false);
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                place(&mut mesh, gx, gy, -0.4, 1.0, false);
            }
            place(&mut mesh, -0.5, -0.5, 0.6, 0.95, false);
            place(&mut mesh, 0.5, -0.5, 0.6, 0.95, false);
            // 几何体素树冠
            place(&mut mesh, -0.5, -0.5, 1.5, 0.72, false);
            place(&mut mesh, -0.5, -0.5, 2.2, 0.46, true);
            // 崖边暖灯体素块
            place(&mut mesh, 1.2, 0.8, 0.55, 0.46, true);
            place(&mut mesh, -2.2, 0.4, 1.4, 0.38, false);
        }
        AppearancePreset::Amber => {
            // 琥珀阶梯圣殿/烽火观测塔
            place(&mut mesh, 0.0, 0.0, -1.5, 1.0, false);
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                place(&mut mesh, gx, gy, -0.3, 1.0, false);
            }
            place(&mut mesh, 0.0, 0.0, 0.7, 1.0, false);
            place(&mut mesh, 0.0, 0.0, 1.65, 0.85, false);
            place(&mut mesh, 0.0, 0.0, 2.55, 0.62, true);
            place(&mut mesh, 2.0, -0.9, 1.1, 0.45, true);
            place(&mut mesh, -2.1, -0.6, 1.6, 0.40, false);
        }
        AppearancePreset::Twilight => {
            // 暮紫悬浮棱晶簇 + 环绕魔方
            place(&mut mesh, 0.0, 0.0, -1.6, 0.8, false);
            for &(gx, gy) in &[(-1.0, 0.0), (0.0, -1.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                place(&mut mesh, gx, gy, -0.3, 0.95, false);
            }
            place(&mut mesh, 0.0, 0.0, 0.9, 0.92, true);
            place(&mut mesh, 0.0, 0.0, 1.9, 0.64, true);
            place(&mut mesh, -1.8, -1.1, 1.5, 0.52, false);
            place(&mut mesh, 1.9, -0.7, 1.9, 0.48, true);
            place(&mut mesh, 1.4, 1.5, 0.9, 0.42, false);
        }
    }

    if !mesh.indices.is_empty() {
        out.push(Shape::Mesh(Arc::new(mesh)));
    }
    out
}

/// 分层低多边形光影山脊（交替受光面/背光面，清晰可读而不暗沉）。
fn ridge_mesh(
    rect: Rect,
    base_y: f32,
    amp_y: f32,
    segments: usize,
    color: Color32,
    highlight: Color32,
    rng: &mut Rng,
    look: impl Fn(Color32) -> Color32,
) -> (Shape, Vec<Pos2>) {
    let bottom = rect.bottom();
    let mut ridge = Vec::with_capacity(segments + 1);
    let mut prev = 0.42_f32;
    for i in 0..=segments {
        let tx = i as f32 / segments as f32;
        let x = rect.left() + rect.width() * tx;
        let raw = rng.range(0.18, 1.0);
        let h = prev * 0.38 + raw * 0.62;
        prev = h;
        let y = (base_y - amp_y * h).clamp(rect.top(), bottom);
        ridge.push(pos2(x, y));
    }
    let mut mesh = Mesh::default();
    let lit_col = mix(color, highlight, 0.22);
    let shade_col = mix(color, Color32::BLACK, 0.22);
    for i in 0..segments {
        let p0 = ridge[i];
        let p1 = ridge[i + 1];
        let b0 = pos2(p0.x, bottom);
        let b1 = pos2(p1.x, bottom);
        // 面向右上天极光的一侧受光更亮
        let rising = p1.y < p0.y;
        let c1 = look(if rising { lit_col } else { color });
        let c2 = look(if rising { color } else { shade_col });
        push_tri(&mut mesh, p0, p1, b1, c1);
        push_tri(&mut mesh, p0, b1, b0, c2);
    }
    (Shape::Mesh(Arc::new(mesh)), ridge)
}

/// 水平薄雾层：柔和分隔远近山脊，增强空气透视感。
fn horizon_mist_mesh(rect: Rect, y_top_frac: f32, y_bot_frac: f32, color: Color32, alpha: f32) -> Shape {
    let y0 = rect.top() + rect.height() * y_top_frac;
    let y1 = rect.top() + rect.height() * y_bot_frac;
    let mut mesh = Mesh::default();
    let top_c = Color32::TRANSPARENT;
    let bot_c = with_alpha(color, alpha);
    mesh.colored_vertex(pos2(rect.left(), y0), top_c);
    mesh.colored_vertex(pos2(rect.right(), y0), top_c);
    mesh.colored_vertex(pos2(rect.left(), y1), bot_c);
    mesh.colored_vertex(pos2(rect.right(), y1), bot_c);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    Shape::Mesh(Arc::new(mesh))
}

/// 构造完整程序化「星轨」艺术场景。
/// `hero_mode` 为 true 时聚焦于首页横幅构图（星轨更醒目、体素浮岛更靠近右视觉中心）；
/// 为 false 时作为窗口底层全局画布，节奏更克制耐看。
fn compose_scene(
    rect: Rect,
    p: &Palette,
    a: &AppearanceSettings,
    time: f32,
    hero_mode: bool,
) -> Vec<Shape> {
    if !rect.is_positive()
        || !rect.min.x.is_finite() || !rect.min.y.is_finite()
        || !rect.max.x.is_finite() || !rect.max.y.is_finite()
    {
        return Vec::new();
    }
    let time = if a.motion == MotionPreference::Reduced || !time.is_finite() {
        0.0
    } else {
        time
    };
    let brightness = a.background_brightness.to_f32().clamp(0.0, 2.0);
    let opacity = a.background_opacity.to_f32().clamp(0.0, 1.0);
    if !hero_mode && opacity <= 0.001 {
        return vec![Shape::rect_filled(rect, CornerRadius::ZERO, p.bg)];
    }

    let look = |c: Color32| apply_look(c, p.bg, brightness, opacity);
    let seed = fnv1a(&format!(
        "{:?}|{}|{}|{}x{}|{}",
        p.preset,
        p.is_dark,
        hero_mode,
        rect.width() as u32,
        rect.height() as u32,
        rect.min
    ));
    let mut rng = Rng::new(seed);
    let mut shapes = Vec::with_capacity(140);

    let pole_uv = if hero_mode { (0.78_f32, 0.24_f32) } else { (0.76_f32, 0.18_f32) };
    let pole = pos2(rect.left() + rect.width() * pole_uv.0, rect.top() + rect.height() * pole_uv.1);

    // 1) 三段式渐变天空 + 天极径向光晕
    shapes.push(sky_mesh(rect, p, pole_uv, &look));

    // 2) 星云 / 极光羽化光带
    let (neb_y0, neb_y1, neb_alpha) = match p.preset {
        AppearancePreset::Starport => (0.58, 0.14, if p.is_dark { 0.26 } else { 0.16 }),
        AppearancePreset::Aomori => (0.36, 0.20, if p.is_dark { 0.30 } else { 0.18 }),
        AppearancePreset::Amber => (0.64, 0.24, if p.is_dark { 0.24 } else { 0.16 }),
        AppearancePreset::Twilight => (0.52, 0.12, if p.is_dark { 0.30 } else { 0.18 }),
    };
    shapes.push(nebula_ribbon_mesh(
        rect,
        p,
        time,
        neb_y0,
        neb_y1,
        0.24,
        0.045,
        neb_alpha * if hero_mode { 1.15 } else { 0.85 },
        p.nebula,
        &look,
    ));
    // 第二道细辅光带，增加星河层次
    shapes.push(nebula_ribbon_mesh(
        rect,
        p,
        time + 4.0,
        (neb_y0 + 0.12).min(0.85),
        (neb_y1 + 0.14).min(0.70),
        0.13,
        -0.032,
        neb_alpha * 0.55,
        p.trail_bright,
        &look,
    ));

    // 3) 繁星点点与星座连线
    let area = rect.width() * rect.height();
    let n_stars = (area / 5200.0).clamp(18.0, if hero_mode { 72.0 } else { 110.0 }) as usize;
    let star_base = if p.is_dark { p.trail_bright } else { p.trail };
    let mut anchors: Vec<Pos2> = Vec::with_capacity(8);
    for idx in 0..n_stars {
        let r = rng.range(0.6, 1.9);
        let x = rect.left() + rng.range(0.03, 0.97) * rect.width();
        let y = rect.top() + rng.range(0.03, 0.68) * rect.height();
        let bound = if rect.width() > 2.0 * r && rect.height() > 2.0 * r {
            Rect::from_min_max(
                pos2(rect.left() + r, rect.top() + r),
                pos2(rect.right() - r, rect.bottom() - r),
            )
        } else {
            rect
        };
        let c = clamp_pos(pos2(x, y), bound);
        let freq = rng.range(0.6, 2.0);
        let phase = rng.range(0.0, std::f32::consts::TAU);
        let twinkle = 0.66 + 0.34 * (time * freq + phase).sin();
        let a_mul = if p.is_dark { 0.62 } else { 0.34 } * twinkle;
        let star_col = with_alpha(look(star_base), a_mul);
        shapes.push(Shape::circle_filled(c, r, star_col));
        if idx < 7 && x > rect.left() + rect.width() * 0.36 && y < rect.top() + rect.height() * 0.54 {
            anchors.push(c);
            if r > 1.25 {
                if let Some(flare) = four_point_star_shape(
                    rect,
                    c,
                    r * 3.4,
                    r * 0.75,
                    with_alpha(look(p.trail_bright), if p.is_dark { 0.72 } else { 0.42 } * twinkle),
                ) {
                    shapes.push(flare);
                }
            }
        }
    }
    // 细腻星座连线
    if anchors.len() >= 3 {
        anchors.sort_by(|a, b| a.x.total_cmp(&b.x));
        let const_stroke = Stroke::new(
            0.9,
            with_alpha(look(p.trail), if p.is_dark { 0.24 } else { 0.18 }),
        );
        for pair in anchors.windows(2) {
            if (pair[1] - pair[0]).length() < rect.width() * 0.34 {
                if let Some((s, e)) = clip_segment(pair[0], pair[1], rect) {
                    shapes.push(Shape::Path(PathShape::line(vec![s, e], const_stroke)));
                }
            }
        }
    }

    // 4) 核心标志：双层发光同心星轨弧 + 彗星领航四芒星
    let span = rect.width().max(rect.height());
    let n_arcs = if hero_mode { 11_usize } else { 12_usize };
    let steps = 40_usize;
    for i in 0..n_arcs {
        let frac = i as f32 / n_arcs as f32;
        let radius = span * (0.095 + frac * 0.68) + rng.range(-4.0, 4.0);
        let a0 = rng.range(0.0, std::f32::consts::TAU) + time * (0.012 + (1.0 - frac) * 0.014);
        let arc_len = rng.range(0.55, 1.48);
        let a1 = a0 + arc_len;
        let is_major = i % 2 == 0 || i == 1;
        let core_w = if is_major { rng.range(1.6, 2.5) } else { rng.range(0.95, 1.45) };
        let pts: Vec<Pos2> = (0..=steps)
            .map(|k| {
                let ang = a0 + (a1 - a0) * (k as f32 / steps as f32);
                pos2(pole.x + radius * ang.cos(), pole.y + radius * ang.sin())
            })
            .collect();
        let runs = clipped_polyline(&pts, rect);
        let base_a = if hero_mode {
            if p.is_dark { 0.62 } else { 0.44 }
        } else if p.is_dark {
            0.40
        } else {
            0.28
        };
        let core_alpha = (base_a * if is_major { 1.0_f32 } else { 0.58_f32 }).clamp(0.0, 0.92);
        let halo_w = (core_w * 2.4).min(4.8);
        let halo_stroke = Stroke::new(halo_w, with_alpha(look(p.trail), core_alpha * 0.24));
        let core_stroke = Stroke::new(
            core_w,
            with_alpha(look(if is_major { p.trail_bright } else { p.trail }), core_alpha),
        );
        if is_major && rect.width() > halo_w * 2.0 && rect.height() > halo_w * 2.0 {
            let halo_rect = rect.shrink(halo_w * 0.55);
            for run in clipped_polyline(&pts, halo_rect) {
                shapes.push(Shape::Path(PathShape::line(run, halo_stroke)));
            }
        }
        for run in runs {
            shapes.push(Shape::Path(PathShape::line(run, core_stroke)));
        }
        // 主轨末端彗头闪星
        if is_major {
            if let Some(&tip) = pts.last() {
                let flare_r = if hero_mode { 5.2 } else { 4.2 };
                if inside_margin(tip, rect, flare_r + 1.0) {
                    shapes.push(Shape::circle_filled(
                        tip,
                        core_w * 1.15,
                        with_alpha(look(p.trail_bright), (core_alpha * 1.15).min(0.95)),
                    ));
                    if let Some(star) = four_point_star_shape(
                        rect,
                        tip,
                        flare_r,
                        flare_r * 0.24,
                        with_alpha(look(p.trail_bright), (core_alpha * 1.05).min(0.95)),
                    ) {
                        shapes.push(star);
                    }
                }
            }
        }
    }

    // 5) 天极主天体（行星环/新月/星盘/紫月）
    if rect.width() >= 180.0 && rect.height() >= 96.0 {
        let body_r = (rect.height() * if hero_mode { 0.088 } else { 0.044 }).clamp(8.0, 24.0);
        if inside_margin(pole, rect, body_r + 4.0) {
            // 柔和天体光环
            if let Some(glow) = radial_glow_mesh(
                rect,
                pole,
                body_r * 3.8,
                look(p.celestial),
                if p.is_dark { 0.34 } else { 0.26 },
            ) {
                shapes.push(glow);
            }
            // 主天体本体
            shapes.push(Shape::circle_filled(
                pole,
                body_r,
                with_alpha(look(p.celestial), if p.is_dark { 0.90 } else { 0.85 }),
            ));
            // 暗部阴影或新月遮罩
            match p.preset {
                AppearancePreset::Aomori => {
                    let bite = pos2(pole.x + body_r * 0.36, pole.y - body_r * 0.14);
                    if inside_margin(bite, rect, body_r * 0.9) {
                        shapes.push(Shape::circle_filled(bite, body_r * 0.86, look(p.sky_mid)));
                    }
                }
                _ => {
                    let shadow_c = mix(p.celestial, p.sky_top, 0.42);
                    let sh_pos = pos2(pole.x - body_r * 0.18, pole.y + body_r * 0.18);
                    if inside_margin(sh_pos, rect, body_r * 0.72) {
                        shapes.push(Shape::circle_filled(sh_pos, body_r * 0.68, with_alpha(look(shadow_c), 0.35)));
                    }
                }
            }
            // 倾斜行星/星盘轨道环（严格裁剪）
            let tilt = -0.34_f32;
            let ring_rx = body_r * 2.25;
            let ring_ry = body_r * 0.62;
            let ring_pts: Vec<Pos2> = (0..=44)
                .map(|k| {
                    let a = (k as f32 / 44.0) * std::f32::consts::TAU;
                    let lx = ring_rx * a.cos();
                    let ly = ring_ry * a.sin();
                    pos2(
                        pole.x + lx * tilt.cos() - ly * tilt.sin(),
                        pole.y + lx * tilt.sin() + ly * tilt.cos(),
                    )
                })
                .collect();
            let ring_stroke = Stroke::new(
                1.4,
                with_alpha(look(p.trail_bright), if p.is_dark { 0.70 } else { 0.55 }),
            );
            for run in clipped_polyline(&ring_pts, rect) {
                shapes.push(Shape::Path(PathShape::line(run, ring_stroke)));
            }
            // 天极北极星十字星芒
            if let Some(star) = four_point_star_shape(
                rect,
                pos2(pole.x + body_r * 1.7, pole.y - body_r * 1.0),
                body_r * 0.55,
                body_r * 0.14,
                with_alpha(look(p.trail_bright), 0.90),
            ) {
                shapes.push(star);
            }
        }
    }

    // 6) 远景低多边形光影山脊 + 地平线空气薄雾
    let far_y = rect.top() + rect.height() * if hero_mode { 0.80 } else { 0.79 };
    let (far_mesh, _) = ridge_mesh(
        rect,
        far_y,
        rect.height() * if hero_mode { 0.28 } else { 0.26 },
        14,
        p.mountain_far,
        p.nebula,
        &mut rng,
        &look,
    );
    shapes.push(far_mesh);
    shapes.push(horizon_mist_mesh(
        rect,
        0.58,
        0.92,
        look(p.sky_bottom),
        if p.is_dark { 0.32 } else { 0.42 },
    ));

    // 7) 浮空体素建筑/浮岛（在远景山与近景山之间悬浮，富有纵深感）
    shapes.extend(voxel_island_shapes(rect, p, hero_mode, time, &look));

    // 8) 近景低多边形光影山脊 + 山脊边缘轮廓高光
    let near_y = rect.top() + rect.height() * if hero_mode { 0.96 } else { 0.94 };
    let (near_mesh, near_pts) = ridge_mesh(
        rect,
        near_y,
        rect.height() * if hero_mode { 0.22 } else { 0.24 },
        11,
        p.mountain_near,
        p.trail,
        &mut rng,
        &look,
    );
    shapes.push(near_mesh);
    let rim_stroke = Stroke::new(
        1.1,
        with_alpha(look(p.trail), if p.is_dark { 0.30 } else { 0.24 }),
    );
    for run in clipped_polyline(&near_pts, rect) {
        shapes.push(Shape::Path(PathShape::line(run, rim_stroke)));
    }

    shapes
}

/// Hero 中性方向遮罩：左侧文字信息区完全中性易读，星轨/浮岛仅在右侧渐显。
fn scrim_mesh(rect: Rect, p: &Palette) -> Shape {
    grid_mesh(rect, 10, 3, |tx, _ty| {
        let alpha = if tx < 0.56 {
            1.0_f32
        } else {
            1.0 - ((tx - 0.56) / 0.22).clamp(0.0, 1.0)
        };
        with_alpha(p.surface, alpha)
    })
}

/// Deterministic procedural background shapes strictly within `rect`, honoring appearance
/// background_brightness and background_opacity. MotionPreference::Reduced freezes `time` to 0.0.
pub fn background_shapes(
    rect: Rect,
    p: &Palette,
    a: &AppearanceSettings,
    time: f32,
) -> Vec<Shape> {
    compose_scene(rect, p, a, time, false)
}

/// Paint procedural background behind current UI content (call first in panel).
pub fn draw_background(ui: &mut Ui, p: &Palette, a: &AppearanceSettings, time: f32) {
    let rect = ui.available_rect_before_wrap();
    if !rect.is_positive() {
        return;
    }
    let painter = ui.painter().with_clip_rect(rect);
    painter.extend(background_shapes(rect, p, a, time));
}

/// Hero 艺术区域：严格限制在卡片右侧 48% 并内缩，保证不越过左侧文字。
pub fn hero_art_rect(rect: Rect) -> Rect {
    let art_w = rect.width() * 0.48;
    Rect::from_min_max(
        pos2(rect.right() - art_w, rect.top() + 1.0),
        pos2(rect.right() - 1.0, rect.bottom() - 1.0),
    )
}

/// 宽窗完整呈现右侧景观，窄窗逐段淡出直至隐藏。
pub fn hero_art_strength(width: f32) -> f32 {
    if width.is_finite() { ((width - 680.0) / 180.0).clamp(0.0, 1.0) } else { 0.0 }
}

/// 首页 Hero 视觉舞台：中性底板 + 右 48% 受控星轨/浮岛景观 + 左侧中性遮罩 + 子布局容器。
pub fn hero_card(
    ui: &mut Ui,
    p: &Palette,
    a: &AppearanceSettings,
    time: f32,
    content: impl FnOnce(&mut Ui),
) {
    let width: f32 = ui.available_width().max(1.0);
    let height = (232.0 + ((width - 520.0) * 0.075).clamp(-16.0, 26.0)).clamp(216.0, 258.0);
    let (rect, _) = ui.allocate_exact_size(vec2(width, height), egui::Sense::hover());
    if !rect.is_positive() {
        return;
    }
    let radius = CornerRadius::same(p.radius.clamp(0.0, 24.0) as u8);
    let painter = ui.painter().with_clip_rect(rect);
    painter.rect_filled(rect, radius, p.surface);

    let strength = hero_art_strength(width);
    if strength > 0.02 {
        let art_rect = hero_art_rect(rect);
        let mut art_a = a.clone();
        art_a.background_opacity = (a.background_opacity.to_f32().clamp(0.45, 1.0) * strength).clamp(0.0, 1.0);
        painter.with_clip_rect(art_rect).extend(compose_scene(art_rect, p, &art_a, time, true));
        painter.add(scrim_mesh(rect, p));
    }
    painter.rect_stroke(rect, radius, Stroke::new(1.0, p.border), StrokeKind::Inside);

    let inner = rect.shrink2(vec2(20.0, 16.0));
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::LEFT)),
    );
    content(&mut child);
}

/// 设置页主题预设卡的真实迷你美术预览（天空渐变 + 星云 + 星轨弧 + 迷你天体与体素峰）。
pub fn draw_preset_preview(painter: &Painter, rect: Rect, pal: &Palette) {
    if !rect.is_positive() || rect.width() < 16.0 || rect.height() < 12.0 {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    let r = CornerRadius::same(4);
    painter.rect_filled(rect, r, pal.sky_top);

    // 1) 天空渐变
    painter.add(grid_mesh(rect, 4, 3, |tx, ty| {
        let base = if ty < 0.55 {
            mix(pal.sky_top, pal.sky_mid, ty / 0.55)
        } else {
            mix(pal.sky_mid, pal.sky_bottom, (ty - 0.55) / 0.45)
        };
        let glow = (1.0 - ((tx - 0.75).hypot(ty - 0.25)) * 1.4).clamp(0.0, 1.0);
        mix(base, pal.nebula, glow * 0.28)
    }));

    // 2) 三条清晰星轨弧
    let pole = pos2(rect.left() + rect.width() * 0.78, rect.top() + rect.height() * 0.24);
    let span = rect.width().max(rect.height());
    for (i, (rad_mul, a0, a1, w)) in [
        (0.24_f32, 0.8_f32, 3.1_f32, 1.4_f32),
        (0.44, 1.3, 3.5, 1.2),
        (0.64, 1.6, 3.4, 1.0),
    ]
    .iter()
    .enumerate()
    {
        let rad = span * *rad_mul;
        let pts: Vec<Pos2> = (0..=18)
            .map(|k| {
                let ang = a0 + (a1 - a0) * (k as f32 / 18.0);
                pos2(pole.x + rad * ang.cos(), pole.y + rad * ang.sin())
            })
            .collect();
        let col = if i == 0 { pal.trail_bright } else { pal.trail };
        let stroke = Stroke::new(*w, with_alpha(col, if pal.is_dark { 0.85 } else { 0.75 }));
        for run in clipped_polyline(&pts, rect) {
            painter.add(Shape::Path(PathShape::line(run, stroke)));
        }
    }

    // 3) 迷你天体星点
    let moon_r = (rect.height() * 0.13).clamp(2.2, 5.0);
    if inside_margin(pole, rect, moon_r + 1.0) {
        painter.circle_filled(pole, moon_r, pal.celestial);
    }

    // 4) 迷你体素小山与浮块
    let mut mesh = Mesh::default();
    let p0 = pos2(rect.left(), rect.bottom());
    let p1 = pos2(rect.left() + rect.width() * 0.26, rect.top() + rect.height() * 0.68);
    let p2 = pos2(rect.left() + rect.width() * 0.56, rect.bottom());
    let p3 = pos2(rect.left() + rect.width() * 0.76, rect.top() + rect.height() * 0.62);
    let p4 = pos2(rect.right(), rect.bottom());
    push_tri(&mut mesh, p0, p1, p2, pal.mountain_far);
    push_tri(&mut mesh, p2, p3, p4, pal.mountain_near);
    let cube_rx = (rect.height() * 0.14).clamp(3.0, 6.0);
    push_iso_cube(
        &mut mesh,
        rect,
        pos2(rect.left() + rect.width() * 0.52, rect.top() + rect.height() * 0.60),
        cube_rx,
        cube_rx * 0.52,
        cube_rx * 0.9,
        pal.voxel_top,
        pal.voxel_left,
        pal.voxel_right,
    );
    painter.add(Shape::Mesh(Arc::new(mesh)));
    painter.rect_stroke(rect, r, Stroke::new(1.0, pal.border), StrokeKind::Inside);
}

/// deterministic hash for regression tests
#[allow(dead_code)]
pub fn art_signature(rect: Rect, p: &Palette, a: &AppearanceSettings) -> u64 {
    let shapes = background_shapes(rect, p, a, 0.0);
    fnv1a(&format!("{:?}|{:?}|{:?}", p, a, shapes))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use egui::epaint::Primitive;
    use startrail_core::model::{AppearancePreset, ThemeMode};

    fn sample_rect() -> Rect {
        Rect::from_min_size(pos2(12.0, 8.0), vec2(720.0, 420.0))
    }

    fn test_ctx() -> egui::Context {
        let ctx = egui::Context::default();
        assert!(crate::ui::theme::install_system_font(&ctx), "system font required for tessellation");
        let mut warmup = ctx.run_ui(egui::RawInput::default(), |_| {});
        warmup.textures_delta.clear();
        ctx
    }

    fn inside(rect: Rect) -> impl Fn(Pos2) -> bool {
        move |q: Pos2| {
            q.x.is_finite()
                && q.y.is_finite()
                && q.x >= rect.left() - 0.01
                && q.x <= rect.right() + 0.01
                && q.y >= rect.top() - 0.01
                && q.y <= rect.bottom() + 0.01
        }
    }

    fn all_points_finite_and_inside(shapes: &[Shape], rect: Rect) {
        let ok = inside(rect);
        for s in shapes {
            match s {
                Shape::Mesh(m) => {
                    assert!(m.is_valid());
                    assert!(m.indices.len() % 3 == 0);
                    for v in &m.vertices {
                        assert!(ok(v.pos), "mesh vertex out of bounds: {:?}", v.pos);
                    }
                }
                Shape::Path(path) => {
                    assert!(path.points.len() >= 2, "empty/degenerate path");
                    for (idx, q) in path.points.iter().enumerate() {
                        assert!(ok(*q), "path point out of bounds: {:?}", q);
                        if idx > 0 {
                            let d = *q - path.points[idx - 1];
                            assert!(d.length_sq() >= MIN_SEG_LEN * MIN_SEG_LEN,
                                "zero-length path segment at {idx}: {:?} -> {:?}", path.points[idx - 1], q);
                        }
                        if idx > 1 {
                            let d0 = path.points[idx - 1] - path.points[idx - 2];
                            let d1 = *q - path.points[idx - 1];
                            let l0 = d0.length();
                            let l1 = d1.length();
                            if l0 > 0.0 && l1 > 0.0 {
                                assert!(d0.dot(d1) / (l0 * l1) >= -0.55, "sharp reversal at {idx}");
                            }
                        }
                    }
                    assert!(path.stroke.width.is_finite() && path.stroke.width > 0.0);
                }
                Shape::LineSegment { points, stroke } => {
                    for q in points {
                        assert!(ok(*q));
                    }
                    assert!(stroke.width.is_finite());
                }
                Shape::Circle(c) => {
                    assert!(ok(c.center));
                    assert!(c.radius.is_finite() && c.radius >= 0.0);
                }
                Shape::Rect(r) => {
                    assert!(ok(r.rect.min) && ok(r.rect.max));
                }
                _ => {}
            }
        }
    }

    fn assert_tessellation_finite(shapes: &[Shape], rect: Rect) {
        let ctx = test_ctx();
        let clipped: Vec<_> = shapes.iter().map(|s| egui::epaint::ClippedShape::new(rect, s.clone())).collect();
        let primitives = ctx.tessellate(clipped, 1.0);
        assert!(!primitives.is_empty(), "no tessellated primitives");
        let ok = inside(Rect::from_min_max(
            pos2(rect.left() - 2.5, rect.top() - 2.5),
            pos2(rect.right() + 2.5, rect.bottom() + 2.5),
        ));
        for cp in primitives {
            if let Primitive::Mesh(mesh) = cp.primitive {
                assert!(mesh.is_valid());
                for v in &mesh.vertices {
                    assert!(v.pos.x.is_finite() && v.pos.y.is_finite(),
                        "non-finite tessellated vertex: {:?}", v.pos);
                    assert!(v.uv.x.is_finite() && v.uv.y.is_finite());
                    assert!(ok(v.pos), "tessellated vertex out of bounds: {:?}", v.pos);
                }
            }
        }
    }

    #[test]
    fn deterministic_and_bounded_geometry() {
        let p = theme::for_mode(ThemeMode::Dark);
        let a = AppearanceSettings::default();
        let r = sample_rect();
        let s1 = background_shapes(r, &p, &a, 3.25);
        let s2 = background_shapes(r, &p, &a, 3.25);
        assert_eq!(format!("{:?}", s1), format!("{:?}", s2));
        assert!(s1.len() >= 20, "rich StarTrail art should emit sky, nebula, stars, trails, body, voxels, ridges");
        all_points_finite_and_inside(&s1, r);
        assert_tessellation_finite(&s1, r);
        assert_eq!(art_signature(r, &p, &a), art_signature(r, &p, &a));
    }

    #[test]
    fn tessellated_vertices_finite_across_sizes_seeds_and_themes() {
        let sizes = [
            [120.0_f32, 90.0], [280.0, 180.0], [400.0, 240.0],
            [800.0, 520.0], [954.0, 250.0], [1160.0, 760.0], [1600.0, 900.0],
        ];
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let p = theme::palette_for(mode, &AppearanceSettings::with_preset(preset));
                for (si, &[w, h]) in sizes.iter().enumerate() {
                    let rect = Rect::from_min_size(pos2(11.0 + si as f32, 7.0), vec2(w, h));
                    for seed in 0..4 {
                        let mut a = AppearanceSettings::with_preset(preset);
                        a.background_brightness = 0.25 + seed as f32 * 0.38;
                        a.background_opacity = 0.35 + seed as f32 * 0.20;
                        for time in [0.0, 3.25, 17.5] {
                            let shapes = background_shapes(rect, &p, &a, time);
                            all_points_finite_and_inside(&shapes, rect);
                            assert_tessellation_finite(&shapes, rect);
                            let hero = compose_scene(rect, &p, &a, time, true);
                            all_points_finite_and_inside(&hero, rect);
                            assert_tessellation_finite(&hero, rect);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clipped_polyline_splits_on_exit_and_never_backtracks() {
        let r = Rect::from_min_size(pos2(0.0, 0.0), vec2(100.0, 100.0));
        let raw = vec![
            pos2(-50.0, 50.0), pos2(50.0, 50.0), pos2(50.0, 50.0),
            pos2(50.0, 50.0), pos2(50.0, 20.0), pos2(50.0, 80.0),
            pos2(150.0, 80.0), pos2(30.0, 80.0), pos2(30.0, 20.0),
        ];
        let runs = clipped_polyline(&raw, r);
        assert!(!runs.is_empty());
        for run in &runs {
            assert!(run.len() >= 2);
            for (i, &q) in run.iter().enumerate() {
                assert!(inside(r)(q), "point out of rect: {q:?}");
                if i > 0 {
                    assert!((q - run[i - 1]).length_sq() >= MIN_SEG_LEN * MIN_SEG_LEN);
                }
            }
        }
        let shapes: Vec<Shape> = runs
            .iter()
            .map(|run| Shape::Path(PathShape::line(run.clone(), Stroke::new(1.5, Color32::WHITE))))
            .collect();
        assert_tessellation_finite(&shapes, r);
    }

    #[test]
    fn reduced_motion_freezes_time() {
        let p = theme::for_mode(ThemeMode::Light);
        let mut a = AppearanceSettings::default();
        a.motion = MotionPreference::Reduced;
        let r = sample_rect();
        assert_eq!(
            format!("{:?}", background_shapes(r, &p, &a, 0.0)),
            format!("{:?}", background_shapes(r, &p, &a, 42.0))
        );
    }

    #[test]
    fn brightness_opacity_and_degenerate_rects() {
        let p = theme::for_mode(ThemeMode::Dark);
        let mut a = AppearanceSettings::default();
        let r = sample_rect();
        let base = art_signature(r, &p, &a);
        a.background_brightness = 0.45;
        assert_ne!(art_signature(r, &p, &a), base);
        a.background_opacity = 0.0;
        assert_eq!(background_shapes(r, &p, &a, 0.0), vec![Shape::rect_filled(r, CornerRadius::ZERO, p.bg)]);
        let dim = apply_look(Color32::WHITE, p.bg, 0.25, 1.0);
        assert_eq!(dim.r(), 64);
        assert_eq!(dim.a(), 255);
        assert_eq!(apply_look(Color32::WHITE, p.bg, 1.0, 0.0), p.bg);
        assert_eq!(apply_look(Color32::WHITE, p.bg, 1.0, 1.0), Color32::WHITE);
        assert!(background_shapes(Rect::NOTHING, &p, &a, 0.0).is_empty());
        assert!(background_shapes(
            Rect::from_min_size(pos2(f32::NAN, 0.0), vec2(100.0, 100.0)),
            &p,
            &a,
            0.0
        )
        .is_empty());
    }

    #[test]
    fn hero_scrim_reveals_right_art_and_keeps_finite_geometry() {
        let r = sample_rect();
        let p = theme::for_mode(ThemeMode::Dark);
        let Shape::Mesh(mesh) = scrim_mesh(r, &p) else {
            panic!("scrim must be a mesh");
        };
        assert!(mesh.is_valid());
        for v in &mesh.vertices {
            assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
            assert!(inside(r)(v.pos));
        }
        let left_alpha = mesh.vertices[0].color.a();
        let right_alpha = mesh.vertices[8].color.a();
        assert!(left_alpha > right_alpha, "right art should be less covered by scrim");
        assert_tessellation_finite(&[scrim_mesh(r, &p)], r);
    }

    #[test]
    fn hero_art_stays_in_right_half_and_fades_on_narrow_windows() {
        let r = Rect::from_min_size(pos2(20.0, 40.0), vec2(900.0, 240.0));
        let art = hero_art_rect(r);
        assert!((art.width() / r.width() - 0.48).abs() < 0.005);
        assert!(art.left() >= r.left() + r.width() * 0.45);
        assert!(art.right() <= r.right() && art.top() >= r.top() && art.bottom() <= r.bottom());
        assert_eq!(hero_art_strength(600.0), 0.0);
        assert!(hero_art_strength(800.0) > 0.0 && hero_art_strength(800.0) < 1.0);
        assert_eq!(hero_art_strength(1160.0), 1.0);
        assert_eq!(hero_art_strength(f32::NAN), 0.0);
    }

    #[test]
    fn preset_preview_and_hero_card_tessellate_cleanly() {
        let ctx = test_ctx();
        let mut input = egui::RawInput::default();
        input.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, vec2(820.0, 620.0)));
        let a = AppearanceSettings::default();
        let mut out = ctx.run_ui(input, |ui| {
            let p = theme::for_mode(ThemeMode::Dark);
            draw_background(ui, &p, &a, 1.5);
            hero_card(ui, &p, &a, 1.5, |ui| {
                ui.label("星轨首页");
            });
            for preset in AppearancePreset::ALL {
                let pal = theme::palette_for(ThemeMode::Dark, &AppearanceSettings::with_preset(preset));
                let (r, _) = ui.allocate_exact_size(vec2(96.0, 44.0), egui::Sense::hover());
                draw_preset_preview(ui.painter(), r, &pal);
            }
        });
        out.textures_delta.clear();
        assert_tessellation_finite(
            &out.shapes.iter().map(|cs| cs.shape.clone()).collect::<Vec<_>>(),
            Rect::from_min_size(Pos2::ZERO, vec2(820.0, 620.0)),
        );
    }
}
