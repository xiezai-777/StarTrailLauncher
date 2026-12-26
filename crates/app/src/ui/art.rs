//! 原创程序化「星轨 StarTrail」体素景观艺术引擎：
//! - 明晰的天空与地平线分层 + 沉静反光水面 + 克制大气景深
//! - 同心天极星轨弧 + 领航四芒星 + 与局部天色无缝融合的极简弯月
//! - 具标志性的非对称等轴测浮空体素台地（四套预设独立建筑轮廓与精确拓扑遮挡排序）
//! - 远景阶梯岩台、中景水岸岬角与近景暗调体素礁岸剪影
//! - 实例陈列库封面微景观与设置页主题迷你预览
//! 全部几何由确定性算法与 splitmix64 PRNG 生成，所有圆弧与连线经 Liang-Barsky 严格裁剪并拆分去重，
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

fn push_quad(mesh: &mut Mesh, a: Pos2, b: Pos2, c: Pos2, d: Pos2, color: Color32) {
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(a, color);
    mesh.colored_vertex(b, color);
    mesh.colored_vertex(c, color);
    mesh.colored_vertex(d, color);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
}

fn push_vgrad_quad(
    mesh: &mut Mesh,
    tl: Pos2,
    tr: Pos2,
    br: Pos2,
    bl: Pos2,
    top_c: Color32,
    bot_c: Color32,
) {
    let i = mesh.vertices.len() as u32;
    mesh.colored_vertex(tl, top_c);
    mesh.colored_vertex(tr, top_c);
    mesh.colored_vertex(br, bot_c);
    mesh.colored_vertex(bl, bot_c);
    mesh.add_triangle(i, i + 1, i + 2);
    mesh.add_triangle(i, i + 2, i + 3);
}

/// 依据目标矩形与右侧圆角半径，将任意水平区间 `[x0, x1] × [y_top, y_bot]` 贴合圆角弧推入网格，
/// 杜绝方角戳出 Hero 圆角卡片，并确保所有顶点严格位于 `rect` 内部。
#[allow(clippy::too_many_arguments)]
fn push_rounded_column(
    mesh: &mut Mesh,
    rect: Rect,
    right_radius: f32,
    x0: f32,
    x1: f32,
    y_top: f32,
    y_bot: f32,
    color: Color32,
) {
    let yt = y_top.clamp(rect.top(), rect.bottom());
    let yb = y_bot.clamp(rect.top(), rect.bottom());
    let xl = x0.clamp(rect.left(), rect.right());
    let xr = x1.clamp(rect.left(), rect.right());
    if yb <= yt + 0.05 || xr <= xl + 0.05 {
        return;
    }
    let r = right_radius.clamp(0.0, rect.height() * 0.45);
    if r <= 0.5 || xr <= rect.right() - r + 0.25 {
        push_quad(mesh, pos2(xl, yt), pos2(xr, yt), pos2(xr, yb), pos2(xl, yb), color);
        return;
    }

    let top_end = (rect.top() + r).min(rect.bottom());
    let bot_start = (rect.bottom() - r).max(rect.top());
    let mut ys: Vec<f32> = Vec::with_capacity(12);
    ys.push(yt);
    if yt < top_end {
        let seg_end = yb.min(top_end);
        for k in 1..=4 {
            let y = yt + (seg_end - yt) * (k as f32 / 4.0);
            if y > *ys.last().unwrap_or(&yt) + 0.05 {
                ys.push(y);
            }
        }
    }
    if yb > bot_start {
        let seg_start = yt.max(bot_start);
        if seg_start > *ys.last().unwrap_or(&yt) + 0.05 {
            ys.push(seg_start);
        }
        for k in 1..=4 {
            let y = seg_start + (yb - seg_start) * (k as f32 / 4.0);
            if y > *ys.last().unwrap_or(&yt) + 0.05 {
                ys.push(y);
            }
        }
    }
    if yb > *ys.last().unwrap_or(&yt) + 0.05 {
        ys.push(yb);
    }

    for pair in ys.windows(2) {
        let (ya, yb_s) = (pair[0], pair[1]);
        let xa0 = clamp_right_round_x(xl, ya, rect, r);
        let xa1 = clamp_right_round_x(xr, ya, rect, r);
        let xb0 = clamp_right_round_x(xl, yb_s, rect, r);
        let xb1 = clamp_right_round_x(xr, yb_s, rect, r);
        if xa1 <= xa0 + 0.05 && xb1 <= xb0 + 0.05 {
            continue;
        }
        push_quad(
            mesh,
            pos2(xa0, ya),
            pos2(xa1, ya),
            pos2(xb1, yb_s),
            pos2(xb0, yb_s),
            color,
        );
    }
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

/// 计算天空区域内任意归一化点 `(tx, ty)` 的克制大气天色，供天空网格与弯月遮罩共享，避免色差接缝。
fn sky_color_at(tx: f32, ty: f32, horizon_v: f32, p: &Palette, pole_uv: (f32, f32)) -> Color32 {
    let v = (ty / horizon_v.max(0.05)).clamp(0.0, 1.0);
    let base = if v < 0.48 {
        mix(p.sky_top, p.sky_mid, v / 0.48)
    } else {
        mix(p.sky_mid, p.sky_bottom, (v - 0.48) / 0.52)
    };
    // 地平线上方极轻的大气空气透视亮带，避免厚重色块与生硬光斑
    let horizon_band = ((v - 0.68) / 0.32).clamp(0.0, 1.0).powf(1.8);
    let band_target = if p.is_dark {
        mix(p.sky_bottom, p.nebula, 0.28)
    } else {
        mix(p.sky_bottom, p.surface, 0.22)
    };
    let banded = mix(base, band_target, horizon_band * if p.is_dark { 0.16 } else { 0.14 });

    let dx = (tx - pole_uv.0) * 1.15;
    let dy = (ty - pole_uv.1) * 1.35;
    let dist = (dx * dx + dy * dy).sqrt();
    let celestial_air = (1.0 - dist * 1.35).clamp(0.0, 1.0).powf(2.2);
    mix(banded, p.nebula, celestial_air * if p.is_dark { 0.08 } else { 0.04 })
}

fn push_grid_band(
    mesh: &mut Mesh,
    rect: Rect,
    r: f32,
    cols: usize,
    ys: &[f32],
    color_fn: impl Fn(f32, f32) -> Color32,
) {
    let rows = ys.len().saturating_sub(1);
    if rows == 0 {
        return;
    }
    let h = rect.height().max(1.0);
    let base_idx = mesh.vertices.len() as u32;
    for &ty in ys {
        let y = rect.top() + h * ty;
        for i in 0..=cols {
            let tx = i as f32 / cols as f32;
            let raw_x = rect.left() + rect.width() * tx;
            let x = clamp_right_round_x(raw_x, y, rect, r);
            mesh.colored_vertex(pos2(x, y), color_fn(tx, ty));
        }
    }
    let stride = (cols + 1) as u32;
    for j in 0..rows as u32 {
        for i in 0..cols as u32 {
            let a = base_idx + j * stride + i;
            let b = a + 1;
            let c = base_idx + (j + 1) * stride + i;
            let d = c + 1;
            mesh.add_triangle(a, b, c);
            mesh.add_triangle(c, b, d);
        }
    }
}

/// 生成贴合右侧圆角的明晰「天空 + 地平线 + 反光水面」底板网格。
/// 在 `horizon_v` 处放置显式边界行，确保天空与水面之间拥有清晰利落的地平线而非浑浊过渡。
fn sky_and_water_mesh(
    rect: Rect,
    horizon_v: f32,
    p: &Palette,
    pole_uv: (f32, f32),
    right_radius: f32,
    look: impl Fn(Color32) -> Color32,
) -> Shape {
    let h = rect.height().max(1.0);
    let r = right_radius.clamp(0.0, h * 0.45);
    let hv = horizon_v.clamp(0.40, 0.85);
    let cols = 8_usize;

    // 分别构建天空段 [0.0..hv] 与水面段 [hv..1.0]，在 hv 处拆分为双行以呈现利落地平线。
    let mut sky_ys: Vec<f32> = Vec::with_capacity(12);
    sky_ys.push(0.0);
    if r > 0.5 {
        let top_end = (r / h).clamp(0.01, hv - 0.04);
        for &k in &[0.25_f32, 0.55, 1.0] {
            sky_ys.push(top_end * k);
        }
    }
    for &frac in &[0.32_f32, 0.62, 0.86, 1.0] {
        let y = hv * frac;
        if y > *sky_ys.last().unwrap_or(&0.0) + 0.004 {
            sky_ys.push(y);
        }
    }
    if (sky_ys.last().copied().unwrap_or(0.0) - hv).abs() > 1e-4 {
        sky_ys.push(hv);
    }

    let mut water_ys: Vec<f32> = Vec::with_capacity(10);
    water_ys.push(hv);
    let bot_start = if r > 0.5 {
        (1.0 - r / h).clamp(hv + 0.03, 0.99)
    } else {
        1.0
    };
    let mid_water = hv + (bot_start - hv) * 0.45;
    if mid_water > hv + 0.01 && mid_water < bot_start - 0.01 {
        water_ys.push(mid_water);
    }
    if r > 0.5 {
        for &k in &[0.0_f32, 0.45, 0.75, 1.0] {
            let y = bot_start + (1.0 - bot_start) * k;
            if y > *water_ys.last().unwrap_or(&hv) + 0.004 {
                water_ys.push(y);
            }
        }
    }
    if (water_ys.last().copied().unwrap_or(hv) - 1.0).abs() > 1e-4 {
        water_ys.push(1.0);
    }

    let water_near_horizon = if p.is_dark {
        mix(p.sky_bottom, p.mountain_far, 0.36)
    } else {
        mix(p.sky_bottom, p.mountain_far, 0.22)
    };
    let water_deep = if p.is_dark {
        mix(p.mountain_far, p.sky_top, 0.48)
    } else {
        mix(p.sky_mid, p.mountain_far, 0.46)
    };
    let water_sheen = if p.is_dark {
        mix(p.sky_bottom, p.trail, 0.22)
    } else {
        mix(p.sky_bottom, p.surface, 0.35)
    };

    let mut mesh = Mesh::default();
    push_grid_band(&mut mesh, rect, r, cols, &sky_ys, |tx, ty| {
        look(sky_color_at(tx, ty, hv, p, pole_uv))
    });
    push_grid_band(&mut mesh, rect, r, cols, &water_ys, |tx, ty| {
        let wt = ((ty - hv) / (1.0 - hv).max(0.05)).clamp(0.0, 1.0);
        let base = mix(water_near_horizon, water_deep, wt.powf(0.85));
        // 水面沿天体方位与浮空台地正下方保留柔和反光带，两侧沉静收暗
        let center_glow = (1.0 - ((tx - (pole_uv.0 - 0.10)).abs() * 2.2)).clamp(0.0, 1.0);
        let near_h = (1.0 - wt * 1.45).clamp(0.0, 1.0);
        let col = mix(base, water_sheen, center_glow * near_h * if p.is_dark { 0.22 } else { 0.24 });
        look(col)
    });

    Shape::Mesh(Arc::new(mesh))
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

#[derive(Clone, Copy)]
enum BlockTone {
    Surface,
    Rock,
    DeepRock,
    Trim,
    Canopy,
    Beacon,
}

/// 非均匀建筑感等轴测体素棱柱 `[x0, x1] × [y0, y1] × [z0, z1]`。
/// 支持宽阔台地、薄阶岩板、垂挂岩根与纤细石碑，避免机械均一方块堆叠。
#[derive(Clone, Copy)]
struct IsoBox {
    x0: f32,
    x1: f32,
    y0: f32,
    y1: f32,
    z0: f32,
    z1: f32,
    tone: BlockTone,
}

impl IsoBox {
    const fn new(x0: f32, x1: f32, y0: f32, y1: f32, z0: f32, z1: f32, tone: BlockTone) -> Self {
        Self { x0, x1, y0, y1, z0, z1, tone }
    }
}

/// 判断等轴测视角下（视线方向 `(1, 1, z_ray_k)`，`z_ray_k = 2*ry/rz`），盒体 `a` 是否位于 `b` 后方。
fn iso_box_behind(a: &IsoBox, b: &IsoBox, z_ray_k: f32) -> bool {
    const EPS: f32 = 1e-4;
    let inv_k = 1.0 / z_ray_k.max(0.1);
    let lo = 0.0_f32
        .max(b.x0 - a.x1)
        .max(b.y0 - a.y1)
        .max((b.z0 - a.z1) * inv_k);
    let hi = (b.x1 - a.x0)
        .min(b.y1 - a.y0)
        .min((b.z1 - a.z0) * inv_k);
    lo + EPS < hi
}

/// 基于精确等轴测遮挡关系的拓扑排序，确保非均匀建筑体素棱柱从后到前无穿插绘制。
fn sort_iso_boxes(boxes: &[IsoBox], z_ray_k: f32) -> Vec<usize> {
    let n = boxes.len();
    let mut adj: Vec<Vec<usize>> = vec![Vec::new(); n];
    let mut indeg = vec![0usize; n];
    for i in 0..n {
        for j in 0..n {
            if i != j && iso_box_behind(&boxes[i], &boxes[j], z_ray_k) {
                adj[i].push(j);
                indeg[j] += 1;
            }
        }
    }
    let depth_key = |b: &IsoBox| (b.x0 + b.x1) + (b.y0 + b.y1) + (b.z0 + b.z1) * 1.05;
    let mut used = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while order.len() < n {
        let next = (0..n)
            .filter(|&i| !used[i] && indeg[i] == 0)
            .min_by(|&a, &b| depth_key(&boxes[a]).total_cmp(&depth_key(&boxes[b])))
            .or_else(|| {
                (0..n)
                    .filter(|&i| !used[i])
                    .min_by(|&a, &b| depth_key(&boxes[a]).total_cmp(&depth_key(&boxes[b])))
            });
        let Some(u) = next else {
            break;
        };
        used[u] = true;
        order.push(u);
        for &v in &adj[u] {
            indeg[v] = indeg[v].saturating_sub(1);
        }
    }
    order
}

fn iso_project(origin: Pos2, rx: f32, ry: f32, rz: f32, x: f32, y: f32, z: f32) -> Pos2 {
    pos2(origin.x + (x - y) * rx, origin.y + (x + y) * ry - z * rz)
}

/// 绘制三面等轴测体素棱柱（顶面高光 + 左前中调 + 右前暗面），严格校验所有顶点位于 `rect` 及右侧圆角内。
#[allow(clippy::too_many_arguments)]
fn push_iso_box(
    mesh: &mut Mesh,
    rect: Rect,
    right_radius: f32,
    origin: Pos2,
    rx: f32,
    ry: f32,
    rz: f32,
    b: &IsoBox,
    top_c: Color32,
    left_c: Color32,
    right_c: Color32,
) {
    if b.x1 <= b.x0 || b.y1 <= b.y0 || b.z1 <= b.z0 {
        return;
    }
    let p_n = iso_project(origin, rx, ry, rz, b.x0, b.y0, b.z1);
    let p_e = iso_project(origin, rx, ry, rz, b.x1, b.y0, b.z1);
    let p_s = iso_project(origin, rx, ry, rz, b.x1, b.y1, b.z1);
    let p_w = iso_project(origin, rx, ry, rz, b.x0, b.y1, b.z1);
    let b_e = iso_project(origin, rx, ry, rz, b.x1, b.y0, b.z0);
    let b_s = iso_project(origin, rx, ry, rz, b.x1, b.y1, b.z0);
    let b_w = iso_project(origin, rx, ry, rz, b.x0, b.y1, b.z0);
    let pts = [p_n, p_e, p_s, p_w, b_e, b_s, b_w];
    let r = right_radius.clamp(0.0, rect.height() * 0.45);
    if pts.iter().any(|q| {
        !inside_margin(*q, rect, 0.5)
            || (r > 0.5 && q.x > clamp_right_round_x(rect.right(), q.y, rect, r) - 0.5)
    }) {
        return;
    }
    push_quad(mesh, p_n, p_e, p_s, p_w, top_c);
    push_quad(mesh, p_w, p_s, b_s, b_w, left_c);
    push_quad(mesh, p_s, p_e, b_e, b_s, right_c);
}

fn plateau_palette(p: &Palette, look: &impl Fn(Color32) -> Color32, tone: BlockTone) -> (Color32, Color32, Color32) {
    match tone {
        BlockTone::Surface => (
            look(p.voxel_top),
            look(p.voxel_left),
            look(p.voxel_right),
        ),
        BlockTone::Rock => (
            look(mix(p.voxel_top, p.mountain_far, 0.44)),
            look(mix(p.voxel_left, p.mountain_near, 0.40)),
            look(mix(p.voxel_right, p.mountain_near, 0.48)),
        ),
        BlockTone::DeepRock => (
            look(mix(p.voxel_left, p.mountain_near, 0.55)),
            look(mix(p.voxel_right, p.mountain_near, 0.62)),
            look(mix(p.mountain_near, p.sky_top, if p.is_dark { 0.28 } else { 0.12 })),
        ),
        BlockTone::Trim => (
            look(mix(p.voxel_top, p.sky_bottom, if p.is_dark { 0.16 } else { 0.24 })),
            look(mix(p.voxel_left, p.mountain_far, 0.22)),
            look(mix(p.voxel_right, p.mountain_near, 0.26)),
        ),
        BlockTone::Canopy => (
            look(mix(p.voxel_top, p.accent, 0.22)),
            look(mix(p.voxel_left, p.mountain_far, 0.24)),
            look(mix(p.voxel_right, p.mountain_near, 0.30)),
        ),
        BlockTone::Beacon => (
            look(p.trail_bright),
            look(p.trail),
            look(mix(p.accent, p.trail, 0.36)),
        ),
    }
}

const STARPORT_PLATEAU_BOXES: &[IsoBox] = &[
    // 垂挂岩根与紧邻崖底的伴生断岩
    IsoBox::new(-1.50, 1.50, -1.30, 1.20, -0.85, 0.00, BlockTone::Rock),
    IsoBox::new(-0.95, 1.05, -0.85, 0.75, -1.65, -0.85, BlockTone::Rock),
    IsoBox::new(-0.35, 0.55, -0.35, 0.40, -2.35, -1.65, BlockTone::DeepRock),
    IsoBox::new(-2.15, -1.50, -0.75, 0.45, -0.65, 0.00, BlockTone::DeepRock),
    IsoBox::new(1.85, 2.35, -1.15, -0.65, -1.35, -0.80, BlockTone::Rock),
    // 宽阔阶梯式浮空台地主体
    IsoBox::new(-2.35, 1.85, -1.55, 1.45, 0.00, 0.42, BlockTone::Surface),
    IsoBox::new(1.85, 2.55, -0.55, 0.85, -0.28, 0.14, BlockTone::Surface),
    IsoBox::new(-2.95, -2.35, -0.40, 0.65, -0.18, 0.22, BlockTone::Trim),
    // 上层观星台与偏置星光信标石碑
    IsoBox::new(-1.20, 1.15, -1.30, 0.35, 0.42, 0.92, BlockTone::Surface),
    IsoBox::new(-1.20, -0.55, 0.35, 0.95, 0.42, 0.74, BlockTone::Trim),
    IsoBox::new(-2.05, -1.55, 0.45, 0.95, 0.42, 0.82, BlockTone::Trim),
    IsoBox::new(-0.20, 0.85, -1.05, -0.05, 0.92, 1.55, BlockTone::Trim),
    IsoBox::new(0.02, 0.64, -0.84, -0.24, 1.55, 2.55, BlockTone::Trim),
    IsoBox::new(0.12, 0.54, -0.74, -0.34, 2.55, 3.05, BlockTone::Beacon),
];

const AOMORI_PLATEAU_BOXES: &[IsoBox] = &[
    // 苔岩底根
    IsoBox::new(-1.65, 1.45, -1.25, 1.20, -0.88, 0.00, BlockTone::Rock),
    IsoBox::new(-1.05, 0.85, -0.75, 0.80, -1.62, -0.88, BlockTone::Rock),
    IsoBox::new(-0.65, 0.25, -0.30, 0.45, -2.25, -1.62, BlockTone::DeepRock),
    IsoBox::new(1.45, 2.05, -0.90, 0.35, -0.58, 0.00, BlockTone::DeepRock),
    // 青森层叠山台与泉口石阶
    IsoBox::new(-2.30, 2.10, -1.50, 1.40, 0.00, 0.42, BlockTone::Surface),
    IsoBox::new(2.10, 2.65, -0.50, 0.70, -0.22, 0.16, BlockTone::Canopy),
    IsoBox::new(-2.30, -1.45, 1.40, 1.75, -0.12, 0.26, BlockTone::Trim),
    // 上层林台、阶梯雪松与石灯笼
    IsoBox::new(-1.85, 0.65, -1.35, 0.40, 0.42, 0.96, BlockTone::Surface),
    IsoBox::new(-0.95, -0.50, -0.80, -0.35, 0.96, 1.60, BlockTone::Rock),
    IsoBox::new(-1.55, 0.10, -1.35, 0.20, 1.60, 2.05, BlockTone::Canopy),
    IsoBox::new(-1.30, -0.15, -1.10, -0.05, 2.05, 2.48, BlockTone::Canopy),
    IsoBox::new(-1.00, -0.45, -0.82, -0.32, 2.48, 2.86, BlockTone::Surface),
    IsoBox::new(1.05, 1.55, -0.45, 0.05, 0.42, 0.84, BlockTone::Trim),
    IsoBox::new(1.12, 1.48, -0.38, -0.02, 0.84, 1.18, BlockTone::Beacon),
    IsoBox::new(1.00, 1.60, -0.50, 0.10, 1.18, 1.36, BlockTone::Trim),
];

const AMBER_PLATEAU_BOXES: &[IsoBox] = &[
    // 砂岩层理悬根与崖侧碎岩
    IsoBox::new(-1.75, 1.55, -1.20, 1.10, -0.72, 0.00, BlockTone::Rock),
    IsoBox::new(-1.05, 1.15, -0.75, 0.70, -1.48, -0.72, BlockTone::DeepRock),
    IsoBox::new(-0.30, 0.70, -0.30, 0.40, -2.18, -1.48, BlockTone::Rock),
    IsoBox::new(-2.35, -1.80, 0.35, 0.90, -1.25, -0.72, BlockTone::Rock),
    // 悬挑砂岩平顶台地
    IsoBox::new(-2.50, 2.15, -1.45, 1.35, 0.00, 0.44, BlockTone::Surface),
    IsoBox::new(-2.50, -1.35, 1.35, 1.85, -0.20, 0.18, BlockTone::Trim),
    // 高台与双柱守望拱门
    IsoBox::new(-0.75, 1.80, -1.30, 0.55, 0.44, 0.98, BlockTone::Surface),
    IsoBox::new(-1.95, -1.25, -0.60, 0.15, 0.44, 0.90, BlockTone::Trim),
    IsoBox::new(0.05, 0.52, -1.00, -0.48, 0.98, 2.28, BlockTone::Trim),
    IsoBox::new(0.88, 1.35, -0.52, 0.00, 0.98, 2.28, BlockTone::Trim),
    IsoBox::new(0.52, 0.88, -0.82, -0.32, 1.58, 2.02, BlockTone::Beacon),
    IsoBox::new(-0.05, 1.45, -1.05, 0.05, 2.28, 2.66, BlockTone::Surface),
];

const TWILIGHT_PLATEAU_BOXES: &[IsoBox] = &[
    // 柱状玄武岩底柱群
    IsoBox::new(-1.35, 1.30, -1.20, 1.15, -0.95, 0.00, BlockTone::Rock),
    IsoBox::new(-0.65, 0.65, -0.60, 0.65, -2.05, -0.95, BlockTone::DeepRock),
    IsoBox::new(-2.05, -1.35, -0.55, 0.55, -1.40, 0.00, BlockTone::DeepRock),
    IsoBox::new(1.30, 1.95, -0.75, 0.30, -1.25, 0.00, BlockTone::Rock),
    IsoBox::new(-0.25, 0.30, -0.25, 0.30, -2.60, -2.05, BlockTone::DeepRock),
    // 黑曜玄武主甲板与前伸阶道
    IsoBox::new(-2.25, 2.15, -1.40, 1.35, 0.00, 0.40, BlockTone::Surface),
    IsoBox::new(-0.80, 0.70, 1.35, 1.95, -0.15, 0.22, BlockTone::Trim),
    // 双晶碑与悬浮共振核心
    IsoBox::new(-1.40, 1.35, -1.15, 0.50, 0.40, 0.86, BlockTone::Trim),
    IsoBox::new(-1.05, -0.45, -0.85, -0.25, 0.86, 2.72, BlockTone::Surface),
    IsoBox::new(0.45, 0.98, -0.55, 0.05, 0.86, 2.02, BlockTone::Surface),
    IsoBox::new(-0.20, 0.26, -0.62, -0.16, 1.45, 2.15, BlockTone::Beacon),
    IsoBox::new(1.45, 1.95, -1.05, -0.55, 0.40, 0.76, BlockTone::Surface),
];

fn preset_plateau_boxes(preset: AppearancePreset) -> &'static [IsoBox] {
    match preset {
        AppearancePreset::Starport => STARPORT_PLATEAU_BOXES,
        AppearancePreset::Aomori => AOMORI_PLATEAU_BOXES,
        AppearancePreset::Amber => AMBER_PLATEAU_BOXES,
        AppearancePreset::Twilight => TWILIGHT_PLATEAU_BOXES,
    }
}

/// 绘制主体焦点浮空体素台地，并附带极克制的环境呼应（星港微光柱 / 青森雾瀑）。
fn floating_plateau_shapes(
    rect: Rect,
    p: &Palette,
    hero_mode: bool,
    right_radius: f32,
    anchor: Pos2,
    unit: f32,
    look: impl Fn(Color32) -> Color32,
) -> Vec<Shape> {
    if rect.width().min(rect.height()) < 64.0 || unit < 2.5 {
        return Vec::new();
    }
    let rx = unit;
    let ry = unit * 0.48;
    let rz = unit * 0.86;
    let z_ray_k = (2.0 * ry) / rz;

    let mut out = Vec::new();
    let boxes = preset_plateau_boxes(p.preset);
    let order = sort_iso_boxes(boxes, z_ray_k);
    let r_lim = right_radius.clamp(0.0, rect.height() * 0.45);

    // 星港信标微光束先绘于石碑晶体后方，保持晶体顶面折边锐利清晰
    if p.preset == AppearancePreset::Starport {
        let mut beam = Mesh::default();
        let crown = iso_project(anchor, rx, ry, rz, 0.33, -0.54, 3.05);
        let beam_h = (rz * 4.2).min((crown.y - rect.top() - 4.0).max(0.0));
        let half_w = (rx * 0.26).clamp(1.2, 4.2);
        if beam_h > 6.0
            && crown.x - half_w >= rect.left() + 1.0
            && crown.x + half_w <= clamp_right_round_x(rect.right(), crown.y, rect, r_lim) - 1.0
            && crown.y <= rect.bottom() - 1.0
        {
            let top_y = (crown.y - beam_h).max(rect.top() + 1.0);
            let top_hw = half_w * 1.45;
            let max_top_x = clamp_right_round_x(rect.right(), top_y, rect, r_lim) - 1.0;
            if crown.x + top_hw <= max_top_x && crown.x - top_hw >= rect.left() + 1.0 {
                let beam_c = with_alpha(
                    look(p.trail_bright),
                    if hero_mode { if p.is_dark { 0.13 } else { 0.10 } } else if p.is_dark { 0.09 } else { 0.06 },
                );
                push_vgrad_quad(
                    &mut beam,
                    pos2(crown.x - top_hw, top_y),
                    pos2(crown.x + top_hw, top_y),
                    pos2(crown.x + half_w, crown.y),
                    pos2(crown.x - half_w, crown.y),
                    Color32::TRANSPARENT,
                    beam_c,
                );
            }
        }
        if !beam.indices.is_empty() {
            out.push(Shape::Mesh(Arc::new(beam)));
        }
    }

    let mut mesh = Mesh::default();
    for idx in order {
        let b = &boxes[idx];
        let (tc, lc, rc) = plateau_palette(p, &look, b.tone);
        push_iso_box(&mut mesh, rect, right_radius, anchor, rx, ry, rz, b, tc, lc, rc);
    }
    if !mesh.indices.is_empty() {
        out.push(Shape::Mesh(Arc::new(mesh)));
    }

    // 青森悬瀑绘制于台地之后，清晰越过前左泉口石阶并渐隐入地平薄雾
    if p.preset == AppearancePreset::Aomori {
        let mut fall = Mesh::default();
        let lip = iso_project(anchor, rx, ry, rz, -1.88, 1.75, 0.14);
        let drop_h = (rz * 3.1).min((rect.bottom() - lip.y - 4.0).max(0.0));
        let half_w = (rx * 0.20).clamp(1.0, 3.2);
        if drop_h > 6.0
            && lip.x - half_w >= rect.left() + 1.0
            && lip.x + half_w <= clamp_right_round_x(rect.right(), lip.y, rect, r_lim) - 1.0
            && lip.x + half_w <= clamp_right_round_x(rect.right(), lip.y + drop_h, rect, r_lim) - 1.0
            && lip.y >= rect.top() + 1.0
        {
            let fall_c = with_alpha(
                look(mix(p.sky_bottom, p.trail_bright, 0.35)),
                if p.is_dark { 0.34 } else { 0.42 },
            );
            push_vgrad_quad(
                &mut fall,
                pos2(lip.x - half_w, lip.y),
                pos2(lip.x + half_w, lip.y),
                pos2(lip.x + half_w * 0.85, lip.y + drop_h),
                pos2(lip.x - half_w * 0.85, lip.y + drop_h),
                fall_c,
                Color32::TRANSPARENT,
            );
        }
        if !fall.indices.is_empty() {
            out.push(Shape::Mesh(Arc::new(fall)));
        }
    }

    out
}

/// 有机非对称阶梯体素地形剪影（远景岩台 / 中景水岸岬角 / 近景礁岸）。
/// 每段台地采用手工编排的不等宽水平阶梯，避免机械等宽柱状图，并沿顶阶刻画柔和天光折边。
#[allow(clippy::too_many_arguments)]
fn terraced_silhouette_mesh(
    rect: Rect,
    base_y: f32,
    bottom_y: f32,
    amp_y: f32,
    right_radius: f32,
    segments: &[(f32, f32)],
    fill_color: Color32,
    rim_color: Color32,
    rim_height: f32,
) -> Option<Shape> {
    let mut mesh = Mesh::default();
    let y_bot = bottom_y.clamp(rect.top(), rect.bottom());
    let mut prev_u = 0.0_f32;
    for &(u_end, h_frac) in segments {
        let u0 = prev_u.clamp(0.0, 1.0);
        let u1 = u_end.clamp(u0, 1.0);
        prev_u = u1;
        if u1 <= u0 + 0.001 || h_frac <= 0.001 {
            continue;
        }
        let x0 = rect.left() + rect.width() * u0;
        let x1 = rect.left() + rect.width() * u1;
        let y_top = (base_y - amp_y * h_frac).clamp(rect.top(), y_bot);
        if y_bot <= y_top + 0.25 {
            continue;
        }
        push_rounded_column(&mut mesh, rect, right_radius, x0, x1, y_top, y_bot, fill_color);
        if rim_height > 0.2 && y_bot - y_top > rim_height + 0.5 {
            push_rounded_column(
                &mut mesh,
                rect,
                right_radius,
                x0,
                x1,
                y_top,
                (y_top + rim_height).min(y_bot),
                rim_color,
            );
        }
    }
    (!mesh.indices.is_empty()).then(|| Shape::Mesh(Arc::new(mesh)))
}

fn far_ridge_profile(preset: AppearancePreset, hero_mode: bool) -> &'static [(f32, f32)] {
    if hero_mode {
        // 中央海峡 (0.42..0.76) 刻意留白，为浮空体素台地让出清晰的地平线轮廓空间
        match preset {
            AppearancePreset::Starport => &[
                (0.11, 0.42), (0.20, 0.76), (0.29, 0.92), (0.37, 0.52), (0.43, 0.22),
                (0.75, 0.00), (0.81, 0.28), (0.88, 0.68), (0.95, 0.96), (1.00, 0.64),
            ],
            AppearancePreset::Aomori => &[
                (0.14, 0.48), (0.25, 0.84), (0.35, 0.62), (0.44, 0.26),
                (0.76, 0.00), (0.83, 0.34), (0.92, 0.78), (1.00, 0.56),
            ],
            AppearancePreset::Amber => &[
                (0.09, 0.34), (0.21, 0.94), (0.28, 0.94), (0.33, 0.40), (0.41, 0.18),
                (0.77, 0.00), (0.82, 0.46), (0.91, 0.88), (0.96, 0.88), (1.00, 0.44),
            ],
            AppearancePreset::Twilight => &[
                (0.10, 0.36), (0.17, 0.74), (0.23, 1.00), (0.31, 0.58), (0.40, 0.20),
                (0.76, 0.00), (0.82, 0.32), (0.87, 0.82), (0.94, 0.98), (1.00, 0.62),
            ],
        }
    } else {
        // 全局背景模式：浮空台地偏右 (0.74)，远景台地围绕海峡自然收束
        match preset {
            AppearancePreset::Starport => &[
                (0.12, 0.52), (0.24, 0.88), (0.34, 0.62), (0.45, 0.34), (0.54, 0.16),
                (0.84, 0.00), (0.90, 0.42), (0.96, 0.82), (1.00, 0.58),
            ],
            AppearancePreset::Aomori => &[
                (0.16, 0.46), (0.29, 0.82), (0.41, 0.54), (0.52, 0.24),
                (0.85, 0.00), (0.92, 0.48), (1.00, 0.72),
            ],
            AppearancePreset::Amber => &[
                (0.10, 0.32), (0.22, 0.92), (0.31, 0.92), (0.39, 0.38), (0.50, 0.18),
                (0.84, 0.00), (0.89, 0.54), (0.97, 0.88), (1.00, 0.48),
            ],
            AppearancePreset::Twilight => &[
                (0.11, 0.44), (0.19, 0.94), (0.28, 0.66), (0.38, 0.42), (0.49, 0.18),
                (0.84, 0.00), (0.89, 0.46), (0.95, 0.92), (1.00, 0.60),
            ],
        }
    }
}

/// 柔和水平空气薄雾，轻盈衔接天空与远景岩台。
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

/// 沉静水面细节：地平线细微水光、浮空台地正下方的柔和投影，以及克制的水平星轨波光。
#[allow(clippy::too_many_arguments)]
fn water_reflections_mesh(
    rect: Rect,
    horizon_v: f32,
    right_radius: f32,
    plateau_x: f32,
    plateau_half_w: f32,
    celestial_u: f32,
    time: f32,
    p: &Palette,
    look: impl Fn(Color32) -> Color32,
) -> Option<Shape> {
    let mut mesh = Mesh::default();
    let h = rect.height();
    let water_y = rect.top() + h * horizon_v;
    let water_h = (rect.bottom() - water_y).max(1.0);

    // 1) 地平线极细水天分界微光
    let horizon_gleam = with_alpha(
        look(if p.is_dark {
            mix(p.sky_bottom, p.trail_bright, 0.30)
        } else {
            mix(p.sky_bottom, p.surface, 0.55)
        }),
        if p.is_dark { 0.24 } else { 0.34 },
    );
    push_rounded_column(
        &mut mesh,
        rect,
        right_radius,
        rect.left() + rect.width() * 0.16,
        rect.right() - rect.width() * 0.08,
        water_y,
        (water_y + 1.4).min(rect.bottom()),
        horizon_gleam,
    );

    // 2) 浮空台地正下方水面的柔和阶梯投影，明确台地的悬空高度与空间锚定感
    let shadow_y = water_y + water_h * 0.34;
    let breath = 1.0 - (time * 0.55).sin() * 0.03;
    let shadow_base = look(p.mountain_near);
    let shadow_layers: [(f32, f32, f32, f32); 3] = [
        (1.00 * breath, 0.0, 2.2, if p.is_dark { 0.12 } else { 0.08 }),
        (0.74 * breath, 1.4, 2.6, if p.is_dark { 0.18 } else { 0.12 }),
        (0.46 * breath, 3.0, 2.2, if p.is_dark { 0.24 } else { 0.16 }),
    ];
    for &(w_mul, dy, thick, a) in &shadow_layers {
        let hw = (plateau_half_w * w_mul).max(6.0);
        let y0 = (shadow_y + dy).clamp(water_y + 1.5, rect.bottom() - 1.0);
        let y1 = (y0 + thick).min(rect.bottom());
        push_rounded_column(
            &mut mesh,
            rect,
            right_radius,
            plateau_x - hw,
            plateau_x + hw,
            y0,
            y1,
            with_alpha(shadow_base, a),
        );
    }

    // 3) 天体方位下方克制的水平波光短线（块状克制比例，随动效极轻漂移）
    let glint_col = look(if p.is_dark {
        mix(p.sky_bottom, p.trail_bright, 0.52)
    } else {
        mix(p.sky_bottom, p.surface, 0.65)
    });
    let glint_x = rect.left() + rect.width() * celestial_u.clamp(0.25, 0.90);
    let glint_specs: [(f32, f32, f32, f32); 5] = [
        (0.11, 0.085, 1.4, 0.24),
        (0.22, 0.062, 1.3, 0.20),
        (0.35, 0.048, 1.2, 0.16),
        (0.49, 0.034, 1.1, 0.12),
        (0.64, 0.024, 1.0, 0.09),
    ];
    for (idx, &(v_rel, w_frac, thick, a)) in glint_specs.iter().enumerate() {
        let drift = (time * 0.42 + idx as f32 * 1.15).sin() * 1.6;
        let hw = (rect.width() * w_frac * 0.5).clamp(4.0, 32.0);
        let y0 = water_y + water_h * v_rel;
        let y1 = (y0 + thick).min(rect.bottom());
        push_rounded_column(
            &mut mesh,
            rect,
            right_radius,
            glint_x + drift - hw,
            glint_x + drift + hw,
            y0,
            y1,
            with_alpha(glint_col, if p.is_dark { a } else { a * 1.15 }),
        );
    }

    // 4) 远岸倒影柔带，轻度嵌入左右岸缘水面
    let shore_refl = with_alpha(look(p.mountain_far), if p.is_dark { 0.18 } else { 0.13 });
    for &(u0, u1, depth_frac) in &[
        (0.00_f32, 0.24_f32, 0.14_f32),
        (0.05, 0.18, 0.22),
        (0.80, 1.00, 0.16),
        (0.86, 1.00, 0.25),
    ] {
        let y1 = (water_y + water_h * depth_frac).min(rect.bottom());
        push_rounded_column(
            &mut mesh,
            rect,
            right_radius,
            rect.left() + rect.width() * u0,
            rect.left() + rect.width() * u1,
            water_y + 1.0,
            y1,
            shore_refl,
        );
    }

    (!mesh.indices.is_empty()).then(|| Shape::Mesh(Arc::new(mesh)))
}

/// 构造克制建筑感「星轨」原创体素景观。
/// `hero_mode` 为 true 时服务首页舞台右景（左侧平稳过渡至正文区，右侧聚焦浮空台地、明晰地平线与反光水面）；
/// 为 false 时作为全局程序化画布，保持大面积宁静负空间以保障界面文字清晰度。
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
    let mut shapes = Vec::with_capacity(48);

    let horizon_v = if hero_mode { 0.70_f32 } else { 0.71_f32 };
    let pole_uv = if hero_mode { (0.85_f32, 0.20_f32) } else { (0.84_f32, 0.17_f32) };
    let pole = pos2(rect.left() + rect.width() * pole_uv.0, rect.top() + rect.height() * pole_uv.1);

    // 1) 明晰的天空 + 地平线 + 反光水面底板
    shapes.push(sky_and_water_mesh(rect, horizon_v, p, pole_uv, right_r, &look));

    // 2) 克制静谧星野（仅分布于地平线上方清朗天幕，避开弯月近邻）
    let n_stars = if hero_mode { 19_usize } else { 22_usize };
    let star_base = if p.is_dark { p.trail_bright } else { p.trail };
    let moon_guard_r = (rect.height() * if hero_mode { 0.052 } else { 0.028 }).clamp(6.0, 12.5) + 5.0;
    for _ in 0..n_stars {
        let r = rng.range(0.55, 1.18);
        let x = rect.left() + rng.range(0.08, 0.91) * rect.width();
        let y = rect.top() + rng.range(0.07, (horizon_v - 0.15).max(0.18)) * rect.height();
        let c = pos2(x, y);
        if !inside_margin(c, rect, r + 2.0) {
            continue;
        }
        if right_r > 0.5 && c.x + r + 1.5 > clamp_right_round_x(rect.right(), c.y, rect, right_r) {
            continue;
        }
        if (c - pole).length() < moon_guard_r {
            continue;
        }
        let freq = rng.range(0.35, 1.05);
        let phase = rng.range(0.0, std::f32::consts::TAU);
        let twinkle = 0.84 + 0.16 * (time * freq + phase).sin();
        let a_mul = if p.is_dark { 0.44 } else { 0.25 } * twinkle;
        shapes.push(Shape::circle_filled(c, r, with_alpha(look(star_base), a_mul)));
    }

    // 3) 3 道有节奏感的同心天极星轨弧，环抱浮空台地上空 + 仅主轨末端领航四芒星
    let span = rect.width().min(rect.height() * 2.2);
    let arc_specs: [(f32, f32, f32, f32, f32, bool); 3] = [
        (0.24, 1.65, 3.05, 1.55, 0.82, true),
        (0.38, 2.15, 3.30, 1.05, 0.48, false),
        (0.54, 2.52, 3.32, 0.78, 0.28, false),
    ];
    let steps = 36_usize;
    let arc_clip = if rect.width() > 24.0 && rect.height() > 24.0 {
        Rect::from_min_max(
            pos2(rect.left() + 1.5, rect.top() + 2.0),
            pos2(
                rect.right() - if right_r > 2.0 { 2.5 } else { 1.5 },
                (rect.top() + rect.height() * (horizon_v - 0.015)).min(rect.bottom() - 2.0),
            ),
        )
    } else {
        rect
    };
    if arc_clip.is_positive() {
        for (idx, &(rad_frac, a0_base, a1_base, stroke_w, alpha_factor, is_primary)) in
            arc_specs.iter().enumerate()
        {
            let radius = span * rad_frac;
            let drift = time * (0.007 + (2 - idx) as f32 * 0.0025);
            let a0 = a0_base + drift;
            let a1 = a1_base + drift;
            let pts: Vec<Pos2> = (0..=steps)
                .map(|k| {
                    let ang = a0 + (a1 - a0) * (k as f32 / steps as f32);
                    pos2(pole.x + radius * ang.cos(), pole.y + radius * ang.sin())
                })
                .collect();
            let base_a = if hero_mode {
                if p.is_dark { 0.80 } else { 0.66 }
            } else if p.is_dark {
                0.48
            } else {
                0.34
            };
            let col = with_alpha(
                look(if is_primary { p.trail_bright } else { p.trail }),
                (base_a * alpha_factor).clamp(0.0, 0.88),
            );
            let stroke = Stroke::new(stroke_w, col);
            for run in clipped_polyline(&pts, arc_clip) {
                shapes.push(Shape::Path(PathShape::line(run, stroke)));
            }
            if is_primary {
                if let Some(&tip) = pts.last() {
                    let flare_r = if hero_mode { 4.4 } else { 3.6 };
                    if inside_margin(tip, arc_clip, flare_r + 1.0) {
                        if let Some(star) = four_point_star_shape(
                            arc_clip,
                            tip,
                            flare_r,
                            flare_r * 0.24,
                            with_alpha(look(p.trail_bright), if p.is_dark { 0.90 } else { 0.78 }),
                        ) {
                            shapes.push(star);
                        }
                    }
                }
            }
        }
    }

    // 4) 与局部天色无缝融合的极简弯月
    if rect.width() >= 160.0 && rect.height() >= 90.0 {
        let body_r = (rect.height() * if hero_mode { 0.052 } else { 0.028 }).clamp(6.0, 12.5);
        let max_moon_x = clamp_right_round_x(rect.right(), pole.y, rect, right_r);
        if inside_margin(pole, rect, body_r + 3.0) && pole.x + body_r + 2.0 <= max_moon_x {
            shapes.push(Shape::circle_filled(
                pole,
                body_r,
                with_alpha(look(p.celestial), if p.is_dark { 0.88 } else { 0.72 }),
            ));
            let bite = pos2(pole.x + body_r * 0.34, pole.y - body_r * 0.16);
            if inside_margin(bite, rect, body_r * 0.88) {
                let local_sky = look(sky_color_at(pole_uv.0, pole_uv.1, horizon_v, p, pole_uv));
                shapes.push(Shape::circle_filled(bite, body_r * 0.82, local_sky));
            }
        }
    }

    // 5) 远景非对称阶梯体素岩台 + 轻薄地平线空气薄雾
    let horizon_y = rect.top() + rect.height() * horizon_v;
    let far_fill = look(mix(p.mountain_far, p.sky_bottom, if p.is_dark { 0.16 } else { 0.22 }));
    let far_rim = look(mix(p.mountain_far, p.sky_bottom, if p.is_dark { 0.38 } else { 0.48 }));
    if let Some(far_mesh) = terraced_silhouette_mesh(
        rect,
        horizon_y + 1.0,
        horizon_y + 2.0,
        rect.height() * if hero_mode { 0.135 } else { 0.125 },
        right_r,
        far_ridge_profile(p.preset, hero_mode),
        far_fill,
        far_rim,
        1.5,
    ) {
        shapes.push(far_mesh);
    }
    shapes.push(horizon_mist_mesh(
        rect,
        (horizon_v - 0.16).max(0.35),
        horizon_v + 0.015,
        right_r,
        look(p.sky_bottom),
        if p.is_dark { 0.12 } else { 0.15 },
    ));

    // 6) 中景水岸岬角剪影，自然围合中央反光海湾
    let coast_profile: &[(f32, f32)] = if hero_mode {
        &[
            (0.11, 0.68), (0.21, 0.42), (0.28, 0.22),
            (0.79, 0.00), (0.85, 0.34), (0.93, 0.72), (1.00, 0.94),
        ]
    } else {
        &[
            (0.14, 0.74), (0.26, 0.46), (0.36, 0.22),
            (0.84, 0.00), (0.91, 0.46), (1.00, 0.82),
        ]
    };
    let mid_fill = look(mix(p.mountain_far, p.mountain_near, 0.46));
    let mid_rim = look(mix(p.mountain_far, p.voxel_left, 0.22));
    if let Some(coast_mesh) = terraced_silhouette_mesh(
        rect,
        horizon_y + rect.height() * 0.015,
        horizon_y + rect.height() * 0.025,
        rect.height() * if hero_mode { 0.055 } else { 0.048 },
        right_r,
        coast_profile,
        mid_fill,
        mid_rim,
        1.2,
    ) {
        shapes.push(coast_mesh);
    }

    // 7) 计算焦点浮空体素台地锚点与尺度，先绘水面投影/波光再绘台地主体
    let unit = if hero_mode {
        (rect.width() * 0.036).min(rect.height() * 0.068).clamp(3.2, 15.5)
    } else {
        (rect.width() * 0.022).min(rect.height() * 0.036).clamp(3.2, 16.5)
    };
    let bob = (time * 0.55).sin() * (unit * 0.12);
    let plateau_anchor = if hero_mode {
        pos2(
            rect.left() + rect.width() * 0.61,
            rect.top() + rect.height() * 0.49 + bob,
        )
    } else {
        pos2(
            rect.left() + rect.width() * 0.74,
            rect.top() + rect.height() * 0.50 + bob,
        )
    };

    if let Some(water_mesh) = water_reflections_mesh(
        rect,
        horizon_v,
        right_r,
        plateau_anchor.x,
        unit * 3.4,
        pole_uv.0 - 0.04,
        time,
        p,
        &look,
    ) {
        shapes.push(water_mesh);
    }

    shapes.extend(floating_plateau_shapes(
        rect,
        p,
        hero_mode,
        right_r,
        plateau_anchor,
        unit,
        &look,
    ));

    // 8) 低伏非对称近景体素礁岸剪影，留出中央水面视野并贴合右下圆角
    let near_profile: &[(f32, f32)] = if hero_mode {
        &[
            (0.14, 0.36), (0.24, 0.18),
            (0.68, 0.00), (0.75, 0.24), (0.83, 0.52), (0.92, 0.80), (1.00, 1.00),
        ]
    } else {
        &[
            (0.10, 0.84), (0.19, 0.58), (0.28, 0.32), (0.35, 0.14),
            (0.75, 0.00), (0.83, 0.26), (0.91, 0.62), (1.00, 0.92),
        ]
    };
    let near_fill = look(p.mountain_near);
    let near_rim = look(mix(p.mountain_near, p.voxel_left, if p.is_dark { 0.28 } else { 0.22 }));
    if let Some(near_mesh) = terraced_silhouette_mesh(
        rect,
        rect.bottom(),
        rect.bottom(),
        rect.height() * if hero_mode { 0.125 } else { 0.115 },
        right_r,
        near_profile,
        near_fill,
        near_rim,
        1.6,
    ) {
        shapes.push(near_mesh);
    }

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

/// 首页 Hero 舞台：沉稳中性陈列面 + 右侧 48% 浮空体素台地/地平线水面景观 + 丝滑左遮罩。
pub fn hero_card(
    ui: &mut Ui,
    p: &Palette,
    a: &AppearanceSettings,
    time: f32,
    content: impl FnOnce(&mut Ui),
) {
    let width: f32 = ui.available_width().max(1.0);
    let height = (224.0 + ((width - 520.0) * 0.05).clamp(-16.0, 16.0)).clamp(208.0, 240.0);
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
        let art_painter = painter.with_clip_rect(art_rect);
        art_painter.extend(compose_scene(art_rect, p, &art_a, time, true));
        // 遮罩裁剪于 art_rect，既在左缘无接缝汇入卡片底色，又保持卡片左侧圆角利落完整
        art_painter.add(scrim_mesh(rect, p));
    }
    let border_col = if p.is_dark {
        with_alpha(p.border_subtle, 0.72)
    } else {
        p.border_subtle
    };
    painter.rect_stroke(rect, radius, Stroke::new(1.0, border_col), StrokeKind::Inside);

    let pad = if width < 680.0 { vec2(16.0, 16.0) } else { vec2(24.0, 24.0) };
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

    // 轻描地平线，承托右侧微缩体素建筑剪影
    let motif_hy = art.top() + art.height() * 0.80;
    let mut horizon_mesh = Mesh::default();
    push_quad(
        &mut horizon_mesh,
        pos2(art.left() + 2.0, motif_hy),
        pos2(art.right() - 2.0, motif_hy),
        pos2(art.right() - 2.0, (motif_hy + 1.0).min(art.bottom())),
        pos2(art.left() + 2.0, (motif_hy + 1.0).min(art.bottom())),
        with_alpha(track, 0.14),
    );
    painter.add(Shape::Mesh(Arc::new(horizon_mesh)));

    // 不同轮廓的建筑感轻量体素台地：原版浮空石碑台地、Fabric 错层织桥、Forge 铸造双拱、NeoForge 双晶柱。
    let unit = (art.height() * 0.14).clamp(3.0, 6.5);
    let rx = unit;
    let ry = unit * 0.48;
    let rz = unit * 0.86;
    let anchor = coords(rng.range(0.72, 0.78), 0.72);
    let top_c = theme::blend(base_fill, tint, if p.is_dark { 0.76 } else { 0.70 });
    let left_c = theme::blend(base_fill, track, if p.is_dark { 0.30 } else { 0.22 });
    let right_c = theme::blend(base_fill, track, if p.is_dark { 0.18 } else { 0.38 });
    let hi_top = theme::blend(top_c, p.text, if p.is_dark { 0.18 } else { 0.12 });
    let rock_top = theme::blend(base_fill, track, if p.is_dark { 0.22 } else { 0.16 });
    let rock_left = theme::blend(base_fill, track, if p.is_dark { 0.16 } else { 0.24 });
    let rock_right = theme::blend(base_fill, track, if p.is_dark { 0.11 } else { 0.32 });

    const VANILLA_MOTIF_BOXES: &[IsoBox] = &[
        IsoBox::new(-1.10, 1.10, -0.70, 0.70, -0.55, 0.00, BlockTone::Rock),
        IsoBox::new(-1.50, 1.50, -0.90, 0.90, 0.00, 0.42, BlockTone::Surface),
        IsoBox::new(-0.45, 0.45, -0.45, 0.45, 0.42, 1.45, BlockTone::Beacon),
    ];
    const FABRIC_MOTIF_BOXES: &[IsoBox] = &[
        IsoBox::new(-1.60, -0.20, -0.80, 0.40, 0.00, 0.48, BlockTone::Surface),
        IsoBox::new(-0.20, 1.35, -0.20, 0.95, 0.18, 0.62, BlockTone::Surface),
        IsoBox::new(0.45, 1.25, -0.50, 0.20, 0.62, 1.38, BlockTone::Beacon),
    ];
    const FORGE_MOTIF_BOXES: &[IsoBox] = &[
        IsoBox::new(-1.60, 1.60, -0.75, 0.75, 0.00, 0.38, BlockTone::Rock),
        IsoBox::new(-1.30, -0.55, -0.55, 0.35, 0.38, 1.32, BlockTone::Surface),
        IsoBox::new(0.55, 1.30, -0.55, 0.35, 0.38, 1.32, BlockTone::Surface),
        IsoBox::new(-1.35, 1.35, -0.60, 0.40, 1.32, 1.68, BlockTone::Beacon),
    ];
    const NEOFORGE_MOTIF_BOXES: &[IsoBox] = &[
        IsoBox::new(-1.40, 1.30, -0.80, 0.80, 0.00, 0.38, BlockTone::Rock),
        IsoBox::new(-1.05, -0.35, -0.55, 0.15, 0.38, 1.82, BlockTone::Beacon),
        IsoBox::new(0.35, 1.05, -0.35, 0.35, 0.38, 1.25, BlockTone::Surface),
    ];
    let boxes: &[IsoBox] = match loader {
        LoaderType::Vanilla => VANILLA_MOTIF_BOXES,
        LoaderType::Fabric => FABRIC_MOTIF_BOXES,
        LoaderType::Forge => FORGE_MOTIF_BOXES,
        LoaderType::NeoForge => NEOFORGE_MOTIF_BOXES,
    };
    let mut mesh = Mesh::default();
    for idx in sort_iso_boxes(boxes, (2.0 * ry) / rz) {
        let b = &boxes[idx];
        let (tc, lc, rc) = match b.tone {
            BlockTone::Beacon => (hi_top, left_c, right_c),
            BlockTone::Rock => (rock_top, rock_left, rock_right),
            _ => (top_c, left_c, right_c),
        };
        push_iso_box(&mut mesh, art, 0.0, anchor, rx, ry, rz, b, tc, lc, rc);
    }
    if !mesh.indices.is_empty() { painter.add(Shape::Mesh(Arc::new(mesh))); }

}

/// 设置页主题预设卡的真实迷你美术预览（明晰天水地平线 + 克制星轨弧 + 阶梯远山 + 迷你浮空体素台地）。
pub fn draw_preset_preview(painter: &Painter, rect: Rect, pal: &Palette) {
    if !rect.is_positive() || rect.width() < 16.0 || rect.height() < 12.0 {
        return;
    }
    let painter = painter.with_clip_rect(rect);
    let r = CornerRadius::same(4);
    painter.rect_filled(rect, r, pal.sky_top);

    let horizon_v = 0.67_f32;
    let pole_uv = (0.80_f32, 0.24_f32);
    let pole = pos2(rect.left() + rect.width() * pole_uv.0, rect.top() + rect.height() * pole_uv.1);

    // 1) 天空 + 明晰地平线 + 反光水面
    painter.add(sky_and_water_mesh(rect, horizon_v, pal, pole_uv, 0.0, |c| c));

    // 2) 两条清晰星轨弧（严格裁剪于地平线上方）
    let span = rect.width().max(rect.height());
    let arc_clip = Rect::from_min_max(
        pos2(rect.left() + 1.0, rect.top() + 1.0),
        pos2(rect.right() - 1.0, (rect.top() + rect.height() * horizon_v).max(rect.top() + 2.0)),
    );
    if arc_clip.is_positive() {
        for (i, (rad_mul, a0, a1, w)) in [
            (0.26_f32, 1.25_f32, 2.85_f32, 1.25_f32),
            (0.46, 1.55, 3.05, 0.90),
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
            let stroke = Stroke::new(*w, with_alpha(col, if pal.is_dark { 0.84 } else { 0.72 }));
            for run in clipped_polyline(&pts, arc_clip) {
                painter.add(Shape::Path(PathShape::line(run, stroke)));
            }
        }
    }

    // 3) 极简天体星点
    let moon_r = (rect.height() * 0.10).clamp(2.0, 4.2);
    if inside_margin(pole, rect, moon_r + 1.5) {
        painter.circle_filled(pole, moon_r, pal.celestial);
    }

    // 4) 阶梯远景岩台 + 水面投影与波光 + 迷你浮空台地
    let horizon_y = rect.top() + rect.height() * horizon_v;
    let far_rim = mix(pal.mountain_far, pal.sky_bottom, 0.35);
    if let Some(far_mesh) = terraced_silhouette_mesh(
        rect,
        horizon_y + 0.5,
        horizon_y + 1.5,
        rect.height() * 0.16,
        0.0,
        &[(0.16, 0.55), (0.30, 0.90), (0.39, 0.45), (0.76, 0.00), (0.87, 0.52), (1.00, 0.85)],
        pal.mountain_far,
        far_rim,
        1.0,
    ) {
        painter.add(far_mesh);
    }

    let mut water_mini = Mesh::default();
    let plateau_cx = rect.left() + rect.width() * 0.56;
    let shadow_y = horizon_y + (rect.bottom() - horizon_y) * 0.36;
    let sh_hw = (rect.width() * 0.11).clamp(4.0, 14.0);
    push_rounded_column(
        &mut water_mini,
        rect,
        0.0,
        plateau_cx - sh_hw,
        plateau_cx + sh_hw,
        shadow_y,
        (shadow_y + 1.6).min(rect.bottom()),
        with_alpha(pal.mountain_near, if pal.is_dark { 0.28 } else { 0.18 }),
    );
    let gl_y = horizon_y + (rect.bottom() - horizon_y) * 0.22;
    push_rounded_column(
        &mut water_mini,
        rect,
        0.0,
        pole.x - 5.0,
        pole.x + 5.0,
        gl_y,
        (gl_y + 1.1).min(rect.bottom()),
        with_alpha(pal.trail_bright, if pal.is_dark { 0.28 } else { 0.32 }),
    );
    if !water_mini.indices.is_empty() {
        painter.add(Shape::Mesh(Arc::new(water_mini)));
    }

    if rect.width() >= 44.0 && rect.height() >= 22.0 {
        let u = (rect.height() * 0.095).clamp(2.2, 4.6);
        let rx = u;
        let ry = u * 0.48;
        let rz = u * 0.86;
        let anchor = pos2(plateau_cx, rect.top() + rect.height() * 0.52);
        let mini_boxes = [
            IsoBox::new(-1.2, 1.2, -0.8, 0.8, -0.75, 0.0, BlockTone::Rock),
            IsoBox::new(-1.7, 1.7, -1.0, 1.0, 0.0, 0.45, BlockTone::Surface),
            IsoBox::new(-0.35, 0.55, -0.55, 0.25, 0.45, 1.45, BlockTone::Beacon),
        ];
        let mut p_mesh = Mesh::default();
        for idx in sort_iso_boxes(&mini_boxes, (2.0 * ry) / rz) {
            let b = &mini_boxes[idx];
            let (tc, lc, rc) = plateau_palette(pal, &|c| c, b.tone);
            push_iso_box(&mut p_mesh, rect, 0.0, anchor, rx, ry, rz, b, tc, lc, rc);
        }
        if !p_mesh.indices.is_empty() {
            painter.add(Shape::Mesh(Arc::new(p_mesh)));
        }
    }

    // 5) 近景低伏右岸收边
    if let Some(near_mesh) = terraced_silhouette_mesh(
        rect,
        rect.bottom(),
        rect.bottom(),
        rect.height() * 0.14,
        0.0,
        &[(0.18, 0.32), (0.76, 0.00), (0.89, 0.56), (1.00, 0.92)],
        pal.mountain_near,
        mix(pal.mountain_near, pal.voxel_left, 0.24),
        1.0,
    ) {
        painter.add(near_mesh);
    }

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

    #[test]
    fn iso_box_depth_sort_orders_back_to_front_for_all_presets() {
        let z_ray_k = (2.0 * 0.48) / 0.86;
        for preset in AppearancePreset::ALL {
            let boxes = preset_plateau_boxes(preset);
            let order = sort_iso_boxes(boxes, z_ray_k);
            assert_eq!(order.len(), boxes.len());
            let mut pos_in_order = vec![0usize; boxes.len()];
            for (rank, &idx) in order.iter().enumerate() {
                pos_in_order[idx] = rank;
            }
            for i in 0..boxes.len() {
                for j in 0..boxes.len() {
                    if i != j && iso_box_behind(&boxes[i], &boxes[j], z_ray_k) {
                        assert!(
                            pos_in_order[i] < pos_in_order[j],
                            "preset {:?}: box {} should draw before {}",
                            preset,
                            i,
                            j
                        );
                    }
                }
            }
        }
    }

}
