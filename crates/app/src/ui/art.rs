//! 原创程序化「星轨 StarTrail」建筑感视觉艺术引擎：
//! - 克制大气天空过渡 + 刻意留白的星野
//! - 3–4 道利落同心星轨弧 + 领航四芒星 + 极简天体剪影
//! - 阶梯式体素地平线与等轴测三面建筑体素景观（四套预设独立建筑轮廓）
//! - 实例陈列库封面微景观与设置页迷你预设预览
//! 全部几何由确定性 PRNG 生成，所有圆弧与连线经 Liang-Barsky 严格裁剪并拆分去重，
//! 保证 egui painter / tessellator 仅收到有限、非退化、严格位于目标矩形内的顶点。

use crate::ui::icons;
use crate::ui::theme::{self, Palette};
use egui::epaint::PathShape;
use egui::{
    Align, Color32, CornerRadius, Layout, Mesh, Painter, Pos2, Rect, Shape, Stroke, StrokeKind, Ui,
    UiBuilder, pos2, vec2,
};
use startrail_core::model::{AppearancePreset, AppearanceSettings, LoaderType, MotionPreference};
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

/// 依据目标矩形与右侧圆角半径，将右边缘上的 X 坐标收敛到圆角弧内，杜绝矩形网格角点戳出圆角卡片。
fn clamp_right_round_x(x: f32, y: f32, rect: Rect, r: f32) -> f32 {
    if r <= 0.5 {
        return x.clamp(rect.left(), rect.right());
    }
    let r = r.min(rect.height() * 0.5).min(rect.width() * 0.5);
    let dy = if y < rect.top() + r {
        (rect.top() + r) - y
    } else if y > rect.bottom() - r {
        y - (rect.bottom() - r)
    } else {
        0.0
    };
    let max_x = if dy > 0.0 {
        let dx = (r * r - dy * dy).max(0.0).sqrt();
        rect.right() - r + dx
    } else {
        rect.right()
    };
    x.clamp(rect.left(), max_x)
}

/// 生成贴合右侧圆角的平滑渐变网格（顶部/底部自动加入圆角细分行）。
fn rounded_right_grid_mesh(
    rect: Rect,
    right_radius: f32,
    cols: usize,
    color_at: impl Fn(f32, f32) -> Color32,
) -> Shape {
    let h = rect.height().max(1.0);
    let r = right_radius.clamp(0.0, h * 0.45);
    let mut ys: Vec<f32> = Vec::with_capacity(14);
    if r > 0.5 {
        let top_end = (r / h).clamp(0.01, 0.45);
        let bot_start = (1.0 - r / h).clamp(0.55, 0.99);
        for &k in &[0.0_f32, 0.25, 0.55, 1.0] {
            ys.push(top_end * k);
        }
        for &mid in &[0.38_f32, 0.56, 0.74] {
            if mid > top_end + 0.02 && mid < bot_start - 0.02 {
                ys.push(mid);
            }
        }
        for &k in &[1.0_f32, 0.55, 0.25, 0.0] {
            ys.push(1.0 - (1.0 - bot_start) * k);
        }
    } else {
        for j in 0..=6 {
            ys.push(j as f32 / 6.0);
        }
    }
    let rows = ys.len() - 1;
    let mut mesh = Mesh::default();
    let mut idx = Vec::with_capacity((cols + 1) * (rows + 1));
    for &ty in &ys {
        let y = rect.top() + h * ty;
        for i in 0..=cols {
            let tx = i as f32 / cols as f32;
            let raw_x = rect.left() + rect.width() * tx;
            let x = clamp_right_round_x(raw_x, y, rect, r);
            idx.push(mesh.vertices.len() as u32);
            mesh.colored_vertex(pos2(x, y), color_at(tx, ty));
        }
    }
    let stride = (cols + 1) as usize;
    for j in 0..rows {
        for i in 0..cols {
            let a = idx[j * stride + i];
            let b = a + 1;
            let c = idx[(j + 1) * stride + i];
            let d = c + 1;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(c, b, d);
        }
    }
    Shape::Mesh(Arc::new(mesh))
}

/// 克制大气天空渐变，仅向天极方向给出极轻的空气透视过渡；在 Hero 模式下自动贴合右侧圆角。
fn sky_mesh(
    rect: Rect,
    p: &Palette,
    pole_uv: (f32, f32),
    right_radius: f32,
    look: impl Fn(Color32) -> Color32,
) -> Shape {
    rounded_right_grid_mesh(rect, right_radius, 8, |tx, ty| {
        let base = if ty < 0.56 {
            mix(p.sky_top, p.sky_mid, ty / 0.56)
        } else {
            mix(p.sky_mid, p.sky_bottom, (ty - 0.56) / 0.44)
        };
        let dx = (tx - pole_uv.0) * 1.1;
        let dy = (ty - pole_uv.1) * 1.3;
        let dist = (dx * dx + dy * dy).sqrt();
        let lift = (1.0 - dist * 1.25).clamp(0.0, 1.0).powf(2.0);
        let lit = mix(base, p.nebula, lift * if p.is_dark { 0.11 } else { 0.06 });
        look(lit)
    })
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

/// 绘制沉稳建筑感等轴测体素景观（星港观星台 / 青森阶梯雪松 / 琥珀砂岩烽火台 / 暮紫玄武晶碑）。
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
        (min_dim * 0.062).clamp(8.0, 16.0)
    } else {
        (min_dim * 0.028).clamp(7.0, 14.0)
    };
    let rx = unit;
    let ry = unit * 0.50;
    let h = unit * 0.90;

    let bob = (time * 0.65).sin() * (unit * 0.08);
    let anchor = if hero_mode {
        pos2(rect.left() + rect.width() * 0.66, rect.top() + rect.height() * 0.72 + bob)
    } else {
        pos2(rect.left() + rect.width() * 0.80, rect.top() + rect.height() * 0.66 + bob)
    };

    let c_top = look(p.voxel_top);
    let c_left = look(p.voxel_left);
    let c_right = look(p.voxel_right);
    let c_muted_top = look(mix(p.voxel_top, p.mountain_far, 0.38));
    let c_muted_left = look(mix(p.voxel_left, p.mountain_far, 0.34));
    let c_muted_right = look(mix(p.voxel_right, p.mountain_near, 0.30));
    let c_beacon = look(p.trail_bright);
    let c_beacon_l = look(p.trail);
    let c_beacon_r = look(p.accent);

    let mut mesh = Mesh::default();
    let place = |mesh: &mut Mesh, gx: f32, gy: f32, gz: f32, scale: f32, tone: u8| {
        let cx = anchor.x + (gx - gy) * rx * 0.98;
        let cy = anchor.y + (gx + gy) * ry * 0.98 - gz * h * 0.96;
        let (tc, lc, rc) = match tone {
            2 => (c_beacon, c_beacon_l, c_beacon_r),
            1 => (c_muted_top, c_muted_left, c_muted_right),
            _ => (c_top, c_left, c_right),
        };
        push_iso_cube(mesh, rect, pos2(cx, cy), rx * scale, ry * scale, h * scale, tc, lc, rc);
    };

    match p.preset {
        AppearancePreset::Starport => {
            // 阶梯式星港观星台基座 + 纤细星光信标
            for &(gx, gy) in &[(-2.0, -1.0), (-1.0, -2.0), (0.0, -2.0), (-2.0, 0.0), (1.0, -2.0)] {
                place(&mut mesh, gx, gy, -0.8, 1.0, 1);
            }
            for &(gx, gy) in &[
                (-1.0, -1.0), (0.0, -1.0), (1.0, -1.0),
                (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0),
                (-1.0, 1.0), (0.0, 1.0), (1.0, 1.0),
            ] {
                place(&mut mesh, gx, gy, 0.0, 1.0, 0);
            }
            // 上层观星露台与灯塔
            place(&mut mesh, 0.0, -1.0, 1.0, 1.0, 1);
            place(&mut mesh, 0.0, 0.0, 1.0, 1.0, 0);
            place(&mut mesh, 0.0, 0.0, 2.0, 0.88, 0);
            place(&mut mesh, 0.0, 0.0, 2.95, 0.64, 2);
            // 伴随星轨漂浮的微小体素块
            place(&mut mesh, -2.5, -1.5, 2.1, 0.42, 2);
            place(&mut mesh, 2.1, -1.9, 2.6, 0.36, 1);
        }
        AppearancePreset::Aomori => {
            // 青森层叠山台 + 几何雪松 + 暖光灯笼
            for &(gx, gy) in &[(-2.0, -1.0), (-1.0, -2.0), (0.0, -2.0)] {
                place(&mut mesh, gx, gy, -0.8, 1.0, 1);
            }
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0), (1.0, 1.0)] {
                place(&mut mesh, gx, gy, 0.0, 1.0, 0);
            }
            place(&mut mesh, -0.5, -0.5, 1.0, 0.95, 0);
            place(&mut mesh, 0.5, -0.5, 1.0, 0.95, 1);
            place(&mut mesh, -0.5, -0.5, 1.9, 0.72, 0);
            place(&mut mesh, -0.5, -0.5, 2.65, 0.44, 2);
            place(&mut mesh, 1.15, 0.75, 0.9, 0.44, 2);
        }
        AppearancePreset::Amber => {
            // 琥珀阶梯砂岩台地与守望塔
            for &(gx, gy) in &[(-2.0, -1.0), (-1.0, -2.0), (0.0, -2.0), (1.0, -2.0)] {
                place(&mut mesh, gx, gy, -0.7, 1.0, 1);
            }
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (1.0, -1.0), (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                place(&mut mesh, gx, gy, 0.0, 1.0, 0);
            }
            place(&mut mesh, 0.0, 0.0, 1.0, 0.98, 0);
            place(&mut mesh, 0.0, 0.0, 1.95, 0.80, 1);
            place(&mut mesh, 0.0, 0.0, 2.8, 0.56, 2);
            place(&mut mesh, 2.0, -1.0, 1.4, 0.40, 2);
        }
        AppearancePreset::Twilight => {
            // 暮紫玄武岩台地与双晶碑
            for &(gx, gy) in &[(-1.0, -1.0), (0.0, -1.0), (-1.0, 0.0), (0.0, 0.0), (1.0, 0.0), (0.0, 1.0)] {
                place(&mut mesh, gx, gy, 0.0, 1.0, 1);
            }
            place(&mut mesh, -0.4, -0.3, 1.0, 0.85, 0);
            place(&mut mesh, -0.4, -0.3, 1.9, 0.60, 2);
            place(&mut mesh, 0.85, -0.5, 1.0, 0.62, 0);
            place(&mut mesh, 0.85, -0.5, 1.7, 0.44, 2);
            place(&mut mesh, -1.9, -1.3, 1.8, 0.42, 0);
        }
    }

    if !mesh.indices.is_empty() {
        out.push(Shape::Mesh(Arc::new(mesh)));
    }
    out
}

/// 建筑感阶梯式体素地平线轮廓：干净的方阶台地，底部贴合右侧圆角，彻底替代尖刺锯齿山峰。
fn stepped_horizon_mesh(
    rect: Rect,
    base_y: f32,
    amp_y: f32,
    steps: usize,
    right_radius: f32,
    color: Color32,
    shade: Color32,
    rng: &mut Rng,
    look: impl Fn(Color32) -> Color32,
) -> Shape {
    let bottom = rect.bottom();
    let r = right_radius.clamp(0.0, rect.height() * 0.45);
    let mut mesh = Mesh::default();
    let step_w = rect.width() / steps.max(1) as f32;
    let main_c = look(color);
    let alt_c = look(mix(color, shade, 0.14));
    let mut prev_h = 0.45_f32;
    for i in 0..steps {
        let x0 = rect.left() + step_w * i as f32;
        let x1 = if i + 1 == steps { rect.right() } else { x0 + step_w };
        let raw = rng.range(0.18, 0.92);
        let h = prev_h * 0.45 + raw * 0.55;
        prev_h = h;
        let y_top = (base_y - amp_y * h).clamp(rect.top(), bottom);
        let col = if i % 2 == 0 { main_c } else { alt_c };
        if i + 1 == steps && r > 0.5 && bottom - r > y_top {
            // 最后一阶右底角按圆角弧分段收敛，严禁方角戳出圆角舞台
            let y_split = (bottom - r).max(y_top);
            push_quad(&mut mesh, pos2(x0, y_top), pos2(x1, y_top), pos2(x1, y_split), pos2(x0, y_split), col);
            let sub = 4usize;
            for k in 0..sub {
                let ya = y_split + (bottom - y_split) * (k as f32 / sub as f32);
                let yb = y_split + (bottom - y_split) * ((k + 1) as f32 / sub as f32);
                let xa = clamp_right_round_x(x1, ya, rect, r);
                let xb = clamp_right_round_x(x1, yb, rect, r);
                push_quad(&mut mesh, pos2(x0, ya), pos2(xa, ya), pos2(xb, yb), pos2(x0, yb), col);
            }
        } else {
            let x1_top = clamp_right_round_x(x1, y_top, rect, r);
            let x1_bot = clamp_right_round_x(x1, bottom, rect, r);
            push_quad(&mut mesh, pos2(x0, y_top), pos2(x1_top, y_top), pos2(x1_bot, bottom), pos2(x0, bottom), col);
        }
    }
    Shape::Mesh(Arc::new(mesh))
}

/// 柔和水平空气薄雾，自然衔接天空与体素地平线。
fn horizon_mist_mesh(
    rect: Rect,
    y_top_frac: f32,
    y_bot_frac: f32,
    right_radius: f32,
    color: Color32,
    alpha: f32,
) -> Shape {
    let y0 = rect.top() + rect.height() * y_top_frac;
    let y1 = rect.top() + rect.height() * y_bot_frac;
    let r = right_radius.clamp(0.0, rect.height() * 0.45);
    let mut mesh = Mesh::default();
    let top_c = Color32::TRANSPARENT;
    let bot_c = with_alpha(color, alpha);
    mesh.colored_vertex(pos2(rect.left(), y0), top_c);
    mesh.colored_vertex(pos2(clamp_right_round_x(rect.right(), y0, rect, r), y0), top_c);
    mesh.colored_vertex(pos2(rect.left(), y1), bot_c);
    mesh.colored_vertex(pos2(clamp_right_round_x(rect.right(), y1, rect, r), y1), bot_c);
    mesh.add_triangle(0, 1, 2);
    mesh.add_triangle(2, 1, 3);
    Shape::Mesh(Arc::new(mesh))
}

/// 构造克制建筑感「星轨」程序化艺术场景。
/// `hero_mode` 为 true 时服务首页舞台右景（刻意留白、3 道均衡星轨弧、体素台地、圆角右侧贴合）；
/// 为 false 时作为全局自定义程序化画布。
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

    let right_r = if hero_mode { p.radius.clamp(0.0, 18.0) } else { 0.0 };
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
    let mut shapes = Vec::with_capacity(64);

    let pole_uv = if hero_mode { (0.83_f32, 0.21_f32) } else { (0.79_f32, 0.18_f32) };
    let pole = pos2(rect.left() + rect.width() * pole_uv.0, rect.top() + rect.height() * pole_uv.1);

    // 1) 克制大气天空底板（Hero 模式下右侧贴合舞台圆角）
    shapes.push(sky_mesh(rect, p, pole_uv, right_r, &look));

    // 2) 刻意留白的静谧微星
    let n_stars = if hero_mode { 21_usize } else { 26_usize };
    let star_base = if p.is_dark { p.trail_bright } else { p.trail };
    for _ in 0..n_stars {
        let r = rng.range(0.55, 1.25);
        let x = rect.left() + rng.range(0.10, 0.92) * rect.width();
        let y = rect.top() + rng.range(0.08, 0.54) * rect.height();
        let bound = if rect.width() > 2.0 * r && rect.height() > 2.0 * r {
            Rect::from_min_max(
                pos2(rect.left() + r, rect.top() + r),
                pos2(rect.right() - r, rect.bottom() - r),
            )
        } else {
            rect
        };
        let c = clamp_pos(pos2(x, y), bound);
        let freq = rng.range(0.4, 1.2);
        let phase = rng.range(0.0, std::f32::consts::TAU);
        let twinkle = 0.78 + 0.22 * (time * freq + phase).sin();
        let a_mul = if p.is_dark { 0.48 } else { 0.32 } * twinkle;
        shapes.push(Shape::circle_filled(c, r, with_alpha(look(star_base), a_mul)));
    }

    // 3) 精选同心星轨弧：3 道有节奏感的建筑轨道弧 + 仅主轨末端领航四芒星
    let span = rect.width().max(rect.height());
    let arc_specs: [(f32, f32, f32, f32, f32, bool); 3] = [
        (0.26, 1.22, 2.72, 1.80, 0.84, true),
        (0.44, 1.48, 2.98, 1.15, 0.50, false),
        (0.64, 1.78, 3.08, 0.85, 0.30, false),
    ];
    let steps = 36_usize;
    let arc_clip = if right_r > 2.0 && rect.width() > 24.0 && rect.height() > 24.0 {
        Rect::from_min_max(
            pos2(rect.left(), rect.top() + 2.0),
            pos2(rect.right() - 2.0, rect.bottom() - 2.0),
        )
    } else {
        rect
    };
    for (idx, &(rad_frac, a0_base, a1_base, stroke_w, alpha_factor, is_primary)) in
        arc_specs.iter().enumerate()
    {
        let radius = span * rad_frac;
        let drift = time * (0.008 + (2 - idx) as f32 * 0.003);
        let a0 = a0_base + drift;
        let a1 = a1_base + drift;
        let pts: Vec<Pos2> = (0..=steps)
            .map(|k| {
                let ang = a0 + (a1 - a0) * (k as f32 / steps as f32);
                pos2(pole.x + radius * ang.cos(), pole.y + radius * ang.sin())
            })
            .collect();
        let base_a = if hero_mode {
            if p.is_dark { 0.84 } else { 0.72 }
        } else if p.is_dark {
            0.52
        } else {
            0.38
        };
        let col = with_alpha(
            look(if is_primary { p.trail_bright } else { p.trail }),
            (base_a * alpha_factor).clamp(0.0, 0.92),
        );
        let stroke = Stroke::new(stroke_w, col);
        for run in clipped_polyline(&pts, arc_clip) {
            shapes.push(Shape::Path(PathShape::line(run, stroke)));
        }
        if is_primary {
            if let Some(&tip) = pts.last() {
                let flare_r = if hero_mode { 4.8 } else { 3.8 };
                if inside_margin(tip, arc_clip, flare_r + 1.0) {
                    if let Some(star) = four_point_star_shape(
                        arc_clip,
                        tip,
                        flare_r,
                        flare_r * 0.24,
                        with_alpha(look(p.trail_bright), if p.is_dark { 0.92 } else { 0.82 }),
                    ) {
                        shapes.push(star);
                    }
                }
            }
        }
    }

    // 4) 极简克制天体剪影
    if rect.width() >= 180.0 && rect.height() >= 96.0 {
        let body_r = (rect.height() * if hero_mode { 0.056 } else { 0.030 }).clamp(7.0, 14.0);
        if inside_margin(pole, rect, body_r + 4.0) {
            shapes.push(Shape::circle_filled(
                pole,
                body_r,
                with_alpha(look(p.celestial), if p.is_dark { 0.88 } else { 0.74 }),
            ));
            let bite = pos2(pole.x + body_r * 0.34, pole.y - body_r * 0.16);
            if inside_margin(bite, rect, body_r * 0.86) {
                shapes.push(Shape::circle_filled(bite, body_r * 0.82, look(p.sky_top)));
            }
        }
    }

    // 5) 远景阶梯式体素台地 + 轻薄地平线空气层
    let far_y = rect.top() + rect.height() * if hero_mode { 0.86 } else { 0.84 };
    shapes.push(stepped_horizon_mesh(
        rect,
        far_y,
        rect.height() * if hero_mode { 0.18 } else { 0.16 },
        9,
        right_r,
        p.mountain_far,
        p.sky_top,
        &mut rng,
        &look,
    ));
    shapes.push(horizon_mist_mesh(
        rect,
        0.58,
        0.92,
        right_r,
        look(p.sky_bottom),
        if p.is_dark { 0.10 } else { 0.11 },
    ));

    // 6) 原创等轴测建筑体素景观（主体视觉焦点）
    shapes.extend(voxel_island_shapes(rect, p, hero_mode, time, &look));

    // 悬浮体素像星轨卫星一样点缀远景，各主题共用同一套几何语言。
    // 保留清朗负空间，动画幅度仅 1–2 点，减少动效时 compose_scene 已将时间冻结。
    if hero_mode && rect.width() >= 180.0 && rect.height() >= 96.0 {
        let u = (rect.height() * 0.034).clamp(4.0, 8.0);
        let mut floating = Mesh::default();
        for (x, y, scale, phase) in [(0.49_f32, 0.31_f32, 0.70_f32, 0.0_f32), (0.89,0.49,0.92,1.4)] {
            let c = pos2(rect.left()+rect.width()*x, rect.top()+rect.height()*y+(time*0.62+phase).sin()*1.5);
            push_iso_cube(&mut floating, rect, c, u*scale, u*scale*0.5, u*scale*0.82,
                look(mix(p.voxel_top,p.trail_bright,0.30)), look(p.voxel_left), look(p.voxel_right));
        }
        if !floating.indices.is_empty() { shapes.push(Shape::Mesh(Arc::new(floating))); }
    }

    // 7) 低伏前景阶梯地平线，底部同样贴合右侧圆角
    let near_y = rect.top() + rect.height() * if hero_mode { 0.96 } else { 0.95 };
    shapes.push(stepped_horizon_mesh(
        rect,
        near_y,
        rect.height() * if hero_mode { 0.08 } else { 0.09 },
        7,
        right_r,
        p.mountain_near,
        p.sky_top,
        &mut rng,
        &look,
    ));

    shapes
}

/// Hero 丝滑方向遮罩：在 art_rect 左缘（0.52）处保持 100% 不透明，之后平滑过渡至右侧星轨体素景深，零接缝。
fn scrim_mesh(rect: Rect, p: &Palette) -> Shape {
    grid_mesh(rect, 10, 1, |tx, _ty| {
        let t = ((tx - 0.53) / 0.23).clamp(0.0, 1.0);
        let smooth = t * t * (3.0 - 2.0 * t);
        let alpha = 1.0 - smooth;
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

/// 首页 Hero 舞台：近乎无框的中性陈列面 + 右侧 48% 建筑感星轨/体素地平线 + 丝滑左遮罩。
pub fn hero_card(
    ui: &mut Ui,
    p: &Palette,
    a: &AppearanceSettings,
    time: f32,
    content: impl FnOnce(&mut Ui),
) {
    let width: f32 = ui.available_width().max(1.0);
    let height = (218.0 + ((width - 520.0) * 0.055).clamp(-12.0, 22.0)).clamp(206.0, 240.0);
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
    if !p.is_dark {
        painter.rect_stroke(rect, radius, Stroke::new(0.8, p.border_subtle), StrokeKind::Inside);
    }

    let pad = if width < 680.0 { vec2(18.0, 16.0) } else { vec2(26.0, 22.0) };
    let inner = rect.shrink2(pad);
    let mut child = ui.new_child(
        UiBuilder::new()
            .max_rect(inner)
            .layout(Layout::top_down(Align::LEFT)),
    );
    content(&mut child);
}

/// 实例陈列库卡片顶部的原创微景观封面（克制色调大气底 + 极细星轨弧 + 确定性等轴测体素剪影）。
pub fn draw_instance_motif(
    painter: &Painter,
    rect: Rect,
    seed_key: &str,
    loader: LoaderType,
    custom_accent: Option<Color32>,
    selected: bool,
    p: &Palette,
) {
    if !rect.is_positive()
        || !rect.min.x.is_finite()
        || !rect.max.x.is_finite()
        || rect.width() < 24.0
        || rect.height() < 18.0
    {
        return;
    }
    let r = p.radius.clamp(0.0, 18.0) as u8;
    let top_r = CornerRadius { nw: r, ne: r, sw: 0, se: 0 };
    // 独立于文字语义色的低饱和度封面底色：每种加载器拥有可辨识的天空与轨道。
    // 自定义强调色仍然生效，但混入原有中性色，避免抢走实例名称和交互状态。
    let art_tint = icons::loader_art_tint(loader, p);
    let tint = custom_accent.map(|custom| theme::blend(art_tint, custom, 0.58)).unwrap_or(art_tint);
    let base_fill = theme::blend(
        p.surface,
        tint,
        if selected { if p.is_dark { 0.27 } else { 0.33 } }
        else if p.is_dark { 0.19 } else { 0.25 },
    );
    let painter = painter.with_clip_rect(rect);
    painter.rect_filled(rect, top_r, base_fill);

    // 图案严格处于徽标与菜单之间；实例 ID 保证同种加载器也拥有独立轨迹。
    let art = Rect::from_min_max(
        pos2(rect.left() + 48.0, rect.top() + 3.0),
        pos2(rect.right() - 36.0, rect.bottom() - 3.0),
    );
    if !art.is_positive() || art.width() < 40.0 || art.height() < 16.0 { return; }
    let mut rng = Rng::new(fnv1a(seed_key) ^ (loader as u64).wrapping_mul(0x9e37_79b9));
    let drift = rng.range(-0.08, 0.08);
    let phase = rng.range(-0.32, 0.32);
    let track = theme::readable_on(base_fill, icons::loader_color(loader, p));
    let track_a = if selected { 0.40 } else { 0.29 };
    let coords = |x: f32, y: f32| pos2(art.left() + art.width() * x, art.top() + art.height() * y);
    let paint_track = |pts: Vec<Pos2>, alpha: f32, width: f32| {
        for run in clipped_polyline(&pts, art) {
            painter.add(Shape::Path(PathShape::line(run, Stroke::new(width, with_alpha(track, alpha)))));
        }
    };
    let t = |k: usize| k as f32 / 24.0;
    // 四种原始曲线：原版舒展地平线、Fabric 编织双轨、Forge 工业卫星轨、NeoForge 升起的火花。
    let primary: Vec<Pos2> = match loader {
        LoaderType::Vanilla => (0..=24).map(|k| {
            let q = t(k);
            coords(0.02 + 0.95*q, 0.76 - 0.43*(std::f32::consts::PI*q).sin() + drift)
        }).collect(),
        LoaderType::Fabric => {
            let weave = |q: f32, shift: f32| coords(0.02 + 0.95*q, 0.51 + 0.22*(q*std::f32::consts::TAU + phase + shift).sin());
            paint_track((0..=24).map(|k| weave(t(k), std::f32::consts::PI)).collect(), track_a*0.58, 0.75);
            (0..=24).map(|k| weave(t(k), 0.0)).collect()
        },
        LoaderType::Forge => {
            // 比例舒展的椭圆，外辅轨与内主轨共用角度，和织纹完全不同。
            let orbit = |q: f32, scale: f32| {
                let ang = 0.10 + q*std::f32::consts::PI*1.62 + phase;
                coords(0.62 + 0.32*scale*ang.cos(), 0.54 + 0.28*scale*ang.sin() + drift)
            };
            paint_track((0..=24).map(|k| orbit(t(k), 1.17)).collect(), track_a*0.48, 0.75);
            (0..=24).map(|k| orbit(t(k), 1.0)).collect()
        },
        LoaderType::NeoForge => {
            let launch = |q: f32| coords(0.02 + 0.90*q, 0.89 - 0.66*q.powf(1.64) + drift);
            paint_track((3..=20).map(|k| { let q = t(k); coords(0.02 + 0.79*q, 0.97 - 0.52*q.powf(1.6) + drift) }).collect(), track_a*0.40, 0.75);
            (0..=24).map(|k| launch(t(k))).collect()
        },
    };
    paint_track(primary.clone(), track_a, 1.05);
    let star_pt = primary[13 + (rng.next_u64() % 4) as usize];
    if let Some(star) = four_point_star_shape(art, star_pt, 2.6, 0.8, with_alpha(track, 0.68)) {
        painter.add(star);
    }
    for _ in 0..3 {
        let point = coords(rng.range(0.07,0.50), rng.range(0.12,0.85));
        if inside_margin(point, art, 1.7) {
            painter.circle_filled(point, 0.7, with_alpha(track, 0.44));
        }
    }

    // 不同轮廓的轻量体素剪影：原版台地、Fabric 双页、Forge 桥台、NeoForge 双晶塔。
    let unit = (art.height() * 0.23).clamp(4.0, 9.5);
    let rx = unit;
    let ry = unit * 0.50;
    let h = unit * 0.82;
    let anchor = coords(rng.range(0.70,0.78), 0.75);
    let top_c = theme::blend(base_fill, tint, if p.is_dark { 0.79 } else { 0.73 });
    let left_c = theme::blend(base_fill, track, if p.is_dark { 0.31 } else { 0.20 });
    let right_c = theme::blend(base_fill, track, if p.is_dark { 0.18 } else { 0.39 });
    let light_c = theme::blend(top_c, p.text, if p.is_dark { 0.16 } else { 0.10 });
    let cubes: &[(f32, f32, f32, f32)] = match loader {
        LoaderType::Vanilla => &[(-1.0,0.0,0.0,0.82),(0.0,0.0,0.0,1.0),(1.0,0.0,0.0,0.82),(0.0,0.0,0.96,0.70)],
        LoaderType::Fabric => &[(-0.8,-0.3,0.0,0.95),(-0.15,0.3,0.0,0.92),(0.75,-0.3,0.0,0.95),(0.75,-0.3,0.87,0.62)],
        LoaderType::Forge => &[(-1.1,0.0,0.0,0.82),(0.0,0.0,0.0,0.92),(1.1,0.0,0.0,0.82),(-0.9,0.0,0.92,0.72),(0.9,0.0,0.92,0.72)],
        LoaderType::NeoForge => &[(-0.6,0.0,0.0,0.88),(-0.6,0.0,0.98,0.72),(-0.6,0.0,1.68,0.46),(0.9,0.25,0.0,0.68),(0.9,0.25,0.78,0.48)],
    };
    let mut mesh = Mesh::default();
    for &(gx, gy, gz, sc) in cubes {
        let cx = anchor.x + (gx - gy) * rx * 0.96;
        let cy = anchor.y + (gx + gy) * ry * 0.96 - gz * h * 0.94;
        push_iso_cube(&mut mesh, art, pos2(cx, cy), rx * sc, ry * sc, h * sc,
            if gz > 0.8 { light_c } else { top_c }, left_c, right_c);
    }
    if !mesh.indices.is_empty() { painter.add(Shape::Mesh(Arc::new(mesh))); }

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

    #[test]
    fn instance_motif_tessellates_finite_across_loaders_and_themes() {
        let ctx = test_ctx();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(420.0, 260.0));
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            let p = theme::for_mode(mode);
            for (idx, loader) in [
                LoaderType::Vanilla,
                LoaderType::Fabric,
                LoaderType::Forge,
                LoaderType::NeoForge,
            ]
            .into_iter()
            .enumerate()
            {
                for selected in [false, true] {
                    let cover = Rect::from_min_size(pos2(16.0, 16.0), vec2(256.0, 48.0));
                    let mut out = ctx.run_ui(
                        egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                        |ui| {
                            draw_instance_motif(
                                ui.painter(),
                                cover,
                                &format!("inst-seed-{idx}"),
                                loader,
                                None,
                                selected,
                                &p,
                            );
                        },
                    );
                    out.textures_delta.clear();
                    let shapes: Vec<_> = out.shapes.iter().map(|cs| cs.shape.clone()).collect();
                    assert!(!shapes.is_empty());
                    all_points_finite_and_inside(&shapes, cover);
                    let clipped: Vec<_> = shapes.into_iter().map(|s| egui::epaint::ClippedShape::new(cover, s)).collect();
                    let primitives = ctx.tessellate(clipped, 1.0);
                    assert!(!primitives.is_empty());
                    for cp in primitives {
                        if let Primitive::Mesh(mesh) = cp.primitive {
                            assert!(mesh.is_valid());
                            for v in &mesh.vertices {
                                assert!(v.pos.x.is_finite() && v.pos.y.is_finite());
                                assert!(v.uv.x.is_finite() && v.uv.y.is_finite());
                            }
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn loader_art_is_deterministic_and_identity_specific() {
        let ctx = test_ctx();
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(420.0, 260.0));
        let cover = Rect::from_min_size(pos2(16.0, 16.0), vec2(270.0, 52.0));
        let p = theme::for_mode(ThemeMode::Light);
        let signature = |kind, seed: &str| {
            let out = ctx.run_ui(
                egui::RawInput { screen_rect: Some(screen), ..Default::default() },
                |ui| draw_instance_motif(ui.painter(), cover, seed, kind, None, false, &p),
            );
            let shapes: Vec<_> = out.shapes.iter().map(|cs| cs.shape.clone()).collect();
            all_points_finite_and_inside(&shapes, cover);
            // 比较曲线坐标而非颜色，确保加载器不是同一底图的简单换色。
            let tracks: Vec<_> = shapes.iter().filter_map(|shape| match shape {
                Shape::Path(path) => Some(format!("{:?}", path.points)),
                _ => None,
            }).collect();
            assert!(!tracks.is_empty());
            tracks.join("|")
        };
        let loaders = [LoaderType::Vanilla, LoaderType::Fabric, LoaderType::Forge, LoaderType::NeoForge];
        let mut distinct = std::collections::BTreeSet::new();
        for loader in loaders {
            let first = signature(loader, "instance-a");
            assert_eq!(first, signature(loader, "instance-a"));
            assert_ne!(first, signature(loader, "instance-b"));
            assert!(distinct.insert(first), "loader patterns must differ in geometry");
        }
    }

}
