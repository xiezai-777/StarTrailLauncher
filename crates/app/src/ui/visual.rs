//! Headless 视觉几何/语义检查工具：直接走真实 egui `Context::run_ui` → `StarTrailApp::draw`
//! → `Context::tessellate`，检查真实 painter mesh 的有限性、有效裁剪、图层与布局边界。
//!
//! 不做软件光栅化、不生成 PNG（真实截图统一由 `tools/visual-preview` 生成），
//! 也不伪造 `app.draw`；所有断言都基于生产 UI 真实产出的 shapes / primitives。

use super::StarTrailApp;
use egui::epaint::Primitive;
use egui::{ClippedPrimitive, Color32, Context, RawInput, Rect, Shape, ViewportId};

/// 裁剪矩形允许半像素抗锯齿/描边误差（与 `tools/visual-preview/raster.py` 一致）。
pub const CLIP_TOL: f32 = 0.5;
/// 控件外轮廓允许的布局误差（逻辑点）。
const LAYOUT_TOL: f32 = 2.0;

#[derive(Debug, Default, Clone, Copy)]
pub struct GeometryStats {
    pub meshes: usize,
    pub clears: usize,
    pub callbacks: usize,
    pub vertices: usize,
    pub triangles: usize,
    pub visible_triangles: usize,
    pub offscreen_scroll_vertices: usize,
    pub geometry_bounds: Option<Rect>,
}

pub struct FrameCapture {
    pub label: String,
    pub screen: Rect,
    /// `app.draw` 之后根 `Ui` 的实际分配响应矩形（非尺寸假设）。
    pub root_response: Rect,
    pub background: Color32,
    pub text: String,
    /// 实际文本 shape 的内容与包围盒（供交互 smoke 定位真实按钮）。
    pub text_entries: Vec<(String, Rect)>,
    pub shape_rects: Vec<Rect>,
    shape_kinds: Vec<&'static str>,
    shape_text_idx: Vec<Option<usize>>,
    // The original clip belongs to this exact shape; tessellation may discard fully culled shapes.
    shape_clip_rects: Vec<Rect>,
    pub primitives: Vec<ClippedPrimitive>,
    pub stats: GeometryStats,
    geometry_errors: Vec<String>,
}

fn rect_finite(r: Rect) -> bool {
    r.min.x.is_finite() && r.min.y.is_finite() && r.max.x.is_finite() && r.max.y.is_finite()
}

fn pos_finite(p: egui::Pos2) -> bool {
    p.x.is_finite() && p.y.is_finite()
}

/// Recognize geometry that is wholly outside the viewport and culled by *its own*
/// original painter clip, before tessellation. egui can remove such shapes entirely
/// (so no clipped primitive exists for them). This does not exempt any shape with a
/// visible viewport intersection, nor an invalid/out-of-viewport original clip.
fn fully_culled_offscreen(shape: Rect, clip: Rect, screen: Rect) -> bool {
    rect_finite(shape)
        && rect_finite(clip)
        && rect_finite(screen)
        && clip.min.x >= screen.min.x - CLIP_TOL
        && clip.min.y >= screen.min.y - CLIP_TOL
        && clip.max.x <= screen.max.x + CLIP_TOL
        && clip.max.y <= screen.max.y + CLIP_TOL
        && !shape.intersect(screen).is_positive()
        && !shape.intersect(clip).is_positive()
}

fn shape_kind(s: &Shape) -> &'static str {
    match s {
        Shape::Noop => "Noop",
        Shape::Vec(_) => "Vec",
        Shape::Circle(_) => "Circle",
        Shape::Ellipse(_) => "Ellipse",
        Shape::LineSegment { .. } => "LineSegment",
        Shape::Path(_) => "Path",
        Shape::Band(_) => "Band",
        Shape::QuadraticBezier(_) => "QuadraticBezier",
        Shape::CubicBezier(_) => "CubicBezier",
        Shape::Rect(_) => "Rect",
        Shape::Text(_) => "Text",
        Shape::Mesh(_) => "Mesh",
        Shape::Clear(_) => "Clear",
        Shape::Callback(_) => "Callback",
    }
}

/// 执行一帧真实 UI 绘制并收集 tessellated 几何；不写盘、不栅格化。
pub fn capture(
    ctx: &Context,
    size: [f32; 2],
    app: &mut StarTrailApp,
    label: &str,
) -> FrameCapture {
    capture_with_events(ctx, size, app, label, Vec::new())
}

/// 带真实 egui 输入事件执行一帧（供交互 smoke 验证真实控件响应）。
pub fn capture_with_events(
    ctx: &Context,
    size: [f32; 2],
    app: &mut StarTrailApp,
    label: &str,
    events: Vec<egui::Event>,
) -> FrameCapture {
    capture_with_scale(ctx, size, 1.0, app, label, events)
}

/// 带指定 `pixels_per_point` 执行一帧真实绘制；输入与 shape 为逻辑点，
/// 输出 mesh/clip/边界统一换算到物理像素，以覆盖 HiDPI 缩放回归。
pub fn capture_with_scale(
    ctx: &Context,
    size: [f32; 2],
    pixels_per_point: f32,
    app: &mut StarTrailApp,
    label: &str,
    events: Vec<egui::Event>,
) -> FrameCapture {
    // Keep deterministic static captures but never rewind an egui Context after wheel/animation input.
    let now = ctx.input(|i| i.time).max(0.0);
    capture_with_scale_at_time(ctx, size, pixels_per_point, app, label, events, now)
}

/// Input time is explicit for deterministic animated interactions (e.g. wheel
/// smoothing). Existing static captures continue to use the fixed 0.0 clock.
pub fn capture_with_scale_at_time(
    ctx: &Context,
    size: [f32; 2],
    pixels_per_point: f32,
    app: &mut StarTrailApp,
    label: &str,
    events: Vec<egui::Event>,
    time: f64,
) -> FrameCapture {
    let ppp = if pixels_per_point.is_finite() && pixels_per_point > 0.0 {
        pixels_per_point
    } else {
        1.0
    };
    let logical = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0], size[1]));
    let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(size[0] * ppp, size[1] * ppp));
    let scale_rect = |r: Rect| {
        Rect::from_min_max(
            egui::pos2(r.min.x * ppp, r.min.y * ppp),
            egui::pos2(r.max.x * ppp, r.max.y * ppp),
        )
    };
    let mut input = RawInput {
        screen_rect: Some(logical),
        time: Some(time),
        max_texture_side: Some(4096),
        events,
        ..Default::default()
    };
    input.viewports.entry(ViewportId::ROOT).or_default().native_pixels_per_point = Some(ppp);

    let mut root_response = Rect::NOTHING;
    let mut output = ctx.run_ui(input, |ui| {
        app.draw(ui);
        root_response = ui.min_rect();
    });
    // egui 要求显式消费 textures_delta，否则 drop 时 panic（本工具不栅格化/不写盘）。
    output.textures_delta.clear();
    let background = ctx.style_of(ctx.theme()).visuals.panel_fill;

    let mut text = String::new();
    let mut text_entries = Vec::new();
    let mut shape_rects = Vec::with_capacity(output.shapes.len());
    let mut shape_kinds = Vec::with_capacity(output.shapes.len());
    let mut shape_text_idx = Vec::with_capacity(output.shapes.len());
    let mut shape_clip_rects = Vec::with_capacity(output.shapes.len());
    for cs in &output.shapes {
        let mut rect = cs.shape.visual_bounding_rect();
        let text_idx = if let Shape::Text(t) = &cs.shape {
            let content = t.galley.job.text.clone();
            text.push_str(&content);
            text.push('\n');
            // 空文本 galley 的 mesh_bounds 在 egui 中可能是 NaN 哨兵；它不产出任何 mesh。
            if content.is_empty() && !rect_finite(rect) {
                rect = Rect::NOTHING;
            }
            text_entries.push((content, scale_rect(rect)));
            Some(text_entries.len() - 1)
        } else {
            None
        };
        shape_rects.push(scale_rect(rect));
        shape_kinds.push(shape_kind(&cs.shape));
        shape_text_idx.push(text_idx);
        shape_clip_rects.push(scale_rect(cs.clip_rect));
    }
    let mut primitives = ctx.tessellate(output.shapes, output.pixels_per_point);
    if (ppp - 1.0).abs() > f32::EPSILON {
        for p in &mut primitives {
            p.clip_rect = scale_rect(p.clip_rect);
            match &mut p.primitive {
                Primitive::Mesh(mesh) => {
                    for v in &mut mesh.vertices {
                        v.pos = egui::pos2(v.pos.x * ppp, v.pos.y * ppp);
                    }
                }
                Primitive::Clear(r) => *r = scale_rect(*r),
                Primitive::Callback(_) => {}
            }
        }
    }
    let (stats, geometry_errors) = analyze(&primitives, screen);

    FrameCapture {
        label: label.to_owned(),
        screen,
        root_response: scale_rect(root_response),
        background,
        text,
        text_entries,
        shape_rects,
        shape_kinds,
        shape_text_idx,
        shape_clip_rects,
        primitives,
        stats,
        geometry_errors,
    }
}

fn analyze(primitives: &[ClippedPrimitive], screen: Rect) -> (GeometryStats, Vec<String>) {
    let mut st = GeometryStats::default();
    let mut errs = Vec::new();
    let mut min = egui::pos2(f32::INFINITY, f32::INFINITY);
    let mut max = egui::pos2(f32::NEG_INFINITY, f32::NEG_INFINITY);

    for (layer, p) in primitives.iter().enumerate() {
        let clip = p.clip_rect;
        let clip_ok = rect_finite(clip);
        if !clip_ok {
            errs.push(format!("layer {layer}: 非有限 clip_rect {clip:?}"));
        } else if clip.min.x < -CLIP_TOL
            || clip.min.y < -CLIP_TOL
            || clip.max.x > screen.max.x + CLIP_TOL
            || clip.max.y > screen.max.y + CLIP_TOL
        {
            errs.push(format!("layer {layer}: 有效裁剪越出视口 {clip:?} vs {screen:?}"));
        }
        let clip_in_viewport = clip_ok
            && clip.min.x >= -CLIP_TOL
            && clip.min.y >= -CLIP_TOL
            && clip.max.x <= screen.max.x + CLIP_TOL
            && clip.max.y <= screen.max.y + CLIP_TOL;
        let effective = if clip_ok {
            Rect::from_min_max(
                egui::pos2(clip.min.x.max(screen.min.x), clip.min.y.max(screen.min.y)),
                egui::pos2(clip.max.x.min(screen.max.x), clip.max.y.min(screen.max.y)),
            )
        } else {
            screen
        };

        match &p.primitive {
            Primitive::Mesh(mesh) => {
                st.meshes += 1;
                if mesh.indices.len() % 3 != 0 {
                    errs.push(format!("layer {layer}: 索引数 {} 非 3 的倍数", mesh.indices.len()));
                }
                if mesh.indices.iter().any(|&i| i as usize >= mesh.vertices.len()) {
                    errs.push(format!(
                        "layer {layer}: 索引越界 (vertices={})",
                        mesh.vertices.len()
                    ));
                }
                st.vertices += mesh.vertices.len();
                for v in &mesh.vertices {
                    if !pos_finite(v.pos) || !pos_finite(v.uv) {
                        errs.push(format!(
                            "layer {layer}: 非有限顶点 pos={:?} uv={:?}",
                            v.pos, v.uv
                        ));
                        break;
                    }
                    min.x = min.x.min(v.pos.x);
                    min.y = min.y.min(v.pos.y);
                    max.x = max.x.max(v.pos.x);
                    max.y = max.y.max(v.pos.y);
                    // 超出视口但被视口内有效 clip 裁掉的顶点属于滚动区离屏内容，不是外面板溢出。
                    if clip_in_viewport
                        && (v.pos.x < screen.min.x - LAYOUT_TOL
                            || v.pos.x > screen.max.x + LAYOUT_TOL
                            || v.pos.y < screen.min.y - LAYOUT_TOL
                            || v.pos.y > screen.max.y + LAYOUT_TOL)
                    {
                        st.offscreen_scroll_vertices += 1;
                    }
                }

                for tri in mesh.indices.chunks_exact(3) {
                    st.triangles += 1;
                    let (a, b, c) = (tri[0] as usize, tri[1] as usize, tri[2] as usize);
                    if a >= mesh.vertices.len() || b >= mesh.vertices.len() || c >= mesh.vertices.len() {
                        continue;
                    }
                    let (pa, pb, pc) = (
                        mesh.vertices[a].pos,
                        mesh.vertices[b].pos,
                        mesh.vertices[c].pos,
                    );
                    if !pos_finite(pa) || !pos_finite(pb) || !pos_finite(pc) {
                        continue;
                    }
                    let tx0 = pa.x.min(pb.x).min(pc.x).max(effective.min.x);
                    let ty0 = pa.y.min(pb.y).min(pc.y).max(effective.min.y);
                    let tx1 = pa.x.max(pb.x).max(pc.x).min(effective.max.x);
                    let ty1 = pa.y.max(pb.y).max(pc.y).min(effective.max.y);
                    if tx1 > tx0 && ty1 > ty0 {
                        st.visible_triangles += 1;
                    }
                }
            }
            Primitive::Clear(rect) => {
                st.clears += 1;
                if !rect_finite(*rect) {
                    errs.push(format!("layer {layer}: 非有限 Clear 矩形 {rect:?}"));
                }
            }
            Primitive::Callback(_) => st.callbacks += 1,
        }
    }

    if min.x.is_finite() && max.x.is_finite() {
        st.geometry_bounds = Some(Rect::from_min_max(min, max));
    }
    if st.meshes == 0 || st.triangles == 0 {
        errs.push("真实 egui painter 没有输出 mesh/三角形".into());
    }
    if st.visible_triangles == 0 {
        errs.push("没有三角形落入有效视口（疑似空白帧）".into());
    }
    (st, errs)
}

impl FrameCapture {
    /// Prove a text shape is fully inside its own effective painter clip.
    /// Merely intersecting the screen is insufficient for scrolled content.
    pub fn has_unclipped_text(&self, needle: &str) -> bool {
        self.shape_text_idx.iter().zip(&self.shape_clip_rects).any(|(idx, clip)| {
            let Some((text, rect)) = idx.and_then(|i| self.text_entries.get(i)) else {
                return false;
            };
            text.contains(needle)
                && rect_finite(*rect)
                && rect_finite(*clip)
                && rect.is_positive()
                && clip.intersect(self.screen).contains_rect(*rect)
        })
    }

    /// 实际 mesh 顶点/索引有限性、索引边界与有效视口裁剪断言。
    pub fn assert_geometry(&self) {
        assert!(
            self.geometry_errors.is_empty(),
            "{}: 真实 egui 几何异常 ({} 项):\n  {}",
            self.label,
            self.geometry_errors.len(),
            self.geometry_errors.join("\n  ")
        );
        assert!(
            self.stats.visible_triangles > 0,
            "{}: 画面无可见三角形",
            self.label
        );
        assert_eq!(
            self.background.a(),
            255,
            "{}: 窗口背景必须不透明（禁止透明窗口/系统玻璃合成）",
            self.label
        );
    }

    /// 基于根面板实际响应矩形与 shape 实际包围盒的边界断言；
    /// 纵向超出但被视口内有效 clip 裁掉的滚动内容单独归类，不算外面板溢出。
    pub fn assert_layout(&self) -> usize {
        let mut errs = Vec::new();
        let screen = self.screen;
        if !rect_finite(self.root_response)
            || self.root_response.min.x < -LAYOUT_TOL
            || self.root_response.min.y < -LAYOUT_TOL
            || self.root_response.max.x > screen.max.x + LAYOUT_TOL
            || self.root_response.max.y > screen.max.y + LAYOUT_TOL
        {
            errs.push(format!(
                "根面板实际响应矩形溢出视口: {:?} vs {screen:?}",
                self.root_response
            ));
        }

        let clips: Vec<Rect> = self
            .primitives
            .iter()
            .map(|p| p.clip_rect)
            .filter(|c| rect_finite(*c))
            .collect();
        let mut offscreen_scroll = 0usize;
        for (i, r) in self.shape_rects.iter().enumerate() {
            // egui 用 Rect::NOTHING ([inf,inf]-[-inf,-inf]) 表示空 shape 的合法哨兵；
            // 用浮点逐分量比较避免 debug 下 PartialEq 对 NaN 断言 panic。
            if r.min.x == f32::INFINITY
                && r.min.y == f32::INFINITY
                && r.max.x == f32::NEG_INFINITY
                && r.max.y == f32::NEG_INFINITY
            {
                continue;
            }
            let kind = self.shape_kinds.get(i).copied().unwrap_or("Unknown");
            let snippet = self.shape_text_idx.get(i).copied().flatten()
                .map(|idx| self.text_entries[idx].0.chars().take(48).collect::<String>())
                .unwrap_or_default();
            if !rect_finite(*r) {
                errs.push(format!(
                    "shape {i} ({kind}) `{snippet}`: 非有限包围盒 {r:?}"
                ));
                continue;
            }
            // 文本与面板/控件矩形属于实际 UI 响应边界，横向/纵向溢出外面板时都必须由
            // 视口内有效 clip 完全裁掉（如滚动区、单行 TextEdit 的文本裁剪），否则即为真实越界。
            let is_ui = matches!(kind, "Text" | "Rect");
            let horizontal_overflow = r.min.x < -LAYOUT_TOL || r.max.x > screen.max.x + LAYOUT_TOL;
            let vertical_overflow = r.min.y < -LAYOUT_TOL || r.max.y > screen.max.y + LAYOUT_TOL;
            if !horizontal_overflow && !vertical_overflow {
                continue;
            }
            let inside_screen = Rect::from_min_max(
                egui::pos2(r.min.x.max(screen.min.x), r.min.y.max(screen.min.y)),
                egui::pos2(r.max.x.min(screen.max.x), r.max.y.min(screen.max.y)),
            );
            // Fully culled shapes can be absent from `primitives`, because tessellation
            // removes them. In particular a scroll area's offscreen frame can have a
            // horizontal overhang even though none of it is visible. Validate the exact
            // original shape clip here; retain strict existing visible-geometry checks
            // below for every shape that intersects the viewport.
            if self.shape_clip_rects.get(i).is_some_and(|c| fully_culled_offscreen(*r, *c, screen)) {
                offscreen_scroll += 1;
                continue;
            }
            let clipped = clips.iter().any(|c| {
                if c.min.x < -CLIP_TOL
                    || c.max.x > screen.max.x + CLIP_TOL
                    || c.min.y < -CLIP_TOL
                    || c.max.y > screen.max.y + CLIP_TOL
                {
                    return false;
                }
                if inside_screen.is_positive() {
                    // 位于视口内的可见部分必须完全落在有效 clip 内，杜绝漏出外面板。
                    c.min.x <= inside_screen.min.x + LAYOUT_TOL
                        && c.min.y <= inside_screen.min.y + LAYOUT_TOL
                        && c.max.x >= inside_screen.max.x - LAYOUT_TOL
                        && c.max.y >= inside_screen.max.y - LAYOUT_TOL
                } else {
                    // Completely offscreen shapes require their original clip above;
                    // an unrelated rasterized primitive cannot establish their clipping.
                    false
                }
            });
            if clipped {
                offscreen_scroll += 1;
            } else if is_ui && horizontal_overflow {
                errs.push(format!(
                    "shape {i} ({kind}) `{snippet}`: 水平溢出外面板且无有效裁剪 {r:?} (viewport {screen:?})"
                ));
            } else {
                errs.push(format!(
                    "shape {i} ({kind}) `{snippet}`: 近外面板溢出且无有效裁剪 {r:?} (viewport {screen:?})"
                ));
            }
        }
        assert!(
            errs.is_empty(),
            "{}: 布局边界异常 ({} 项):\n  {}",
            self.label,
            errs.len(),
            errs.join("\n  ")
        );
        offscreen_scroll
    }

    /// 真实 tessellated mesh 顶点中是否出现指定颜色（如自定义主色），无需光栅化。
    pub fn has_vertex_color(&self, color: Color32) -> bool {
        self.primitives.iter().any(|p| {
            matches!(&p.primitive, Primitive::Mesh(m) if m.vertices.iter().any(|v| v.color == color))
        })
    }

    /// 真实 mesh 几何 + 颜色的确定性指纹（非像素哈希）。
    pub fn mesh_signature(&self) -> u64 {
        let mut h = 0xcbf2_9ce4_8422_2325u64;
        let mut feed = |v: u64| {
            h ^= v;
            h = h.wrapping_mul(0x100_0000_01b3);
        };
        for p in &self.primitives {
            feed((p.clip_rect.min.x.to_bits() as u64) << 32 | p.clip_rect.max.y.to_bits() as u64);
            if let Primitive::Mesh(m) = &p.primitive {
                feed(m.indices.len() as u64);
                for v in &m.vertices {
                    feed(v.pos.x.to_bits() as u64);
                    feed(v.pos.y.to_bits() as u64);
                    for c in v.color.to_array() {
                        feed(c as u64);
                    }
                }
                for &i in &m.indices {
                    feed(i as u64);
                }
            }
        }
        h
    }
}

#[cfg(test)]
mod offscreen_culling_tests {
    use super::*;

    #[test]
    fn fully_culled_scroll_rect_uses_its_own_original_clip() {
        let screen = Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(800.0, 520.0));
        let scroll_clip = Rect::from_min_max(egui::pos2(8.0, 56.0), egui::pos2(792.0, 512.0));
        let offscreen = Rect::from_min_max(egui::pos2(-9.0, 657.0), egui::pos2(812.0, 688.0));
        assert!(fully_culled_offscreen(offscreen, scroll_clip, screen));
        let visibly_overflowing = offscreen.translate(egui::vec2(0.0, -500.0));
        // Visible horizontal overflows still proceed through assert_layout's strict checks.
        assert!(!fully_culled_offscreen(visibly_overflowing, scroll_clip, screen));
        assert!(!fully_culled_offscreen(offscreen, Rect::EVERYTHING, screen));
        let out_of_viewport_clip = Rect::from_min_max(egui::pos2(-25.0, 0.0), egui::pos2(800.0, 800.0));
        assert!(!fully_culled_offscreen(offscreen, out_of_viewport_clip, screen));
    }
}
