//! 原生轻量 3D Minecraft 兼容角色皮肤预览（纯 egui/epaint 网格 + 代码生成 64×64 像素图集）。
//!
//! 设计特点：
//! - 严格遵循 Minecraft 经典人型 6 关节长方体比例：
//!   头 `8×8×8`、躯干 `8×12×4`、左右臂各 `4×12×4`、左右腿各 `4×12×4`（总高 32 单位）。
//! - 真 3D 透视投影、背面剔除、基于相机距离的画家算法深度排序与方向光照着色。
//! - 原创「星轨探险家」64×64 标准 Minecraft UV 像素皮肤图集（代码原生生成，不依赖外部美术或网络，
//!   按账号标识 `player_seed` 确定性派生围巾/目色/星徽点缀，明确呈现为默认本地预览而非拉取的在线皮肤）。
//! - 每个 `(egui::Context, player_seed)` 仅上传并缓存一次 `TextureOptions::NEAREST` 纹理，
//!   多上下文隔离、有界缓存避免内存泄漏；严格裁剪且坐标全有限。
//! - 静止时柔和缓慢自转，支持鼠标拖拽自由旋转（俯仰钳制）、双击复位与键盘方向键微调；
//!   开启 `reduced_motion` 时停止自主旋转与呼吸摆动，但保留手动拖拽与复位交互。

use startrail_core::model::{OfflineSkin,SkinModel};
use super::theme::{self, Palette};
use egui::epaint::Vertex;
use egui::{
    Color32, ColorImage, CursorIcon, Id, ImageData, Key, Mesh, Pos2, Rect, Role, Sense, Shape,
    Stroke, StrokeKind, TextureHandle, TextureOptions, Ui, WidgetInfo, pos2, vec2,
};
use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::time::Duration;

const ATLAS_SIZE: usize = 64;
const MAX_CACHED_ATLASES: usize = 8;

/// 默认三七分探险家站姿角度（微侧身 + 轻微俯视）。
const DEFAULT_YAW: f32 = 0.27;
const DEFAULT_PITCH: f32 = 0.09;
const MIN_PITCH: f32 = -0.65;
const MAX_PITCH: f32 = 0.75;

const AUTO_ROTATE_RAD_PER_SEC: f32 = 0.14;
const IDLE_SWAY_RAD_PER_SEC: f32 = 0.85;
const MAX_FRAME_DT: f32 = 0.1;
const REPAINT_INTERVAL_MS: u64 = 33;

const MAX_LOOK_YAW: f32 = 0.20;
const MAX_LOOK_PITCH: f32 = 0.14;
const LOOK_FOLLOW_OMEGA: f32 = 10.5;
const LOOK_RETURN_OMEGA: f32 = 10.5;
const LOOK_DRAG_SETTLE_OMEGA: f32 = 14.0;

const DRAG_YAW_SENSITIVITY: f32 = 0.012;
const DRAG_PITCH_SENSITIVITY: f32 = 0.009;
const KEY_ROTATE_STEP: f32 = 0.14;

/// 相机距离（单位：皮肤像素；模型总高 32，半径约 18，保证所有顶点始终严格位于相机前方）。
const CAM_DIST: f32 = 76.0;
const MODEL_HEIGHT_UNITS: f32 = 35.0;
const MODEL_WIDTH_UNITS: f32 = 22.0;

const ATLAS_CACHE_KEY: &str = "startrail-skin-preview-atlas-cache-v1";

/// 交互式原生 3D 玩家皮肤预览组件状态。
#[derive(Debug, Clone)]
pub struct SkinPreview {
    yaw: f32,
    pitch: f32,
    pose_phase: f32,
    look_yaw: f32,
    look_pitch: f32,
    look_yaw_vel: f32,
    look_pitch_vel: f32,
    auto_spin_blend: f32,
    last_time: Option<f64>,
}

impl Default for SkinPreview {
    fn default() -> Self {
        Self {
            yaw: DEFAULT_YAW,
            pitch: DEFAULT_PITCH,
            pose_phase: 0.0,
            look_yaw: 0.0,
            look_pitch: 0.0,
            look_yaw_vel: 0.0,
            look_pitch_vel: 0.0,
            auto_spin_blend: 1.0,
            last_time: None,
        }
    }
}

impl SkinPreview {
    /// 在当前布局宽度与指定 `height` 的分配矩形内绘制 3D 默认探险家皮肤预览。
    pub fn draw(
        &mut self,
        ui: &mut Ui,
        p: &Palette,
        height: f32,
        reduced_motion: bool,
        player_seed: &str,
    ) {
        self.draw_with_skin(ui,p,height,reduced_motion,player_seed,None);
    }

    pub fn draw_with_skin(
        &mut self,ui:&mut Ui,p:&Palette,height:f32,reduced_motion:bool,
        player_seed:&str,custom_skin:Option<&OfflineSkin>,
    ) {
        self.sanitize_angles();

        let avail_w = ui.available_width();
        let width = if avail_w.is_finite() { avail_w.max(0.0) } else { 0.0 };
        let alloc_h = if height.is_finite() { height.max(0.0) } else { 0.0 };
        if width < 1.0 || alloc_h < 1.0 {
            return;
        }

        let (rect, resp) = ui.allocate_exact_size(vec2(width, alloc_h), Sense::click_and_drag());
        if !rect.is_positive()
            || !rect.min.x.is_finite()
            || !rect.min.y.is_finite()
            || !rect.max.x.is_finite()
            || !rect.max.y.is_finite()
        {
            return;
        }

        let ctx = ui.ctx().clone();
        let mut user_rotated = false;

        if resp.double_clicked() {
            self.reset_view();
            user_rotated = true;
        }

        let dragging = resp.dragged();
        if dragging {
            let delta = resp.drag_delta();
            if delta.x.is_finite() && delta.y.is_finite() && (delta.x != 0.0 || delta.y != 0.0) {
                self.apply_drag(delta.x, delta.y);
                user_rotated = true;
            }
        }

        if resp.has_focus() {
            ctx.memory_mut(|m| {
                m.set_focus_lock_filter(
                    resp.id,
                    egui::EventFilter {
                        horizontal_arrows: true,
                        vertical_arrows: true,
                        ..Default::default()
                    },
                );
            });
            let (left, right, up, down, home) = ctx.input(|i| {
                (
                    i.key_pressed(Key::ArrowLeft),
                    i.key_pressed(Key::ArrowRight),
                    i.key_pressed(Key::ArrowUp),
                    i.key_pressed(Key::ArrowDown),
                    i.key_pressed(Key::Home),
                )
            });
            if left {
                self.yaw = wrap_angle(self.yaw - KEY_ROTATE_STEP);
                user_rotated = true;
            }
            if right {
                self.yaw = wrap_angle(self.yaw + KEY_ROTATE_STEP);
                user_rotated = true;
            }
            if up {
                self.pitch = (self.pitch - KEY_ROTATE_STEP).clamp(MIN_PITCH, MAX_PITCH);
                user_rotated = true;
            }
            if down {
                self.pitch = (self.pitch + KEY_ROTATE_STEP).clamp(MIN_PITCH, MAX_PITCH);
                user_rotated = true;
            }
            if home {
                self.reset_view();
                user_rotated = true;
            }
        }

        // 时间步进：仅在非减少动效且未被用户拖拽时缓慢自转、呼吸微摆与临界阻尼鼠标随动；
        // 即使在减少动效下也同步 last_time，避免切换动效选项时跳帧。
        let now = ctx.input(|i| i.time);
        let dt = self.step_time(now);
        if !reduced_motion && !dragging {
            if dt > 0.0 {
                let spin_target = if resp.hovered() { 0.0 } else { 1.0 };
                let spin_tau = if resp.hovered() { 0.16 } else { 0.35 };
                let spin_ease = 1.0 - (-dt / spin_tau).exp();
                self.auto_spin_blend += (spin_target - self.auto_spin_blend) * spin_ease;
                if self.auto_spin_blend > 0.001 {
                    self.yaw = wrap_angle(
                        self.yaw + dt * AUTO_ROTATE_RAD_PER_SEC * self.auto_spin_blend,
                    );
                }

                let pointer = ctx.input(|i| i.pointer.hover_pos());
                let (target_yaw, target_pitch, follow_omega) =
                    if let Some(pt) = pointer.filter(|pt| rect.contains(*pt)) {
                        (
                            ((pt.x - rect.center().x) / rect.width() * 0.44)
                                .clamp(-MAX_LOOK_YAW, MAX_LOOK_YAW),
                            ((pt.y - rect.center().y) / rect.height() * 0.34)
                                .clamp(-MAX_LOOK_PITCH, MAX_LOOK_PITCH),
                            LOOK_FOLLOW_OMEGA,
                        )
                    } else {
                        (0.0, 0.0, LOOK_RETURN_OMEGA)
                    };
                step_damped_spring(
                    &mut self.look_yaw,
                    &mut self.look_yaw_vel,
                    target_yaw,
                    dt,
                    follow_omega,
                    MAX_LOOK_YAW,
                );
                step_damped_spring(
                    &mut self.look_pitch,
                    &mut self.look_pitch_vel,
                    target_pitch,
                    dt,
                    follow_omega,
                    MAX_LOOK_PITCH,
                );
                self.pose_phase = (self.pose_phase + dt * IDLE_SWAY_RAD_PER_SEC).rem_euclid(TAU);
            }
            if user_rotated {
                ctx.request_repaint();
            } else {
                ctx.request_repaint_after(Duration::from_millis(REPAINT_INTERVAL_MS));
            }
        } else {
            if reduced_motion {
                self.look_yaw = 0.0;
                self.look_pitch = 0.0;
                self.look_yaw_vel = 0.0;
                self.look_pitch_vel = 0.0;
            } else if dt > 0.0 {
                self.auto_spin_blend = 0.0;
                step_damped_spring(
                    &mut self.look_yaw,
                    &mut self.look_yaw_vel,
                    0.0,
                    dt,
                    LOOK_DRAG_SETTLE_OMEGA,
                    MAX_LOOK_YAW,
                );
                step_damped_spring(
                    &mut self.look_pitch,
                    &mut self.look_pitch_vel,
                    0.0,
                    dt,
                    LOOK_DRAG_SETTLE_OMEGA,
                    MAX_LOOK_PITCH,
                );
            }
            if user_rotated || dragging {
                ctx.request_repaint();
            }
        }

        let clip = ui.clip_rect().intersect(rect);
        if !clip.is_positive() {
            return;
        }
        let painter = ui.painter().with_clip_rect(clip);

        // 1) 每个 (egui::Context, player_seed) 缓存一次 64×64 最近邻皮肤纹理。
        let atlas_data = if let Some(skin)=custom_skin {
            let identity=format!("custom:{player_seed}:{:?}:{}",skin.model,skin.revision());
            get_or_create_atlas_data(&ctx,fnv1a_64(&identity),||skin.rgba().unwrap_or_else(||generate_explorer_skin_atlas(player_seed)))
        } else {
            get_or_create_atlas(&ctx,fnv1a_64(player_seed),player_seed)
        };

        // 2) 计算缩放与锚点：角色饱满居中且在任意偏航/俯仰与紧凑 800×520 下均不裁切。
        let scale = compute_scale(rect);
        if !scale.is_finite() || scale <= 0.05 {
            return;
        }
        let center = pos2(rect.center().x, rect.center().y - rect.height() * 0.010);

        // 3) 柔和弥散环境光晕（单一平滑径向衰减冷调 Mesh，绝无同心圆环或过曝亮球）。
        if let Some(halo) = build_environmental_halo_mesh(rect, center, scale, p) {
            painter.add(Shape::Mesh(Arc::new(halo)));
        }

        // 4) 构造自然体态与贴合鞋底的真实 3D 地面接触影。
        let mut pose = if reduced_motion {
            PoseAngles::calm_static()
        } else {
            PoseAngles::idle_animated(self.pose_phase)
        };
        if !reduced_motion {
            pose.apply_pointer_follow(self.look_yaw, self.look_pitch, self.yaw);
        }

        let cuboids = build_skin_base_cuboids(pose, custom_skin.map(|skin| skin.model).unwrap_or(SkinModel::Classic));
        let (ground_y, feet_mid, footprints) = collect_foot_footprints(&cuboids);
        let floor_fade = ground_plane_visibility(ground_y, self.pitch);
        if floor_fade > 0.005 {
            if let Some(shadow) = build_ground_shadow_mesh(
                rect,
                center,
                scale,
                self.yaw,
                self.pitch,
                feet_mid,
                floor_fade,
                p,
            ) {
                painter.add(Shape::Mesh(Arc::new(shadow)));
            }
            for foot in &footprints {
                if let Some(contact) = build_foot_contact_shadow_mesh(
                    rect,
                    center,
                    scale,
                    self.yaw,
                    self.pitch,
                    foot,
                    floor_fade,
                    p,
                ) {
                    painter.add(Shape::Mesh(Arc::new(contact)));
                }
            }
        }

        // R13 body geometry is unchanged for default skins. Custom skins also
        // render the actual transparent outer layer (hat, jacket, sleeves and pants).
        let overlay_cuboids;
        let render_parts:&[CuboidSpec]=if let Some(skin)=custom_skin {
            overlay_cuboids=with_skin_overlays(&cuboids,skin.model);
            &overlay_cuboids
        } else { &cuboids };
        let quads = build_projected_quads_for_cuboids(
            &atlas_data.rgba,
            render_parts,
            self.yaw,
            self.pitch,
            center,
            scale,
            p,
        );
        if let Some(model_mesh) = build_skin_mesh(&atlas_data.texture, &quads, rect) {
            painter.add(Shape::Mesh(Arc::new(model_mesh)));
        }

        if resp.has_focus() {
            painter.rect_stroke(
                rect.shrink(1.0),
                p.control_radius(),
                Stroke::new(1.5, p.accent),
                StrokeKind::Inside,
            );
        }

        resp.widget_info(|| {
            WidgetInfo::labeled(
                Role::Button,
                true,
                if custom_skin.is_some() {"3D 自定义离线皮肤预览（拖拽旋转，双击复位）"} else {"3D 默认探险家皮肤预览（拖拽旋转，双击复位）"}.to_owned(),
            )
        });
        let cursor = if dragging {
            CursorIcon::Grabbing
        } else {
            CursorIcon::Grab
        };
        let _ = resp.on_hover_cursor(cursor).on_hover_text(if custom_skin.is_some() {"自定义离线皮肤 · 拖动旋转，双击复位"} else {"本地玩家皮肤预览 · 拖动旋转，双击复位"});
    }

    fn sanitize_angles(&mut self) {
        if !self.yaw.is_finite() {
            self.yaw = DEFAULT_YAW;
        } else {
            self.yaw = wrap_angle(self.yaw);
        }
        if !self.pitch.is_finite() {
            self.pitch = DEFAULT_PITCH;
        } else {
            self.pitch = self.pitch.clamp(MIN_PITCH, MAX_PITCH);
        }
        if !self.pose_phase.is_finite() {
            self.pose_phase = 0.0;
        }
        if !self.look_yaw.is_finite() {
            self.look_yaw = 0.0;
            self.look_yaw_vel = 0.0;
        } else {
            self.look_yaw = self.look_yaw.clamp(-MAX_LOOK_YAW, MAX_LOOK_YAW);
        }
        if !self.look_pitch.is_finite() {
            self.look_pitch = 0.0;
            self.look_pitch_vel = 0.0;
        } else {
            self.look_pitch = self.look_pitch.clamp(-MAX_LOOK_PITCH, MAX_LOOK_PITCH);
        }
        if !self.look_yaw_vel.is_finite() {
            self.look_yaw_vel = 0.0;
        }
        if !self.look_pitch_vel.is_finite() {
            self.look_pitch_vel = 0.0;
        }
        if !self.auto_spin_blend.is_finite() {
            self.auto_spin_blend = 1.0;
        } else {
            self.auto_spin_blend = self.auto_spin_blend.clamp(0.0, 1.0);
        }
    }

    fn reset_view(&mut self) {
        self.yaw = DEFAULT_YAW;
        self.pitch = DEFAULT_PITCH;
        self.look_yaw = 0.0;
        self.look_pitch = 0.0;
        self.look_yaw_vel = 0.0;
        self.look_pitch_vel = 0.0;
        self.auto_spin_blend = 0.0;
    }

    fn apply_drag(&mut self, dx: f32, dy: f32) {
        if dx.is_finite() {
            self.yaw = wrap_angle(self.yaw + dx * DRAG_YAW_SENSITIVITY);
        }
        if dy.is_finite() {
            self.pitch = (self.pitch + dy * DRAG_PITCH_SENSITIVITY).clamp(MIN_PITCH, MAX_PITCH);
        }
    }

    fn step_time(&mut self, now: f64) -> f32 {
        if !now.is_finite() {
            return 0.0;
        }
        let dt = match self.last_time {
            Some(prev) if prev.is_finite() && now >= prev => {
                ((now - prev) as f32).clamp(0.0, MAX_FRAME_DT)
            }
            _ => 0.0,
        };
        self.last_time = Some(now);
        dt
    }
}

fn wrap_angle(angle: f32) -> f32 {
    if !angle.is_finite() {
        return 0.0;
    }
    let wrapped = (angle + PI).rem_euclid(TAU) - PI;
    if wrapped.is_finite() { wrapped } else { 0.0 }
}

fn step_damped_spring(
    value: &mut f32,
    velocity: &mut f32,
    target: f32,
    dt: f32,
    omega: f32,
    limit: f32,
) {
    if !dt.is_finite()
        || dt <= 0.0
        || !omega.is_finite()
        || omega <= 0.0
        || !limit.is_finite()
        || limit <= 0.0
    {
        return;
    }
    let x = if value.is_finite() { *value } else { 0.0 };
    let v = if velocity.is_finite() { *velocity } else { 0.0 };
    let tgt = if target.is_finite() {
        target.clamp(-limit, limit)
    } else {
        0.0
    };
    let delta = x - tgt;
    let exp = (-omega * dt).exp();
    let coeff = v + omega * delta;
    let next_x = tgt + (delta + coeff * dt) * exp;
    let next_v = (v - coeff * omega * dt) * exp;
    let clamped = next_x.clamp(-limit, limit);
    *value = if clamped.is_finite() { clamped } else { 0.0 };
    *velocity = if next_v.is_finite() && (clamped - next_x).abs() < 1e-6 {
        next_v
    } else {
        0.0
    };
}

fn compute_scale(rect: Rect) -> f32 {
    // 较 R12 提升约 15% 投影高度（0.80 -> 0.92），同时在任意偏航/俯仰与紧凑 800×520 窗口下保留安全余量。
    let scale_y = (rect.height() * 0.92) / MODEL_HEIGHT_UNITS;
    let scale_x = (rect.width() * 0.86) / MODEL_WIDTH_UNITS;
    scale_y.min(scale_x).max(0.0)
}

// ============================================================================
// 基础 3D 向量与投影几何
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq)]
struct Vec3 {
    x: f32,
    y: f32,
    z: f32,
}

impl Vec3 {
    const fn new(x: f32, y: f32, z: f32) -> Self {
        Self { x, y, z }
    }

    fn add(self, other: Self) -> Self {
        Self::new(self.x + other.x, self.y + other.y, self.z + other.z)
    }

    fn sub(self, other: Self) -> Self {
        Self::new(self.x - other.x, self.y - other.y, self.z - other.z)
    }

    fn scale(self, s: f32) -> Self {
        Self::new(self.x * s, self.y * s, self.z * s)
    }

    fn dot(self, other: Self) -> f32 {
        self.x * other.x + self.y * other.y + self.z * other.z
    }

    fn cross(self, other: Self) -> Self {
        Self::new(
            self.y * other.z - self.z * other.y,
            self.z * other.x - self.x * other.z,
            self.x * other.y - self.y * other.x,
        )
    }

    fn length_sq(self) -> f32 {
        self.dot(self)
    }

    fn normalize(self) -> Self {
        let len = self.length_sq().sqrt();
        if len > 1e-6 && len.is_finite() {
            self.scale(1.0 / len)
        } else {
            Self::new(0.0, 0.0, 1.0)
        }
    }

    fn rotate_x(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x, self.y * c - self.z * s, self.y * s + self.z * c)
    }

    fn rotate_y(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x * c + self.z * s, self.y, -self.x * s + self.z * c)
    }

    fn rotate_z(self, angle: f32) -> Self {
        let (s, c) = angle.sin_cos();
        Self::new(self.x * c - self.y * s, self.x * s + self.y * c, self.z)
    }
}

/// 将模型世界坐标变换到相机空间（先绕 Y 轴偏航，再绕 X 轴俯仰）。
fn world_to_camera(v: Vec3, yaw: f32, pitch: f32) -> Vec3 {
    v.rotate_y(yaw).rotate_x(pitch)
}

/// 将相机空间坐标做温和透视投影到屏幕逻辑像素坐标。
fn project_camera_point(cam: Vec3, center: Pos2, scale: f32) -> Pos2 {
    let denom = (CAM_DIST - cam.z).max(12.0);
    let persp = CAM_DIST / denom;
    pos2(center.x + cam.x * scale * persp, center.y - cam.y * scale * persp)
}

fn camera_distance_sq(cam: Vec3) -> f32 {
    let dz = CAM_DIST - cam.z;
    cam.x * cam.x + cam.y * cam.y + dz * dz
}

// ============================================================================
// 6 关节 Minecraft 标准人型长方体定义与 UV 映射
// ============================================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum BodyPart {
    Head,
    Torso,
    RightArm,
    LeftArm,
    RightLeg,
    LeftLeg,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum FaceDir {
    Front,
    Back,
    Right,
    Left,
    Top,
    Bottom,
}

const ALL_FACES: [FaceDir; 6] = [
    FaceDir::Front,
    FaceDir::Back,
    FaceDir::Right,
    FaceDir::Left,
    FaceDir::Top,
    FaceDir::Bottom,
];

/// 标准 64×64 Minecraft 皮肤图集中的矩形 UV 区域（整数像素坐标）。
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct AtlasRect {
    u: usize,
    v: usize,
    w: usize,
    h: usize,
}

impl AtlasRect {
    const fn new(u: usize, v: usize, w: usize, h: usize) -> Self {
        Self { u, v, w, h }
    }
}

/// 单个关节长方体在自身局部坐标系下的尺寸、关节点、局部旋转、父级躯干旋转与 6 面贴图区域。
#[derive(Clone, Copy, Debug)]
struct CuboidSpec {
    #[allow(dead_code)]
    part: BodyPart,
    pivot: Vec3,
    min_local: Vec3,
    max_local: Vec3,
    rot_x: f32,
    rot_y: f32,
    rot_z: f32,
    parent_rot_x: f32,
    parent_rot_y: f32,
    parent_rot_z: f32,
    faces: [AtlasRect; 6],
}

#[derive(Clone, Copy, Debug)]
struct PoseAngles {
    torso_yaw: f32,
    torso_pitch: f32,
    torso_roll: f32,
    head_yaw: f32,
    head_pitch: f32,
    head_roll: f32,
    right_arm_pitch: f32,
    left_arm_pitch: f32,
    arm_flare: f32,
    leg_stance: f32,
}

impl PoseAngles {
    const fn calm_static() -> Self {
        Self {
            // 含蓄舒展的三七分探险家重心姿态：躯干微转轻倾，头部微回望保持自然目光交流。
            torso_yaw: 0.032,
            torso_pitch: -0.018,
            torso_roll: 0.016,
            head_yaw: -0.105,
            head_pitch: 0.028,
            head_roll: -0.008,
            right_arm_pitch: 0.042,
            left_arm_pitch: -0.048,
            arm_flare: 0.048,
            leg_stance: 0.018,
        }
    }

    fn idle_animated(phase: f32) -> Self {
        let base = Self::calm_static();
        let inhale = 0.5 - 0.5 * phase.cos();
        let sway = (phase * 0.5).sin();
        let sway_lag = (phase * 0.5 - 0.65).sin();
        let arm_lag_r = (phase - 0.45).sin();
        let arm_lag_l = (phase - 0.15).sin();
        Self {
            torso_yaw: base.torso_yaw + 0.024 * sway,
            torso_pitch: base.torso_pitch - 0.016 * inhale,
            torso_roll: base.torso_roll + 0.014 * sway_lag,
            head_yaw: base.head_yaw + 0.036 * (phase * 0.5 + 0.35).sin(),
            head_pitch: base.head_pitch + 0.015 * (phase - 0.30).cos(),
            head_roll: base.head_roll - 0.008 * sway_lag + 0.009 * (phase * 0.5 + 0.80).sin(),
            right_arm_pitch: base.right_arm_pitch + 0.022 * arm_lag_r + 0.014 * sway,
            left_arm_pitch: base.left_arm_pitch - 0.020 * arm_lag_l - 0.014 * sway,
            arm_flare: base.arm_flare + 0.012 * inhale,
            // 站立呼吸时双足始终稳稳踏地，不做悬空摆腿。
            leg_stance: base.leg_stance,
        }
    }

    fn apply_pointer_follow(&mut self, look_yaw: f32, look_pitch: f32, view_yaw: f32) {
        let front_facing = smoothstep(0.0, 0.85, view_yaw.cos());
        let pitch_weight = 0.25 + 0.75 * front_facing;

        // 柔和协同上身转向/倾身与头部视线跟随，并由双臂微幅反向平衡。
        self.torso_yaw += look_yaw * front_facing * 0.32;
        self.torso_pitch += look_pitch * (0.20 + 0.80 * front_facing) * 0.22;
        self.torso_roll -= look_yaw * front_facing * 0.14;

        self.head_yaw += look_yaw * front_facing * 0.78;
        self.head_pitch += look_pitch * pitch_weight * 0.85;
        self.head_roll -= look_yaw * front_facing * 0.07;

        self.right_arm_pitch += look_yaw * front_facing * 0.12;
        self.left_arm_pitch -= look_yaw * front_facing * 0.12;
    }
}

/// 按严格 Minecraft 人型比例构造 6 个关节长方体。
/// 顺序：`[Head, Torso, RightArm, LeftArm, RightLeg, LeftLeg]`。
fn build_humanoid_cuboids(pose: PoseAngles) -> [CuboidSpec; 6] {
    // 躯干以腰际为支点自然侧转与微倾，头部与双肩作为刚体子级紧密随动，杜绝颈肩脱节。
    let torso = CuboidSpec {
        part: BodyPart::Torso,
        pivot: Vec3::new(0.0, -4.02, 0.0),
        min_local: Vec3::new(-4.0, 0.0, -2.0),
        max_local: Vec3::new(4.0, 12.0, 2.0),
        rot_x: pose.torso_pitch,
        rot_y: pose.torso_yaw,
        rot_z: pose.torso_roll,
        parent_rot_x: 0.0,
        parent_rot_y: 0.0,
        parent_rot_z: 0.0,
        faces: [
            AtlasRect::new(20, 20, 8, 12), // Front
            AtlasRect::new(32, 20, 8, 12), // Back
            AtlasRect::new(16, 20, 4, 12), // Right
            AtlasRect::new(28, 20, 4, 12), // Left
            AtlasRect::new(20, 16, 8, 4),  // Top
            AtlasRect::new(28, 16, 8, 4),  // Bottom
        ],
    };

    let neck_pivot = torso.local_to_world(Vec3::new(0.0, 12.04, 0.0));
    let right_shoulder_pivot = torso.local_to_world(Vec3::new(-4.06, 11.6, 0.0));
    let left_shoulder_pivot = torso.local_to_world(Vec3::new(4.06, 11.6, 0.0));

    [
        // 头：8 × 8 × 8（颈部关节点随躯干顶部自然联动）
        CuboidSpec {
            part: BodyPart::Head,
            pivot: neck_pivot,
            min_local: Vec3::new(-4.0, 0.0, -4.0),
            max_local: Vec3::new(4.0, 8.0, 4.0),
            rot_x: pose.head_pitch,
            rot_y: pose.head_yaw,
            rot_z: pose.head_roll,
            parent_rot_x: pose.torso_pitch,
            parent_rot_y: pose.torso_yaw,
            parent_rot_z: pose.torso_roll,
            faces: [
                AtlasRect::new(8, 8, 8, 8),   // Front (+Z)
                AtlasRect::new(24, 8, 8, 8),  // Back (-Z)
                AtlasRect::new(0, 8, 8, 8),   // Right (-X)
                AtlasRect::new(16, 8, 8, 8),  // Left (+X)
                AtlasRect::new(8, 0, 8, 8),   // Top (+Y)
                AtlasRect::new(16, 0, 8, 8),  // Bottom (-Y)
            ],
        },
        // 躯干：8 × 12 × 4
        torso,
        // 右臂（角色右侧 / 观察者左侧，自然放松垂落）：4 × 12 × 4
        CuboidSpec {
            part: BodyPart::RightArm,
            pivot: right_shoulder_pivot,
            min_local: Vec3::new(-4.0, -11.6, -2.0),
            max_local: Vec3::new(0.0, 0.4, 2.0),
            rot_x: pose.right_arm_pitch,
            rot_y: 0.0,
            rot_z: -pose.arm_flare * 0.92,
            parent_rot_x: pose.torso_pitch,
            parent_rot_y: pose.torso_yaw,
            parent_rot_z: pose.torso_roll,
            faces: [
                AtlasRect::new(44, 20, 4, 12), // Front
                AtlasRect::new(52, 20, 4, 12), // Back
                AtlasRect::new(40, 20, 4, 12), // Right (outer)
                AtlasRect::new(48, 20, 4, 12), // Left (inner)
                AtlasRect::new(44, 16, 4, 4),  // Top
                AtlasRect::new(48, 16, 4, 4),  // Bottom
            ],
        },
        // 左臂（角色左侧 / 观察者右侧，采用标准 64×64 独立区域）：4 × 12 × 4
        CuboidSpec {
            part: BodyPart::LeftArm,
            pivot: left_shoulder_pivot,
            min_local: Vec3::new(0.0, -11.6, -2.0),
            max_local: Vec3::new(4.0, 0.4, 2.0),
            rot_x: pose.left_arm_pitch,
            rot_y: 0.0,
            rot_z: pose.arm_flare * 1.06,
            parent_rot_x: pose.torso_pitch,
            parent_rot_y: pose.torso_yaw,
            parent_rot_z: pose.torso_roll,
            faces: [
                AtlasRect::new(36, 52, 4, 12), // Front
                AtlasRect::new(44, 52, 4, 12), // Back
                AtlasRect::new(32, 52, 4, 12), // Right (inner)
                AtlasRect::new(40, 52, 4, 12), // Left (outer)
                AtlasRect::new(36, 48, 4, 4),  // Top
                AtlasRect::new(40, 48, 4, 4),  // Bottom
            ],
        },
        // 右腿（微错步 + 自然微外展脚尖，稳实踏地）：4 × 12 × 4
        CuboidSpec {
            part: BodyPart::RightLeg,
            pivot: Vec3::new(-2.08, -4.05, 0.0),
            min_local: Vec3::new(-2.0, -12.0, -2.0),
            max_local: Vec3::new(2.0, 0.0, 2.0),
            rot_x: -pose.leg_stance,
            rot_y: -0.026,
            rot_z: -0.011,
            parent_rot_x: 0.0,
            parent_rot_y: 0.0,
            parent_rot_z: 0.0,
            faces: [
                AtlasRect::new(4, 20, 4, 12),  // Front
                AtlasRect::new(12, 20, 4, 12), // Back
                AtlasRect::new(0, 20, 4, 12),  // Right (outer)
                AtlasRect::new(8, 20, 4, 12),  // Left (inner)
                AtlasRect::new(4, 16, 4, 4),   // Top
                AtlasRect::new(8, 16, 4, 4),   // Bottom
            ],
        },
        // 左腿（采用标准 64×64 独立区域，柔和自然外展站姿）：4 × 12 × 4
        CuboidSpec {
            part: BodyPart::LeftLeg,
            pivot: Vec3::new(2.08, -4.05, 0.0),
            min_local: Vec3::new(-2.0, -12.0, -2.0),
            max_local: Vec3::new(2.0, 0.0, 2.0),
            rot_x: pose.leg_stance,
            rot_y: 0.044,
            rot_z: 0.011,
            parent_rot_x: 0.0,
            parent_rot_y: 0.0,
            parent_rot_z: 0.0,
            faces: [
                AtlasRect::new(20, 52, 4, 12), // Front
                AtlasRect::new(28, 52, 4, 12), // Back
                AtlasRect::new(16, 52, 4, 12), // Right (inner)
                AtlasRect::new(24, 52, 4, 12), // Left (outer)
                AtlasRect::new(20, 48, 4, 4),  // Top
                AtlasRect::new(24, 48, 4, 4),  // Bottom
            ],
        },
    ]
}

// Minecraft's unwrapped cube UVs in the same face order as ALL_FACES.
fn atlas_box(u:usize,v:usize,w:usize,h:usize,d:usize)->[AtlasRect;6]{
    [AtlasRect::new(u+d,v+d,w,h),AtlasRect::new(u+d+w+d,v+d,w,h),
     AtlasRect::new(u,v+d,d,h),AtlasRect::new(u+d+w,v+d,d,h),
     AtlasRect::new(u+d,v,w,d),AtlasRect::new(u+d+w,v,w,d)]
}
fn build_skin_base_cuboids(pose:PoseAngles,model:SkinModel)->[CuboidSpec;6]{
    let mut base=build_humanoid_cuboids(pose);
    if model==SkinModel::Slim{
        base[2].min_local.x=-3.0;
        base[2].faces=atlas_box(40,16,3,12,4);
        base[3].max_local.x=3.0;
        base[3].faces=atlas_box(32,48,3,12,4);
    }
    base
}
fn with_skin_overlays(base:&[CuboidSpec;6],model:SkinModel)->Vec<CuboidSpec>{
    let mut result=base.to_vec();
    let aw=if model==SkinModel::Slim{3}else{4};
    let regions=[(32,0,8,8,8,0.5),(16,32,8,12,4,0.25),
        (40,32,aw,12,4,0.25),(48,48,aw,12,4,0.25),
        (0,32,4,12,4,0.25),(0,48,4,12,4,0.25)];
    for (part,(u,v,w,h,d,expand)) in base.iter().zip(regions){
        let mut outer=*part;
        let pad=Vec3::new(expand,expand,expand);
        outer.min_local=outer.min_local.sub(pad);
        outer.max_local=outer.max_local.add(pad);
        outer.faces=atlas_box(u,v,w,h,d);
        result.push(outer);
    }
    result
}

impl CuboidSpec {
    fn local_to_world(&self, local: Vec3) -> Vec3 {
        let mut rotated = local
            .rotate_x(self.rot_x)
            .rotate_z(self.rot_z)
            .rotate_y(self.rot_y);
        if self.parent_rot_x != 0.0 || self.parent_rot_y != 0.0 || self.parent_rot_z != 0.0 {
            rotated = rotated
                .rotate_x(self.parent_rot_x)
                .rotate_z(self.parent_rot_z)
                .rotate_y(self.parent_rot_y);
        }
        self.pivot.add(rotated)
    }

    /// 返回指定面在局部空间的 4 个角点：`[top_left, top_right, bottom_right, bottom_left]`（从外部正视）。
    /// 保证 `(v3 - v0) × (v1 - v0)` 始终严格指向长方体外侧。
    fn face_local_corners(&self, dir: FaceDir) -> [Vec3; 4] {
        let (x0, y0, z0) = (self.min_local.x, self.min_local.y, self.min_local.z);
        let (x1, y1, z1) = (self.max_local.x, self.max_local.y, self.max_local.z);
        match dir {
            FaceDir::Front => [
                Vec3::new(x0, y1, z1),
                Vec3::new(x1, y1, z1),
                Vec3::new(x1, y0, z1),
                Vec3::new(x0, y0, z1),
            ],
            FaceDir::Back => [
                Vec3::new(x1, y1, z0),
                Vec3::new(x0, y1, z0),
                Vec3::new(x0, y0, z0),
                Vec3::new(x1, y0, z0),
            ],
            FaceDir::Right => [
                Vec3::new(x0, y1, z0),
                Vec3::new(x0, y1, z1),
                Vec3::new(x0, y0, z1),
                Vec3::new(x0, y0, z0),
            ],
            FaceDir::Left => [
                Vec3::new(x1, y1, z1),
                Vec3::new(x1, y1, z0),
                Vec3::new(x1, y0, z0),
                Vec3::new(x1, y0, z1),
            ],
            FaceDir::Top => [
                Vec3::new(x0, y1, z0),
                Vec3::new(x1, y1, z0),
                Vec3::new(x1, y1, z1),
                Vec3::new(x0, y1, z1),
            ],
            FaceDir::Bottom => [
                Vec3::new(x0, y0, z1),
                Vec3::new(x1, y0, z1),
                Vec3::new(x1, y0, z0),
                Vec3::new(x0, y0, z0),
            ],
        }
    }
}

// ============================================================================
// 背面剔除、方向光照与逐像素四边形深度排序
// ============================================================================

#[derive(Clone, Copy, Debug)]
struct ProjectedQuad {
    #[allow(dead_code)]
    part: BodyPart,
    #[allow(dead_code)]
    face: FaceDir,
    corners: [Pos2; 4],
    uv: Pos2,
    shade: Color32,
    depth_sq: f32,
}

/// 极克制的关节内侧结构环境遮蔽（增强肩腋、颈底与双腿内侧体积感，绝不压暗外露面部）。
fn part_face_ao(part: BodyPart, dir: FaceDir) -> f32 {
    match (part, dir) {
        (BodyPart::Torso, FaceDir::Top) => 0.93,
        (BodyPart::Head, FaceDir::Bottom) => 0.95,
        (BodyPart::RightArm, FaceDir::Left) | (BodyPart::LeftArm, FaceDir::Right) => 0.93,
        (BodyPart::RightLeg, FaceDir::Left) | (BodyPart::LeftLeg, FaceDir::Right) => 0.93,
        (BodyPart::Torso, FaceDir::Right) | (BodyPart::Torso, FaceDir::Left) => 0.96,
        (BodyPart::RightLeg | BodyPart::LeftLeg, FaceDir::Bottom) => 0.92,
        _ => 1.0,
    }
}

/// 依据相机空间外法线计算柔和工作室自然光照：
/// 包裹式主光 + 对侧柔和环境补光 + 连续天顶/地面半球过渡，避免暗面死黑与彩色卡通光晕。
fn face_shade_color(normal_cam: Vec3, part: BodyPart, dir: FaceDir, p: &Palette) -> Color32 {
    let key_light = Vec3::new(-0.42, 0.58, 0.70).normalize();
    let fill_light = Vec3::new(0.72, 0.22, 0.54).normalize();

    let key_wrap = ((normal_cam.dot(key_light) + 0.36) / 1.36).clamp(0.0, 1.0);
    let fill_wrap = ((normal_cam.dot(fill_light) + 0.42) / 1.42).clamp(0.0, 1.0);
    let hemi = (normal_cam.y * 0.5 + 0.5).clamp(0.0, 1.0);

    // 深色模式下于极掠射边缘给予极轻的自然轮廓分离，避免饱和主色卡通光晕。
    let grazing = (1.0 - normal_cam.z.max(0.0)).powf(2.6);
    let soft_rim_lift = if p.is_dark { 0.025 * grazing } else { 0.0 };

    let base = if p.is_dark { 0.66 } else { 0.69 };
    let min_lit = if p.is_dark { 0.70 } else { 0.73 };
    let ao = part_face_ao(part, dir);
    let lit = ((base + 0.23 * key_wrap + 0.075 * fill_wrap + 0.075 * hemi + soft_rim_lift) * ao)
        .clamp(min_lit, 1.0);

    // 温暖中性的自然主光与随主题呼吸的柔和天光补色，忠实保留像素皮肤原色。
    let key_tint = Color32::from_rgb(0xff, 0xfd, 0xf9);
    let env_sky = if p.is_dark { p.celestial } else { p.sky_mid };
    let env_mix = (0.04 + 0.08 * (1.0 - key_wrap) + if p.is_dark { 0.03 * grazing } else { 0.0 })
        .clamp(0.0, 0.15);
    let tint = theme::blend(key_tint, env_sky, env_mix);

    let r = ((tint.r() as f32) * lit).round().clamp(0.0, 255.0) as u8;
    let g = ((tint.g() as f32) * lit).round().clamp(0.0, 255.0) as u8;
    let b = ((tint.b() as f32) * lit).round().clamp(0.0, 255.0) as u8;
    Color32::from_rgb(r, g, b)
}

fn is_face_visible(cam_corners: &[Vec3; 4], screen_corners: &[Pos2; 4]) -> Option<Vec3> {
    let e_u = cam_corners[1].sub(cam_corners[0]);
    let e_v = cam_corners[3].sub(cam_corners[0]);
    let normal = e_v.cross(e_u).normalize();
    let center = cam_corners[0]
        .add(cam_corners[1])
        .add(cam_corners[2])
        .add(cam_corners[3])
        .scale(0.25);
    let to_camera = Vec3::new(0.0, 0.0, CAM_DIST).sub(center);
    if normal.dot(to_camera) <= 0.0 {
        return None;
    }

    // 同步核对屏幕 2D 绕向，剔除透视退化细缝面。
    let s0 = screen_corners[0];
    let s1 = screen_corners[1];
    let s3 = screen_corners[3];
    let cross_2d = (s1.x - s0.x) * (s3.y - s0.y) - (s1.y - s0.y) * (s3.x - s0.x);
    if !cross_2d.is_finite() || cross_2d <= 1e-4 {
        return None;
    }
    Some(normal)
}

/// 投影 6 个关节长方体的全部可见面，按像素单元切分并共享精确顶点避免接缝，
/// 最后按相机距离降序（由远及近）排序输出。
#[cfg_attr(not(test), allow(dead_code))]
fn build_projected_quads(
    atlas_rgba: &[u8],
    pose: PoseAngles,
    yaw: f32,
    pitch: f32,
    center: Pos2,
    scale: f32,
    p: &Palette,
) -> Vec<ProjectedQuad> {
    let cuboids = build_humanoid_cuboids(pose);
    build_projected_quads_for_cuboids(atlas_rgba, &cuboids, yaw, pitch, center, scale, p)
}

fn build_projected_quads_for_cuboids(
    atlas_rgba: &[u8],
    cuboids: &[CuboidSpec],
    yaw: f32,
    pitch: f32,
    center: Pos2,
    scale: f32,
    p: &Palette,
) -> Vec<ProjectedQuad> {
    let mut quads = Vec::with_capacity(832);
    let mut grid_cam: Vec<Vec3> = Vec::with_capacity(13 * 9);
    let mut grid_scr: Vec<Pos2> = Vec::with_capacity(13 * 9);

    for cuboid in cuboids {
        for (face_idx, &dir) in ALL_FACES.iter().enumerate() {
            let local = cuboid.face_local_corners(dir);
            let cam = [
                world_to_camera(cuboid.local_to_world(local[0]), yaw, pitch),
                world_to_camera(cuboid.local_to_world(local[1]), yaw, pitch),
                world_to_camera(cuboid.local_to_world(local[2]), yaw, pitch),
                world_to_camera(cuboid.local_to_world(local[3]), yaw, pitch),
            ];
            let scr = [
                project_camera_point(cam[0], center, scale),
                project_camera_point(cam[1], center, scale),
                project_camera_point(cam[2], center, scale),
                project_camera_point(cam[3], center, scale),
            ];
            let Some(normal) = is_face_visible(&cam, &scr) else {
                continue;
            };

            let shade = face_shade_color(normal, cuboid.part, dir, p);
            let region = cuboid.faces[face_idx];
            let cols = region.w;
            let rows = region.h;
            let du = cam[1].sub(cam[0]).scale(1.0 / cols as f32);
            let dv = cam[3].sub(cam[0]).scale(1.0 / rows as f32);

            // 预计算该面的 (rows+1) × (cols+1) 规则投影格点，相邻像素共享位级一致端点，杜绝裂纹与 T 型接缝。
            let stride = cols + 1;
            grid_cam.clear();
            grid_scr.clear();
            for r in 0..=rows {
                let row_origin = cam[0].add(dv.scale(r as f32));
                for c in 0..=cols {
                    let pt_cam = row_origin.add(du.scale(c as f32));
                    let pt_scr = project_camera_point(pt_cam, center, scale);
                    grid_cam.push(pt_cam);
                    grid_scr.push(pt_scr);
                }
            }

            for r in 0..rows {
                let ty = region.v + r;
                let v_center = (ty as f32 + 0.5) / ATLAS_SIZE as f32;
                for c in 0..cols {
                    let tx = region.u + c;
                    let alpha_idx = (ty * ATLAS_SIZE + tx) * 4 + 3;
                    if atlas_rgba.get(alpha_idx).copied().unwrap_or(0) == 0 {
                        continue;
                    }
                    let u_center = (tx as f32 + 0.5) / ATLAS_SIZE as f32;

                    let i00 = r * stride + c;
                    let i10 = i00 + 1;
                    let i01 = i00 + stride;
                    let i11 = i01 + 1;

                    let c00 = grid_scr[i00];
                    let c10 = grid_scr[i10];
                    let c11 = grid_scr[i11];
                    let c01 = grid_scr[i01];
                    if !(c00.x.is_finite()
                        && c00.y.is_finite()
                        && c10.x.is_finite()
                        && c10.y.is_finite()
                        && c11.x.is_finite()
                        && c11.y.is_finite()
                        && c01.x.is_finite()
                        && c01.y.is_finite())
                    {
                        continue;
                    }

                    let q_center_cam = grid_cam[i00]
                        .add(grid_cam[i10])
                        .add(grid_cam[i11])
                        .add(grid_cam[i01])
                        .scale(0.25);
                    let depth_sq = camera_distance_sq(q_center_cam);
                    if !depth_sq.is_finite() {
                        continue;
                    }

                    quads.push(ProjectedQuad {
                        part: cuboid.part,
                        face: dir,
                        corners: [c00, c10, c11, c01],
                        uv: pos2(u_center, v_center),
                        shade,
                        depth_sq,
                    });
                }
            }
        }
    }

    // 画家算法：距离相机更远（depth_sq 更大）的先绘制，更近的后绘制覆盖在前。
    quads.sort_unstable_by(|a, b| b.depth_sq.total_cmp(&a.depth_sq));
    quads
}

/// 将排序后的投影像素四边形装配为单个绑定 64×64 皮肤纹理的原生 `egui::Mesh`。
fn build_skin_mesh(
    texture: &TextureHandle,
    quads: &[ProjectedQuad],
    bounds: Rect,
) -> Option<Mesh> {
    if quads.is_empty() {
        return None;
    }
    let mut mesh = Mesh::default();
    mesh.texture_id = texture.id();
    mesh.vertices.reserve(quads.len() * 4);
    mesh.indices.reserve(quads.len() * 6);

    for q in quads {
        // 严格防溢出：确保所有顶点均有限并落在分配矩形内。
        let clamp_pt = |pt: Pos2| {
            pos2(
                pt.x.clamp(bounds.left(), bounds.right()),
                pt.y.clamp(bounds.top(), bounds.bottom()),
            )
        };
        let p0 = clamp_pt(q.corners[0]);
        let p1 = clamp_pt(q.corners[1]);
        let p2 = clamp_pt(q.corners[2]);
        let p3 = clamp_pt(q.corners[3]);

        let base = mesh.vertices.len() as u32;
        for pt in [p0, p1, p2, p3] {
            mesh.vertices.push(Vertex {
                pos: pt,
                uv: q.uv,
                color: q.shade,
            });
        }
        mesh.add_triangle(base, base + 1, base + 2);
        mesh.add_triangle(base, base + 2, base + 3);
    }

    (!mesh.indices.is_empty()).then_some(mesh)
}

// ============================================================================
// 柔和弥散环境冷调光晕 + 真实 3D 地面环境影与贴合鞋底的透视接触影
// ============================================================================

fn premul_rgba(rgb: Color32, alpha: f32) -> Color32 {
    let a = alpha.clamp(0.0, 1.0);
    Color32::from_rgba_premultiplied(
        (rgb.r() as f32 * a).round() as u8,
        (rgb.g() as f32 * a).round() as u8,
        (rgb.b() as f32 * a).round() as u8,
        (255.0 * a).round() as u8,
    )
}

fn environmental_halo_tint(p: &Palette) -> (Color32, f32) {
    if p.is_dark {
        // 克制冷调环境天光，柔和呼应当前主题色板，绝不产生刺眼霓虹或漂浮亮球。
        let cool_base = Color32::from_rgb(0x8a, 0xb6, 0xea);
        let theme_hint = theme::blend(p.celestial, p.accent, 0.42);
        let rgb = theme::blend(cool_base, theme_hint, 0.30);
        (rgb, 0.125)
    } else {
        // 浅色面板上的轻柔冷雾环境漫射，自然烘托角色剪影而不发灰发脏。
        let cool_base = Color32::from_rgb(0x6e, 0xa2, 0xdc);
        let theme_hint = theme::blend(p.nebula, p.accent, 0.25);
        let rgb = theme::blend(cool_base, theme_hint, 0.22);
        (rgb, 0.115)
    }
}

/// 构建单一平滑径向衰减的柔和环境漫射光晕（纯原生 `egui::Mesh`，无同心圆或硬边环带）。
fn build_environmental_halo_mesh(
    bounds: Rect,
    center: Pos2,
    scale: f32,
    p: &Palette,
) -> Option<Mesh> {
    if !bounds.is_positive()
        || !center.x.is_finite()
        || !center.y.is_finite()
        || !scale.is_finite()
        || scale <= 0.05
    {
        return None;
    }

    let (halo_rgb, peak_alpha) = environmental_halo_tint(p);
    if peak_alpha <= 0.002 {
        return None;
    }

    // 光晕中心位于角色上胸/躯干背后，与脚底真实 3D 接触影自然衔接，不产生漂浮感。
    let halo_center = pos2(
        center.x.clamp(bounds.left(), bounds.right()),
        (center.y - scale * 0.65).clamp(bounds.top(), bounds.bottom()),
    );
    let max_rx = ((halo_center.x - bounds.left())
        .min(bounds.right() - halo_center.x)
        - 1.5)
        .max(0.0);
    let max_ry = ((halo_center.y - bounds.top())
        .min(bounds.bottom() - halo_center.y)
        - 1.5)
        .max(0.0);
    let rx = (scale * 13.8).min(max_rx);
    let ry = (scale * 17.4).min(max_ry);
    if !rx.is_finite() || !ry.is_finite() || rx < 2.0 || ry < 2.0 {
        return None;
    }

    // 单一 C² 光滑径向衰减曲线 (1 - t²)^2.4，中心与外缘导数均为 0，杜绝马赫带与同心环。
    const RADIAL_STOPS: [f32; 8] = [0.14, 0.28, 0.42, 0.56, 0.70, 0.82, 0.91, 1.0];
    const SEGMENTS: usize = 28;

    let mut mesh = Mesh::default();
    mesh.vertices.reserve(1 + RADIAL_STOPS.len() * SEGMENTS);
    mesh.indices
        .reserve((SEGMENTS + (RADIAL_STOPS.len() - 1) * SEGMENTS * 2) * 3);
    mesh.colored_vertex(halo_center, premul_rgba(halo_rgb, peak_alpha));

    for &t in &RADIAL_STOPS {
        let falloff = if t >= 1.0 {
            0.0
        } else {
            (1.0 - t * t).max(0.0).powf(2.4)
        };
        let ring_color = if falloff <= 0.0 {
            Color32::TRANSPARENT
        } else {
            premul_rgba(halo_rgb, peak_alpha * falloff)
        };
        let r_x = rx * t;
        let r_y = ry * t;
        for i in 0..SEGMENTS {
            let ang = TAU * (i as f32 / SEGMENTS as f32);
            let (sa, ca) = ang.sin_cos();
            let pt = pos2(
                (halo_center.x + ca * r_x).clamp(bounds.left(), bounds.right()),
                (halo_center.y + sa * r_y).clamp(bounds.top(), bounds.bottom()),
            );
            mesh.colored_vertex(pt, ring_color);
        }
    }

    let seg_u32 = SEGMENTS as u32;
    for i in 0..seg_u32 {
        let next = (i + 1) % seg_u32;
        mesh.add_triangle(0, 1 + i, 1 + next);
    }
    for r in 1..RADIAL_STOPS.len() {
        let prev_base = 1 + ((r - 1) as u32) * seg_u32;
        let curr_base = 1 + (r as u32) * seg_u32;
        for i in 0..seg_u32 {
            let next = (i + 1) % seg_u32;
            mesh.add_triangle(prev_base + i, curr_base + i, curr_base + next);
            mesh.add_triangle(prev_base + i, curr_base + next, prev_base + next);
        }
    }

    (!mesh.indices.is_empty()).then_some(mesh)
}

fn smoothstep(edge0: f32, edge1: f32, x: f32) -> f32 {
    let span = edge1 - edge0;
    if !span.is_finite() || span.abs() <= 1e-6 {
        return if x >= edge1 { 1.0 } else { 0.0 };
    }
    let t = ((x - edge0) / span).clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

/// 相机相对地面平面 `y = ground_y` 的俯视可见度（仰视穿入地面以下时平滑淡出，避免底部倒影漂浮）。
fn ground_plane_visibility(ground_y: f32, pitch: f32) -> f32 {
    let sin_elev = pitch.sin() - ground_y / CAM_DIST;
    smoothstep(0.02, 0.18, sin_elev)
}

fn floor_shadow_rgb(p: &Palette) -> Color32 {
    if p.is_dark {
        theme::blend(Color32::from_rgb(0x02, 0x05, 0x0b), p.bg, 0.12)
    } else {
        theme::blend(p.text, p.surface, 0.06)
    }
}

fn key_cast_dir_world(yaw: f32) -> Vec3 {
    // 相机空间主光来自左前上 (-0.42, +0.58, +0.70)，对应地面柔影微偏右后方，反旋转 -yaw 对齐世界地面。
    Vec3::new(0.46, 0.0, -0.58).normalize().rotate_y(-yaw)
}

fn superellipse_unit(ca: f32, sa: f32, power: f32) -> (f32, f32) {
    let exp = 2.0 / power.max(2.0);
    let ux = ca.signum() * ca.abs().powf(exp);
    let vy = sa.signum() * sa.abs().powf(exp);
    (ux, vy)
}

fn project_floor_point(
    world_pt: Vec3,
    yaw: f32,
    pitch: f32,
    center: Pos2,
    scale: f32,
    bounds: Rect,
) -> Option<Pos2> {
    let cam = world_to_camera(world_pt, yaw, pitch);
    let pt = project_camera_point(cam, center, scale);
    if pt.x.is_finite() && pt.y.is_finite() {
        Some(pos2(
            pt.x.clamp(bounds.left(), bounds.right()),
            pt.y.clamp(bounds.top(), bounds.bottom()),
        ))
    } else {
        None
    }
}

struct FootSoleFootprint {
    origin: Vec3,
    u_axis: Vec3,
    v_axis: Vec3,
    avg_lift: f32,
}

/// 从左右腿真实 3D 底面四角投影提取地面高度 `ground_y` 与双足精确足底朝向基底。
fn collect_foot_footprints(cuboids: &[CuboidSpec; 6]) -> (f32, Vec3, [FootSoleFootprint; 2]) {
    let mut leg_corners = [[Vec3::new(0.0, -16.05, 0.0); 4]; 2];
    let mut leg_idx = 0usize;
    let mut ground_y = f32::INFINITY;

    for cuboid in cuboids {
        if matches!(cuboid.part, BodyPart::RightLeg | BodyPart::LeftLeg) && leg_idx < 2 {
            let local = cuboid.face_local_corners(FaceDir::Bottom);
            for (i, &c) in local.iter().enumerate() {
                let w = cuboid.local_to_world(c);
                leg_corners[leg_idx][i] = w;
                if w.y.is_finite() && w.y < ground_y {
                    ground_y = w.y;
                }
            }
            leg_idx += 1;
        }
    }
    if !ground_y.is_finite() {
        ground_y = -16.05;
    }

    let make_footprint = |corners: [Vec3; 4]| -> FootSoleFootprint {
        let p0 = Vec3::new(corners[0].x, ground_y, corners[0].z);
        let p1 = Vec3::new(corners[1].x, ground_y, corners[1].z);
        let p2 = Vec3::new(corners[2].x, ground_y, corners[2].z);
        let p3 = Vec3::new(corners[3].x, ground_y, corners[3].z);
        let origin = p0.add(p1).add(p2).add(p3).scale(0.25);
        let u_axis = p1.sub(p0).add(p2.sub(p3)).scale(0.25);
        let v_axis = p0.sub(p3).add(p1.sub(p2)).scale(0.25);
        let avg_y = (corners[0].y + corners[1].y + corners[2].y + corners[3].y) * 0.25;
        let avg_lift = (avg_y - ground_y).max(0.0);
        FootSoleFootprint {
            origin,
            u_axis,
            v_axis,
            avg_lift,
        }
    };

    let right_foot = make_footprint(leg_corners[0]);
    let left_foot = make_footprint(leg_corners[1]);
    let feet_mid = right_foot.origin.add(left_foot.origin).scale(0.5);
    (ground_y, feet_mid, [right_foot, left_foot])
}

struct FloorShadowRing {
    scale_u: f32,
    scale_v: f32,
    power: f32,
    world_offset: Vec3,
    color: Color32,
}

#[allow(clippy::too_many_arguments)]
fn build_floor_shadow_rings_mesh(
    bounds: Rect,
    center: Pos2,
    scale: f32,
    yaw: f32,
    pitch: f32,
    origin: Vec3,
    u_axis: Vec3,
    v_axis: Vec3,
    center_color: Color32,
    rings: &[FloorShadowRing],
    segments: usize,
) -> Option<Mesh> {
    if !bounds.is_positive()
        || !scale.is_finite()
        || scale <= 0.05
        || rings.is_empty()
        || segments < 8
    {
        return None;
    }
    if u_axis.length_sq() < 1e-6 || v_axis.length_sq() < 1e-6 {
        return None;
    }

    let origin_scr = project_floor_point(origin, yaw, pitch, center, scale, bounds)?;
    let mut mesh = Mesh::default();
    mesh.vertices.reserve(1 + rings.len() * segments);
    mesh.indices
        .reserve((segments + rings.len().saturating_sub(1) * segments * 2) * 3);
    mesh.colored_vertex(origin_scr, center_color);

    for ring in rings {
        let ring_origin = origin.add(ring.world_offset);
        for i in 0..segments {
            let ang = TAU * (i as f32 / segments as f32);
            let (sa, ca) = ang.sin_cos();
            let (ux, vy) = superellipse_unit(ca, sa, ring.power);
            let world_pt = ring_origin
                .add(u_axis.scale(ux * ring.scale_u))
                .add(v_axis.scale(vy * ring.scale_v));
            let scr_pt = project_floor_point(world_pt, yaw, pitch, center, scale, bounds)?;
            mesh.colored_vertex(scr_pt, ring.color);
        }
    }

    let seg_u32 = segments as u32;
    for i in 0..seg_u32 {
        let next = (i + 1) % seg_u32;
        mesh.add_triangle(0, 1 + i, 1 + next);
    }
    for r in 1..rings.len() {
        let prev_base = 1 + ((r - 1) as u32) * seg_u32;
        let curr_base = 1 + (r as u32) * seg_u32;
        for i in 0..seg_u32 {
            let next = (i + 1) % seg_u32;
            mesh.add_triangle(prev_base + i, curr_base + i, curr_base + next);
            mesh.add_triangle(prev_base + i, curr_base + next, prev_base + next);
        }
    }

    (!mesh.indices.is_empty()).then_some(mesh)
}

#[allow(clippy::too_many_arguments)]
fn build_ground_shadow_mesh(
    rect: Rect,
    center: Pos2,
    scale: f32,
    yaw: f32,
    pitch: f32,
    feet_mid: Vec3,
    floor_fade: f32,
    p: &Palette,
) -> Option<Mesh> {
    let shadow_rgb = floor_shadow_rgb(p);
    let peak = (if p.is_dark { 0.17 } else { 0.085 }) * floor_fade;
    if peak <= 0.002 {
        return None;
    }

    let cast_dir = key_cast_dir_world(yaw);
    let origin = feet_mid.add(cast_dir.scale(0.55));
    let rings = [
        FloorShadowRing {
            scale_u: 3.6,
            scale_v: 2.4,
            power: 2.2,
            world_offset: cast_dir.scale(0.20),
            color: premul_rgba(shadow_rgb, peak * 0.62),
        },
        FloorShadowRing {
            scale_u: 5.8,
            scale_v: 4.0,
            power: 2.0,
            world_offset: cast_dir.scale(0.50),
            color: premul_rgba(shadow_rgb, peak * 0.22),
        },
        FloorShadowRing {
            scale_u: 8.0,
            scale_v: 5.6,
            power: 2.0,
            world_offset: cast_dir.scale(0.85),
            color: Color32::TRANSPARENT,
        },
    ];
    build_floor_shadow_rings_mesh(
        rect,
        center,
        scale,
        yaw,
        pitch,
        origin,
        Vec3::new(1.0, 0.0, 0.0),
        Vec3::new(0.0, 0.0, 1.0),
        premul_rgba(shadow_rgb, peak),
        &rings,
        24,
    )
}

#[allow(clippy::too_many_arguments)]
fn build_foot_contact_shadow_mesh(
    rect: Rect,
    center: Pos2,
    scale: f32,
    yaw: f32,
    pitch: f32,
    foot: &FootSoleFootprint,
    floor_fade: f32,
    p: &Palette,
) -> Option<Mesh> {
    let shadow_rgb = floor_shadow_rgb(p);
    let contact_tightness = (1.0 / (1.0 + foot.avg_lift * 0.45)).clamp(0.45, 1.0);
    let peak = (if p.is_dark { 0.44 } else { 0.22 }) * floor_fade * contact_tightness;
    if peak <= 0.002 {
        return None;
    }

    let cast_dir = key_cast_dir_world(yaw);
    let rings = [
        // 内核紧贴 4×4 鞋底方正圆角轮廓，封住鞋底与地面的接触缝隙。
        FloorShadowRing {
            scale_u: 0.98,
            scale_v: 0.98,
            power: 3.8,
            world_offset: Vec3::new(0.0, 0.0, 0.0),
            color: premul_rgba(shadow_rgb, peak * 0.88),
        },
        // 紧邻鞋底边缘的柔和环境遮蔽折影，微向背光侧延展。
        FloorShadowRing {
            scale_u: 1.26,
            scale_v: 1.26,
            power: 3.0,
            world_offset: cast_dir.scale(0.22),
            color: premul_rgba(shadow_rgb, peak * 0.34),
        },
        // 外圈羽化过渡至透明，自然融入地面柔影。
        FloorShadowRing {
            scale_u: 1.78,
            scale_v: 1.78,
            power: 2.2,
            world_offset: cast_dir.scale(0.56),
            color: Color32::TRANSPARENT,
        },
    ];
    build_floor_shadow_rings_mesh(
        rect,
        center,
        scale,
        yaw,
        pitch,
        foot.origin,
        foot.u_axis,
        foot.v_axis,
        premul_rgba(shadow_rgb, peak),
        &rings,
        24,
    )
}

// ============================================================================
// 每 Context + 账号标识纹理缓存（有界容量，多上下文完全隔离）
// ============================================================================

#[derive(Clone)]
struct CachedAtlas {
    seed_hash: u64,
    rgba: Arc<[u8]>,
    texture: TextureHandle,
}

#[derive(Clone, Default)]
struct AtlasCache {
    entries: Vec<CachedAtlas>,
}

fn get_or_create_atlas(ctx: &egui::Context, seed_hash: u64, player_seed: &str) -> CachedAtlas {
    get_or_create_atlas_data(ctx,seed_hash,||generate_explorer_skin_atlas(player_seed))
}
fn get_or_create_atlas_data(ctx:&egui::Context,seed_hash:u64,make:impl FnOnce()->Vec<u8>)->CachedAtlas {
    let cache_id = Id::new(ATLAS_CACHE_KEY);
    if let Some(hit) = ctx.memory(|m| {
        m.data
            .get_temp::<AtlasCache>(cache_id)
            .and_then(|c| c.entries.into_iter().find(|e| e.seed_hash == seed_hash))
    }) {
        return hit;
    }

    let rgba_vec = make();
    let color_image = ColorImage::from_rgba_unmultiplied([ATLAS_SIZE, ATLAS_SIZE], &rgba_vec);
    let tex_name = format!("startrail-skin-atlas-{seed_hash:016x}");
    let texture = ctx.load_texture(
        tex_name,
        ImageData::Color(Arc::new(color_image)),
        TextureOptions::NEAREST,
    );
    let entry = CachedAtlas {
        seed_hash,
        rgba: Arc::from(rgba_vec.into_boxed_slice()),
        texture,
    };

    ctx.memory_mut(|m| {
        let mut cache = m.data.get_temp::<AtlasCache>(cache_id).unwrap_or_default();
        cache.entries.retain(|e| e.seed_hash != seed_hash);
        if cache.entries.len() >= MAX_CACHED_ATLASES {
            cache.entries.remove(0);
        }
        cache.entries.push(entry.clone());
        m.data.insert_temp(cache_id, cache);
    });

    entry
}

// ============================================================================
// 原创「星轨探险家」64×64 像素皮肤图集生成器（零外部资源、确定性种子变化）
// ============================================================================

fn fnv1a_64(input: &str) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    for &b in input.as_bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x0000_0100_0000_01b3);
    }
    h
}

#[derive(Clone, Copy)]
struct ExplorerPalette {
    // 围巾、星徽与护腕点缀（按 player_seed 变化）
    accent_hi: [u8; 3],
    accent: [u8; 3],
    accent_lo: [u8; 3],
    eye_iris: [u8; 3],
    // 头发层次
    hair_hi: [u8; 3],
    hair: [u8; 3],
    hair_lo: [u8; 3],
    // 皮肤层次
    skin_hi: [u8; 3],
    skin: [u8; 3],
    skin_lo: [u8; 3],
    cheek: [u8; 3],
    mouth: [u8; 3],
    // 探险外套、内搭、腰带、长裤、长靴与背包
    coat_hi: [u8; 3],
    coat: [u8; 3],
    coat_lo: [u8; 3],
    shirt_hi: [u8; 3],
    shirt: [u8; 3],
    star_glow: [u8; 3],
    leather_hi: [u8; 3],
    leather: [u8; 3],
    leather_lo: [u8; 3],
    brass: [u8; 3],
    pants_hi: [u8; 3],
    pants: [u8; 3],
    pants_lo: [u8; 3],
    boot_sole: [u8; 3],
}

fn explorer_palette_for_seed(player_seed: &str) -> ExplorerPalette {
    let hash = fnv1a_64(player_seed);
    let accent_idx = (hash % 8) as usize;
    let hair_idx = ((hash >> 8) % 4) as usize;

    // 8 套精心调制的星轨探险家围巾/眼眸点缀色板
    let (accent_hi, accent, accent_lo, eye_iris, coat_hi, coat, coat_lo) = match accent_idx {
        0 => (
            // 星港钴蓝
            [0x8e, 0xc2, 0xff], [0x58, 0x96, 0xeb], [0x33, 0x62, 0xb0],
            [0x3a, 0x7a, 0xd4], [0x47, 0x58, 0x76], [0x34, 0x42, 0x5c], [0x24, 0x2f, 0x45],
        ),
        1 => (
            // 青森极光青
            [0x7d, 0xeb, 0xd8], [0x39, 0xc6, 0xb0], [0x1f, 0x82, 0x74],
            [0x24, 0x99, 0x89], [0x3f, 0x59, 0x61], [0x2e, 0x44, 0x4c], [0x20, 0x31, 0x38],
        ),
        2 => (
            // 琥珀地平线
            [0xfb, 0xc6, 0x7c], [0xec, 0x9a, 0x42], [0xb0, 0x62, 0x1e],
            [0xc8, 0x76, 0x26], [0x54, 0x4b, 0x48], [0x3f, 0x37, 0x35], [0x2c, 0x26, 0x25],
        ),
        3 => (
            // 暮紫星云
            [0xc9, 0xad, 0xff], [0x9f, 0x78, 0xf2], [0x68, 0x46, 0xb8],
            [0x7f, 0x57, 0xd6], [0x4b, 0x46, 0x69], [0x38, 0x34, 0x52], [0x27, 0x24, 0x3d],
        ),
        4 => (
            // 珊瑚彗星
            [0xfc, 0xa2, 0xb0], [0xe6, 0x67, 0x7c], [0xa8, 0x3a, 0x4e],
            [0xc9, 0x4e, 0x64], [0x46, 0x50, 0x6b], [0x33, 0x3c, 0x54], [0x23, 0x2a, 0x3d],
        ),
        5 => (
            // 松翠林影
            [0x86, 0xe8, 0xa8], [0x44, 0xc7, 0x78], [0x26, 0x85, 0x4d],
            [0x2f, 0x9e, 0x5e], [0x43, 0x57, 0x59], [0x31, 0x43, 0x46], [0x22, 0x30, 0x33],
        ),
        6 => (
            // 冰川晴空
            [0x8d, 0xdf, 0xfc], [0x4c, 0xbe, 0xeb], [0x28, 0x7f, 0xad],
            [0x2f, 0x96, 0xc7], [0x44, 0x56, 0x6e], [0x32, 0x42, 0x57], [0x23, 0x2f, 0x40],
        ),
        _ => (
            // 暮霞玫金
            [0xf7, 0xb5, 0xc9], [0xde, 0x7c, 0x9e], [0x9e, 0x48, 0x68],
            [0xb8, 0x5c, 0x7f], [0x4c, 0x4a, 0x66], [0x38, 0x37, 0x4f], [0x27, 0x26, 0x3a],
        ),
    };

    let (hair_hi, hair, hair_lo) = match hair_idx {
        0 => ([0x73, 0x4f, 0x3b], [0x54, 0x37, 0x28], [0x3b, 0x25, 0x1b]), // 暖栗棕
        1 => ([0x59, 0x4a, 0x44], [0x3f, 0x34, 0x30], [0x2b, 0x23, 0x21]), // 深焙褐
        2 => ([0x8a, 0x5c, 0x3e], [0x69, 0x42, 0x2b], [0x4a, 0x2d, 0x1d]), // 暖橡木
        _ => ([0x4c, 0x53, 0x66], [0x35, 0x3b, 0x4a], [0x23, 0x28, 0x34]), // 星夜蓝灰
    };

    ExplorerPalette {
        accent_hi,
        accent,
        accent_lo,
        eye_iris,
        hair_hi,
        hair,
        hair_lo,
        skin_hi: [0xf4, 0xd4, 0xb6],
        skin: [0xe6, 0xbd, 0x9a],
        skin_lo: [0xc9, 0x9a, 0x76],
        cheek: [0xe2, 0xa4, 0x92],
        mouth: [0xb4, 0x7c, 0x64],
        coat_hi,
        coat,
        coat_lo,
        shirt_hi: [0xe9, 0xee, 0xf6],
        shirt: [0xcf, 0xd8, 0xe6],
        star_glow: [0xf6, 0xf9, 0xff],
        leather_hi: [0x88, 0x61, 0x45],
        leather: [0x68, 0x48, 0x32],
        leather_lo: [0x48, 0x31, 0x22],
        brass: [0xe8, 0xc3, 0x6c],
        pants_hi: [0x55, 0x63, 0x7c],
        pants: [0x41, 0x4d, 0x63],
        pants_lo: [0x2f, 0x38, 0x4a],
        boot_sole: [0x2a, 0x21, 0x1c],
    }
}

struct AtlasCanvas {
    rgba: Vec<u8>,
}

impl AtlasCanvas {
    fn new() -> Self {
        Self {
            rgba: vec![0u8; ATLAS_SIZE * ATLAS_SIZE * 4],
        }
    }

    fn set(&mut self, x: usize, y: usize, rgb: [u8; 3]) {
        if x < ATLAS_SIZE && y < ATLAS_SIZE {
            let i = (y * ATLAS_SIZE + x) * 4;
            self.rgba[i] = rgb[0];
            self.rgba[i + 1] = rgb[1];
            self.rgba[i + 2] = rgb[2];
            self.rgba[i + 3] = 255;
        }
    }

    fn fill(&mut self, x: usize, y: usize, w: usize, h: usize, rgb: [u8; 3]) {
        for dy in 0..h {
            for dx in 0..w {
                self.set(x + dx, y + dy, rgb);
            }
        }
    }
}

/// 生成标准 64×64 Minecraft 兼容「星轨探险家」原创像素皮肤（返回 `64 * 64 * 4` RGBA 字节）。
fn generate_explorer_skin_atlas(player_seed: &str) -> Vec<u8> {
    let pal = explorer_palette_for_seed(player_seed);
    let mut c = AtlasCanvas::new();

    paint_head_atlas(&mut c, &pal);
    paint_torso_atlas(&mut c, &pal);
    paint_arm_atlas(&mut c, &pal, 40, 16, false); // Right Arm
    paint_arm_atlas(&mut c, &pal, 32, 48, true);  // Left Arm (带腕部星轨罗盘)
    paint_leg_atlas(&mut c, &pal, 0, 16, false);  // Right Leg
    paint_leg_atlas(&mut c, &pal, 16, 48, true);  // Left Leg

    c.rgba
}

fn paint_head_atlas(c: &mut AtlasCanvas, p: &ExplorerPalette) {
    // 1) 顶部头发 (8, 0) 8×8：自然分层发丝与柔和顶光
    c.fill(8, 0, 8, 8, p.hair);
    for x in 8..16 {
        c.set(x, 0, p.hair_lo);
        c.set(x, 7, p.hair_lo);
    }
    for &(dx, dy) in &[
        (1, 1), (2, 1), (4, 1), (5, 2), (2, 3), (3, 3), (5, 4), (1, 5), (4, 5), (2, 6), (5, 6),
    ] {
        c.set(8 + dx, dy, p.hair_hi);
    }
    for &(dx, dy) in &[(0, 2), (7, 2), (3, 4), (6, 5), (0, 6), (7, 6)] {
        c.set(8 + dx, dy, p.hair_lo);
    }

    // 2) 底面下颌 (16, 0) 8×8
    c.fill(16, 0, 8, 8, p.skin_lo);
    c.fill(17, 1, 6, 5, p.skin);

    // 3) 正面脸庞 (8, 8) 8×8：自然刘海 + 环绕式星轨探险额带 + 传神像素双眸 + 温和微笑
    c.fill(8, 8, 8, 8, p.skin);
    // Row 0: 顶部刘海
    for dx in 0..8 {
        c.set(8 + dx, 8, if dx % 3 == 1 { p.hair_hi } else { p.hair });
    }
    // Row 1: 360° 连续环绕的探险额带与中央星辉饰扣
    c.set(8, 9, p.accent_lo);
    c.set(9, 9, p.accent);
    c.set(10, 9, p.accent);
    c.set(11, 9, p.star_glow);
    c.set(12, 9, p.accent_hi);
    c.set(13, 9, p.accent);
    c.set(14, 9, p.accent);
    c.set(15, 9, p.accent_lo);
    // Row 2: 鬓角与额头高光
    c.set(8, 10, p.hair);
    c.set(9, 10, p.hair_lo);
    c.set(10, 10, p.skin_hi);
    c.set(11, 10, p.skin_hi);
    c.set(12, 10, p.skin);
    c.set(13, 10, p.skin);
    c.set(14, 10, p.skin_lo);
    c.set(15, 10, p.hair);
    // Row 3: 经典 Minecraft 风格像素眼睛
    c.set(8, 11, p.hair_lo);
    c.set(9, 11, [0xf7, 0xf9, 0xfc]);  // 左眼眼白
    c.set(10, 11, p.eye_iris);          // 左眼虹膜
    c.set(11, 11, p.skin_hi);           // 鼻梁高光
    c.set(12, 11, p.skin);
    c.set(13, 11, p.eye_iris);          // 右眼虹膜
    c.set(14, 11, [0xf7, 0xf9, 0xfc]);  // 右眼眼白
    c.set(15, 11, p.hair_lo);
    // Row 4: 脸颊微红与鼻尖
    c.set(8, 12, p.skin_lo);
    c.set(9, 12, p.cheek);
    c.set(10, 12, p.skin);
    c.set(11, 12, p.skin_hi);
    c.set(12, 12, p.skin_hi);
    c.set(13, 12, p.skin);
    c.set(14, 12, p.cheek);
    c.set(15, 12, p.skin_lo);
    // Row 5: 友善克制像素嘴角
    c.set(8, 13, p.skin_lo);
    c.set(11, 13, p.mouth);
    c.set(12, 13, p.mouth);
    c.set(15, 13, p.skin_lo);
    // Row 6-7: 下颌轮廓阴影
    c.set(8, 14, p.skin_lo);
    c.set(15, 14, p.skin_lo);
    for dx in 0..8 {
        c.set(8 + dx, 15, if dx == 0 || dx == 7 { p.skin_lo } else { p.skin });
    }
    c.set(11, 15, p.skin_lo);
    c.set(12, 15, p.skin_lo);

    // 4) 右侧面 (0, 8) 8×8：col 7 接正面左缘，col 0 接背面右缘
    c.fill(0, 8, 8, 8, p.skin);
    c.fill(0, 8, 8, 3, p.hair);
    c.fill(0, 11, 4, 3, p.hair);
    c.fill(0, 14, 3, 1, p.hair_lo);
    for dx in 0..8 {
        c.set(dx, 9, p.accent_lo);
    }
    c.set(6, 9, p.brass); // 侧边护目带黄铜扣
    c.set(2, 8, p.hair_hi);
    c.set(5, 8, p.hair_hi);
    c.set(1, 12, p.hair_lo);
    c.set(4, 12, p.skin_lo); // 耳部轮廓
    c.set(5, 12, p.skin_hi);
    for dx in 0..8 {
        c.set(dx, 15, p.skin_lo);
    }

    // 5) 左侧面 (16, 8) 8×8：col 0 接正面右缘，col 7 接背面左缘
    c.fill(16, 8, 8, 8, p.skin);
    c.fill(16, 8, 8, 3, p.hair);
    c.fill(20, 11, 4, 3, p.hair);
    c.fill(21, 14, 3, 1, p.hair_lo);
    for dx in 0..8 {
        c.set(16 + dx, 9, p.accent_lo);
    }
    c.set(17, 9, p.brass); // 侧边护目带黄铜扣
    c.set(18, 8, p.hair_hi);
    c.set(21, 8, p.hair_hi);
    c.set(22, 12, p.hair_lo);
    c.set(18, 12, p.skin_hi); // 耳部轮廓
    c.set(19, 12, p.skin_lo);
    for dx in 0..8 {
        c.set(16 + dx, 15, p.skin_lo);
    }

    // 6) 背面头发 (24, 8) 8×8
    c.fill(24, 8, 8, 6, p.hair);
    c.fill(24, 14, 8, 2, p.skin_lo);
    for dx in 0..8 {
        c.set(24 + dx, 9, p.accent_lo);
    }
    c.set(27, 9, p.brass);
    c.set(28, 9, p.brass);
    for &(dx, dy) in &[(1, 0), (3, 0), (6, 0), (2, 2), (5, 2), (1, 4), (4, 4), (6, 3)] {
        c.set(24 + dx, 8 + dy, p.hair_hi);
    }
    for dx in 0..8 {
        if dx % 2 == 0 {
            c.set(24 + dx, 13, p.hair_lo);
        }
    }
    c.set(24, 14, p.hair_lo);
    c.set(31, 14, p.hair_lo);
}

fn paint_torso_atlas(c: &mut AtlasCanvas, p: &ExplorerPalette) {
    // 顶面 (20, 16) 8×4 与底面 (28, 16) 8×4
    c.fill(20, 16, 8, 4, p.coat_hi);
    c.fill(22, 17, 4, 2, p.accent);
    c.fill(28, 16, 8, 4, p.coat_lo);

    // 正面 (20, 20) 8×12：主题色探险围巾 + 星轨外套 + 胸前四芒星徽 + 皮带黄铜扣
    c.fill(20, 20, 8, 12, p.coat);
    // 左右边缘衣褶阴影
    for dy in 2..12 {
        c.set(20, 20 + dy, p.coat_lo);
        c.set(27, 20 + dy, p.coat_lo);
    }
    // 浅色内搭中轴
    c.fill(23, 22, 2, 7, p.shirt);
    c.set(23, 22, p.shirt_hi);
    c.set(24, 22, p.shirt_hi);
    // 外套翻领高光
    for dy in 2..9 {
        c.set(22, 20 + dy, p.coat_hi);
        c.set(25, 20 + dy, p.coat_hi);
    }
    // 顶部星轨围巾（行 0-1）及垂落围巾尾（行 2-3）
    for dx in 0..8 {
        c.set(20 + dx, 20, p.accent_hi);
        c.set(20 + dx, 21, p.accent);
    }
    c.set(20, 21, p.accent_lo);
    c.set(27, 21, p.accent_lo);
    c.set(21, 22, p.accent);
    c.set(21, 23, p.accent_lo);
    // 胸口原创星轨四芒星徽（完整菱形四芒星）
    c.set(25, 23, p.star_glow);
    c.set(24, 24, p.star_glow);
    c.set(25, 24, p.accent_hi);
    c.set(26, 24, p.star_glow);
    c.set(25, 25, p.star_glow);
    // 第 9 行：探险皮带 + 中央黄铜扣
    for dx in 0..8 {
        c.set(20 + dx, 29, p.leather);
    }
    c.set(20, 29, p.leather_lo);
    c.set(27, 29, p.leather_lo);
    c.set(23, 29, p.brass);
    c.set(24, 29, p.brass);
    // 第 10-11 行：外套下摆与高光边
    for dx in 0..8 {
        c.set(20 + dx, 30, if dx == 3 || dx == 4 { p.coat_lo } else { p.coat_hi });
        c.set(20 + dx, 31, p.coat_lo);
    }
    c.set(21, 31, p.accent_lo);
    c.set(26, 31, p.accent_lo);

    // 背面 (32, 20) 8×12：围巾肩折 + 精致星图探险背包 + 星晶扣
    c.fill(32, 20, 8, 12, p.coat);
    for dx in 0..8 {
        c.set(32 + dx, 20, p.accent);
        c.set(32 + dx, 21, p.accent_lo);
    }
    // 背包主体（6×7，位于行 2..9，列 1..7）
    c.fill(33, 22, 6, 7, p.leather);
    for dx in 0..6 {
        c.set(33 + dx, 22, p.leather_hi);
        c.set(33 + dx, 28, p.leather_lo);
    }
    for dy in 0..7 {
        c.set(33, 22 + dy, p.leather_lo);
        c.set(38, 22 + dy, p.leather_lo);
    }
    // 背包上盖折痕与星轨发光水晶扣
    for dx in 1..5 {
        c.set(33 + dx, 24, p.leather_lo);
    }
    c.set(35, 24, p.brass);
    c.set(36, 24, p.brass);
    c.set(35, 25, p.accent_hi);
    c.set(36, 25, p.accent);
    c.set(35, 26, p.star_glow);
    // 背面腰带与衣摆
    for dx in 0..8 {
        c.set(32 + dx, 29, p.leather_lo);
        c.set(32 + dx, 31, p.coat_lo);
    }

    // 躯干左右两侧 (16, 20) 4×12 与 (28, 20) 4×12
    for base_u in [16usize, 28usize] {
        c.fill(base_u, 20, 4, 12, p.coat);
        for dx in 0..4 {
            c.set(base_u + dx, 20, p.accent);
            c.set(base_u + dx, 21, p.accent_lo);
            c.set(base_u + dx, 29, p.leather);
            c.set(base_u + dx, 31, p.coat_lo);
        }
        for dy in 2..9 {
            c.set(base_u, 20 + dy, p.coat_lo);
            c.set(base_u + 3, 20 + dy, p.coat_lo);
        }
    }
}

fn paint_arm_atlas(
    c: &mut AtlasCanvas,
    p: &ExplorerPalette,
    base_u: usize,
    base_v: usize,
    is_left_arm: bool,
) {
    // 顶面肩头 (base_u+4, base_v) 4×4，底面手心 (base_u+8, base_v) 4×4
    c.fill(base_u + 4, base_v, 4, 4, p.coat_hi);
    c.fill(base_u + 8, base_v, 4, 4, p.skin_lo);

    // 四个竖面：Right(0), Front(4), Left(8), Back(12)，各 4×12
    for face_offset in [0usize, 4, 8, 12] {
        let u = base_u + face_offset;
        let v = base_v + 4;
        // 肩章与长袖（行 0..8）
        c.fill(u, v, 4, 8, p.coat);
        for dx in 0..4 {
            c.set(u + dx, v, p.coat_hi);
            c.set(u + dx, v + 2, p.accent);      // 肩袖星轨饰条
            c.set(u + dx, v + 5, p.coat_lo);     // 肘部褶皱
            c.set(u + dx, v + 7, p.leather);     // 皮革护腕
        }
        // 外侧袖口边缘高光
        c.set(u, v + 1, p.coat_lo);
        c.set(u + 3, v + 1, p.coat_hi);
        // 腕部点缀（左臂外/正面嵌一枚微缩黄铜星盘）
        if is_left_arm && (face_offset == 4 || face_offset == 8) {
            c.set(u + 1, v + 7, p.brass);
            c.set(u + 2, v + 7, p.accent_hi);
        } else {
            c.set(u + 1, v + 7, p.leather_hi);
        }
        // 行 8：半指手套袖口
        for dx in 0..4 {
            c.set(u + dx, v + 8, p.leather_lo);
        }
        // 行 9..12：温暖像素手部
        c.fill(u, v + 9, 4, 3, p.skin);
        c.set(u, v + 9, p.skin_lo);
        c.set(u + 3, v + 9, p.skin_hi);
        for dx in 0..4 {
            c.set(u + dx, v + 11, p.skin_lo);
        }
    }
}

fn paint_leg_atlas(
    c: &mut AtlasCanvas,
    p: &ExplorerPalette,
    base_u: usize,
    base_v: usize,
    is_left_leg: bool,
) {
    // 顶面腰际 (base_u+4, base_v) 4×4，底面靴底 (base_u+8, base_v) 4×4
    c.fill(base_u + 4, base_v, 4, 4, p.pants_lo);
    c.fill(base_u + 8, base_v, 4, 4, p.boot_sole);

    // 四个竖面：Right(0), Front(4), Left(8), Back(12)，各 4×12
    for face_offset in [0usize, 4, 8, 12] {
        let u = base_u + face_offset;
        let v = base_v + 4;
        // 探险长裤（行 0..8）
        c.fill(u, v, 4, 8, p.pants);
        for dy in 0..8 {
            c.set(u, v + dy, p.pants_lo);
            c.set(u + 3, v + dy, if dy % 2 == 0 { p.pants_hi } else { p.pants });
        }
        // 膝部护垫细节（正面）
        if face_offset == 4 {
            c.set(u + 1, v + 4, p.pants_hi);
            c.set(u + 2, v + 4, p.pants_hi);
            c.set(u + 1, v + 5, p.pants_lo);
            c.set(u + 2, v + 5, p.pants_lo);
        }
        // 外侧腿袋微饰
        let outer_side = if is_left_leg { 8 } else { 0 };
        if face_offset == outer_side {
            c.set(u + 1, v + 2, p.leather);
            c.set(u + 2, v + 2, p.leather);
            c.set(u + 1, v + 3, p.leather_lo);
            c.set(u + 2, v + 3, p.leather_lo);
        }
        // 行 8：靴口折边（带细微主题点缀）
        for dx in 0..4 {
            c.set(u + dx, v + 8, p.leather_hi);
        }
        if face_offset == 4 {
            c.set(u + 1, v + 8, p.accent);
            c.set(u + 2, v + 8, p.accent);
        }
        // 行 9..11：系带探险皮靴
        c.fill(u, v + 9, 4, 2, p.leather);
        c.set(u, v + 9, p.leather_lo);
        c.set(u + 3, v + 10, p.leather_lo);
        if face_offset == 4 {
            c.set(u + 1, v + 9, p.brass);
            c.set(u + 2, v + 10, p.leather_hi);
        }
        // 行 11：厚实深色靴底
        for dx in 0..4 {
            c.set(u + dx, v + 11, p.boot_sole);
        }
    }
}

// ============================================================================
// 单元测试
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme;
    use egui::{Context, Event, Modifiers, PointerButton, RawInput};
    use startrail_core::model::{AppearancePreset, AppearanceSettings, ThemeMode};

    fn run_preview_frame(
        ctx: &Context,
        preview: &mut SkinPreview,
        p: &Palette,
        size: [f32; 2],
        height: f32,
        reduced_motion: bool,
        seed: &str,
        time: f64,
        events: Vec<Event>,
    ) -> (egui::FullOutput, usize) {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(size[0], size[1]));
        let input = RawInput {
            screen_rect: Some(screen),
            focused: true,
            time: Some(time),
            max_texture_side: Some(4096),
            events,
            ..Default::default()
        };
        let mut out = ctx.run_ui(input, |ui| {
            let mut child = ui.new_child(
                egui::UiBuilder::new()
                    .max_rect(screen)
                    .layout(egui::Layout::top_down(egui::Align::LEFT)),
            );
            preview.draw(&mut child, p, height, reduced_motion, seed);
        });
        let mut atlas_uploads = 0usize;
        for (_id, deltas) in &out.textures_delta.set {
            for d in deltas {
                let ImageData::Color(img) = &d.image;
                if img.resolution() == [ATLAS_SIZE, ATLAS_SIZE] {
                    atlas_uploads += 1;
                }
            }
        }
        out.textures_delta.clear();
        (out, atlas_uploads)
    }

    #[test]
    fn custom_slim_and_overlay_geometry_stay_in_skin_atlas() {
        let base=build_skin_base_cuboids(PoseAngles::calm_static(),SkinModel::Slim);
        assert_eq!(base[2].max_local.x-base[2].min_local.x,3.0);
        assert_eq!(base[3].max_local.x-base[3].min_local.x,3.0);
        let parts=with_skin_overlays(&base,SkinModel::Slim);
        assert_eq!(parts.len(),12);
        for part in &parts { for face in part.faces {
            assert!(face.u+face.w<=64 && face.v+face.h<=64 && face.w>0 && face.h>0);
        }}
        assert_eq!(parts[6].faces[0],AtlasRect::new(40,8,8,8));
        assert_eq!(parts[8].faces[0],AtlasRect::new(44,36,3,12));
        assert!(parts[6].max_local.x>base[0].max_local.x);
        let ctx=egui::Context::default();let p=theme::for_mode(ThemeMode::Light);
        let custom=OfflineSkin::from_rgba(SkinModel::Slim,&vec![180;OfflineSkin::PIXELS]).unwrap();
        let mut preview=SkinPreview::default();
        let mut out=ctx.run_ui(egui::RawInput{screen_rect:Some(Rect::from_min_size(Pos2::ZERO,vec2(260.0,210.0))),..Default::default()},|ui|{
            preview.draw_with_skin(ui,&p,200.0,true,"offline-test",Some(&custom));
        });
        out.textures_delta.clear();
        let meshes=ctx.tessellate(out.shapes,out.pixels_per_point);
        assert!(meshes.iter().any(|p|matches!(&p.primitive,egui::epaint::Primitive::Mesh(m) if m.is_valid()&&m.indices.len()>1000)));
    }

    #[test]
    fn humanoid_has_six_articulated_cuboids_with_minecraft_proportions() {
        let cuboids = build_humanoid_cuboids(PoseAngles::calm_static());
        assert_eq!(cuboids.len(), 6);

        let dims = |c: &CuboidSpec| {
            let d = c.max_local.sub(c.min_local);
            (d.x.round() as i32, d.y.round() as i32, d.z.round() as i32)
        };
        assert_eq!(cuboids[0].part, BodyPart::Head);
        assert_eq!(dims(&cuboids[0]), (8, 8, 8));
        assert_eq!(cuboids[1].part, BodyPart::Torso);
        assert_eq!(dims(&cuboids[1]), (8, 12, 4));
        assert_eq!(cuboids[2].part, BodyPart::RightArm);
        assert_eq!(dims(&cuboids[2]), (4, 12, 4));
        assert_eq!(cuboids[3].part, BodyPart::LeftArm);
        assert_eq!(dims(&cuboids[3]), (4, 12, 4));
        assert_eq!(cuboids[4].part, BodyPart::RightLeg);
        assert_eq!(dims(&cuboids[4]), (4, 12, 4));
        assert_eq!(cuboids[5].part, BodyPart::LeftLeg);
        assert_eq!(dims(&cuboids[5]), (4, 12, 4));

        // 核验每个面的外法线严格朝外。
        for c in &cuboids {
            let center = c.min_local.add(c.max_local).scale(0.5);
            for &dir in &ALL_FACES {
                let corners = c.face_local_corners(dir);
                let face_center = corners[0]
                    .add(corners[1])
                    .add(corners[2])
                    .add(corners[3])
                    .scale(0.25);
                let normal = corners[3]
                    .sub(corners[0])
                    .cross(corners[1].sub(corners[0]));
                assert!(
                    normal.dot(face_center.sub(center)) > 0.0,
                    "{:?} {:?} 法线未朝向长方体外侧",
                    c.part,
                    dir
                );
            }
        }
    }

    #[test]
    fn projection_geometry_and_backface_culling_match_camera_orientation() {
        let p = theme::for_mode(ThemeMode::Dark);
        let atlas = generate_explorer_skin_atlas("StarTrailExplorer");
        let center = pos2(140.0, 100.0);
        let scale = 4.0;

        // 正视 (yaw = 0, pitch = 0)：正面可见、背面剔除；头在躯干上、躯干在腿上；左右臂分列两侧。
        let front_quads = build_projected_quads(&atlas, PoseAngles::calm_static(), 0.0, 0.0, center, scale, &p);
        assert!(front_quads.iter().any(|q| q.part == BodyPart::Head && q.face == FaceDir::Front));
        assert!(!front_quads.iter().any(|q| q.part == BodyPart::Torso && q.face == FaceDir::Back));

        let avg_y = |part: BodyPart| -> f32 {
            let ys: Vec<f32> = front_quads
                .iter()
                .filter(|q| q.part == part)
                .map(|q| (q.corners[0].y + q.corners[2].y) * 0.5)
                .collect();
            assert!(!ys.is_empty());
            ys.iter().sum::<f32>() / ys.len() as f32
        };
        let avg_x = |quads: &[ProjectedQuad], part: BodyPart| -> f32 {
            let xs: Vec<f32> = quads
                .iter()
                .filter(|q| q.part == part)
                .map(|q| (q.corners[0].x + q.corners[2].x) * 0.5)
                .collect();
            assert!(!xs.is_empty());
            xs.iter().sum::<f32>() / xs.len() as f32
        };
        assert!(avg_y(BodyPart::Head) < avg_y(BodyPart::Torso));
        assert!(avg_y(BodyPart::Torso) < avg_y(BodyPart::RightLeg));
        assert!(avg_x(&front_quads, BodyPart::RightArm) < center.x);
        assert!(avg_x(&front_quads, BodyPart::LeftArm) > center.x);

        // 转身 180° (yaw = PI)：背面可见、正面剔除，且左右臂在屏幕左右互换。
        let back_quads = build_projected_quads(&atlas, PoseAngles::calm_static(), PI, 0.0, center, scale, &p);
        assert!(back_quads.iter().any(|q| q.part == BodyPart::Torso && q.face == FaceDir::Back));
        assert!(!back_quads.iter().any(|q| q.part == BodyPart::Torso && q.face == FaceDir::Front));
        assert!(avg_x(&back_quads, BodyPart::RightArm) > center.x);
        assert!(avg_x(&back_quads, BodyPart::LeftArm) < center.x);

        // 俯视与仰视切换顶面/底面可见性。
        let top_quads = build_projected_quads(&atlas, PoseAngles::calm_static(), 0.0, 0.55, center, scale, &p);
        assert!(top_quads.iter().any(|q| q.part == BodyPart::Head && q.face == FaceDir::Top));
        assert!(!top_quads.iter().any(|q| q.part == BodyPart::Head && q.face == FaceDir::Bottom));

        let bot_quads = build_projected_quads(&atlas, PoseAngles::calm_static(), 0.0, -0.55, center, scale, &p);
        assert!(bot_quads.iter().any(|q| q.part == BodyPart::Head && q.face == FaceDir::Bottom));
        assert!(!bot_quads.iter().any(|q| q.part == BodyPart::Head && q.face == FaceDir::Top));

        // 透视近大远小校验：同一横向偏移，更靠近相机的点在屏幕偏移更大。
        let near_pt = project_camera_point(Vec3::new(4.0, 0.0, 4.0), center, scale);
        let far_pt = project_camera_point(Vec3::new(4.0, 0.0, -4.0), center, scale);
        assert!(near_pt.x - center.x > far_pt.x - center.x);
    }

    #[test]
    fn depth_ordering_draws_back_to_front_for_all_angles() {
        let p = theme::for_mode(ThemeMode::Dark);
        let atlas = generate_explorer_skin_atlas("DepthCheck");
        let center = pos2(140.0, 100.0);
        let scale = 4.0;

        for (yaw, pitch) in [
            (0.0, 0.0),
            (0.6, 0.25),
            (-0.7, -0.3),
            (std::f32::consts::FRAC_PI_2, 0.1),
            (-std::f32::consts::FRAC_PI_2, 0.1),
            (PI, 0.2),
        ] {
            let quads = build_projected_quads(&atlas, PoseAngles::idle_animated(0.8), yaw, pitch, center, scale, &p);
            assert!(!quads.is_empty());
            for pair in quads.windows(2) {
                assert!(
                    pair[0].depth_sq >= pair[1].depth_sq,
                    "深度排序必须由远及近 (yaw={yaw}, pitch={pitch}): {} < {}",
                    pair[0].depth_sq,
                    pair[1].depth_sq
                );
            }
        }

        // 正右侧视 (yaw = +PI/2)：右臂最靠近相机，应在躯干之后绘制；左臂最远，应最先绘制。
        let right_side = build_projected_quads(
            &atlas,
            PoseAngles::calm_static(),
            std::f32::consts::FRAC_PI_2,
            0.0,
            center,
            scale,
            &p,
        );
        let mean_idx = |part: BodyPart| -> f32 {
            let idxs: Vec<usize> = right_side
                .iter()
                .enumerate()
                .filter_map(|(i, q)| (q.part == part).then_some(i))
                .collect();
            assert!(!idxs.is_empty());
            idxs.iter().sum::<usize>() as f32 / idxs.len() as f32
        };
        assert!(mean_idx(BodyPart::LeftArm) < mean_idx(BodyPart::Torso));
        assert!(mean_idx(BodyPart::Torso) < mean_idx(BodyPart::RightArm));
    }

    #[test]
    fn r12_contact_shadow_tracks_real_sole_plane_and_fades_below_floor() {
        for pose in [PoseAngles::calm_static(), PoseAngles::idle_animated(1.3), PoseAngles::idle_animated(3.4)] {
            let cuboids=build_humanoid_cuboids(pose);
            let (ground, midpoint, feet)=collect_foot_footprints(&cuboids);
            let expected=cuboids.iter().filter(|c| matches!(c.part,BodyPart::RightLeg|BodyPart::LeftLeg))
                .flat_map(|c| c.face_local_corners(FaceDir::Bottom).into_iter().map(|v| c.local_to_world(v).y))
                .fold(f32::INFINITY,f32::min);
            assert!((ground-expected).abs()<0.0001);
            assert!((midpoint.y-ground).abs()<0.0001);
            for foot in &feet {
                assert!((foot.origin.y-ground).abs()<0.0001);
                assert!(foot.avg_lift>=0.0);
                assert!((foot.u_axis.length_sq()-4.0).abs()<0.10);
                assert!((foot.v_axis.length_sq()-4.0).abs()<0.10);
                assert!(foot.u_axis.dot(foot.v_axis).abs()<0.10);
            }
            assert!(ground_plane_visibility(ground,0.4)>0.99);
            assert!(ground_plane_visibility(ground,-0.6)<0.01);
        }
    }

    #[test]
    fn pointer_follow_is_gentle_and_disabled_by_reduce_motion() {
        let p = theme::for_mode(ThemeMode::Light);
        let ctx = Context::default();
        let mut preview = SkinPreview::default();
        let size = [260.0, 180.0];
        let _ = run_preview_frame(&ctx,&mut preview,&p,size,180.0,false,"R12",0.0,vec![]);
        for idx in 1..=4 {
            let _ = run_preview_frame(&ctx,&mut preview,&p,size,180.0,false,"R12",idx as f64*0.05,vec![Event::PointerMoved(pos2(215.0,60.0))]);
        }
        assert!(preview.look_yaw > 0.04 && preview.look_yaw <= 0.20);
        assert!(preview.look_pitch < 0.0 && preview.look_pitch >= -0.14);
        let yaw = preview.look_yaw;
        for idx in 5..=7 {
            let _ = run_preview_frame(&ctx,&mut preview,&p,size,180.0,false,"R12",idx as f64*0.05,vec![Event::PointerGone]);
        }
        assert!(preview.look_yaw.abs() < yaw);
        let _ = run_preview_frame(&ctx,&mut preview,&p,size,180.0,true,"R12",0.45,vec![Event::PointerMoved(pos2(215.0,60.0))]);
        assert_eq!(preview.look_yaw,0.0);
        assert_eq!(preview.look_pitch,0.0);
    }

    #[test]
    fn yaw_pitch_clamping_reduced_motion_and_manual_drag_work() {
        let p = theme::for_mode(ThemeMode::Dark);
        let ctx = Context::default();
        let mut preview = SkinPreview::default();

        // 1) 正常动效模式：时间推进时缓慢自转，大时间跨度被钳制在 MAX_FRAME_DT 内。
        let initial_yaw = preview.yaw;
        let _ = run_preview_frame(&ctx, &mut preview, &p, [260.0, 180.0], 180.0, false, "Alex", 0.0, vec![]);
        let _ = run_preview_frame(&ctx, &mut preview, &p, [260.0, 180.0], 180.0, false, "Alex", 0.05, vec![]);
        let after_step = preview.yaw;
        assert!(after_step > initial_yaw, "开启正常动效时应缓慢自转");
        let _ = run_preview_frame(&ctx, &mut preview, &p, [260.0, 180.0], 180.0, false, "Alex", 100.0, vec![]);
        let jump_delta = (preview.yaw - after_step).abs();
        assert!(
            jump_delta <= MAX_FRAME_DT * AUTO_ROTATE_RAD_PER_SEC + 1e-4,
            "单帧时间差应被合理钳制，避免跳变: {jump_delta}"
        );

        // 2) 减少动效模式：时间推进时绝不自转，也不推进摆动相位。
        let frozen_yaw = preview.yaw;
        let frozen_phase = preview.pose_phase;
        let _ = run_preview_frame(&ctx, &mut preview, &p, [260.0, 180.0], 180.0, true, "Alex", 101.0, vec![]);
        let _ = run_preview_frame(&ctx, &mut preview, &p, [260.0, 180.0], 180.0, true, "Alex", 105.0, vec![]);
        assert_eq!(preview.yaw, frozen_yaw);
        assert_eq!(preview.pose_phase, frozen_phase);

        // 3) 即使在减少动效模式下，鼠标拖拽依然实时旋转 yaw/pitch 且严格钳制俯仰角。
        let start = pos2(130.0, 90.0);
        let mid = pos2(160.0, 105.0);
        let dragged = pos2(190.0, 120.0);
        let _ = run_preview_frame(
            &ctx,
            &mut preview,
            &p,
            [260.0, 180.0],
            180.0,
            true,
            "Alex",
            105.05,
            vec![Event::PointerMoved(start)],
        );
        let _ = run_preview_frame(
            &ctx,
            &mut preview,
            &p,
            [260.0, 180.0],
            180.0,
            true,
            "Alex",
            105.10,
            vec![
                Event::PointerMoved(start),
                Event::PointerButton {
                    pos: start,
                    button: PointerButton::Primary,
                    pressed: true,
                    modifiers: Modifiers::NONE,
                },
            ],
        );
        let _ = run_preview_frame(
            &ctx,
            &mut preview,
            &p,
            [260.0, 180.0],
            180.0,
            true,
            "Alex",
            105.14,
            vec![Event::PointerMoved(mid)],
        );
        let _ = run_preview_frame(
            &ctx,
            &mut preview,
            &p,
            [260.0, 180.0],
            180.0,
            true,
            "Alex",
            105.18,
            vec![Event::PointerMoved(dragged)],
        );
        let _ = run_preview_frame(
            &ctx,
            &mut preview,
            &p,
            [260.0, 180.0],
            180.0,
            true,
            "Alex",
            105.22,
            vec![Event::PointerButton {
                pos: dragged,
                button: PointerButton::Primary,
                pressed: false,
                modifiers: Modifiers::NONE,
            }],
        );
        assert!(
            (preview.yaw - frozen_yaw).abs() > 0.3,
            "减少动效模式下拖拽仍应旋转 yaw"
        );
        assert!(preview.pitch > DEFAULT_PITCH);

        // 重置视角恢复默认姿态。
        preview.reset_view();
        assert_eq!(preview.yaw, DEFAULT_YAW);
        assert_eq!(preview.pitch, DEFAULT_PITCH);

        // 极端拖拽钳制与非有限恢复。
        preview.apply_drag(10_000.0, 10_000.0);
        assert!((preview.pitch - MAX_PITCH).abs() < 1e-6);
        assert!(preview.yaw.is_finite() && preview.yaw >= -PI && preview.yaw <= PI);
        preview.apply_drag(-10_000.0, -10_000.0);
        assert!((preview.pitch - MIN_PITCH).abs() < 1e-6);
        preview.yaw = f32::NAN;
        preview.pitch = f32::INFINITY;
        preview.sanitize_angles();
        assert_eq!(preview.yaw, DEFAULT_YAW);
        assert_eq!(preview.pitch, DEFAULT_PITCH);
    }

    #[test]
    fn pixel_atlas_is_64x64_deterministic_opaque_on_all_faces_and_seed_varied() {
        let a1 = generate_explorer_skin_atlas("PlayerAlpha");
        let a2 = generate_explorer_skin_atlas("PlayerAlpha");
        let empty = generate_explorer_skin_atlas("");
        assert_eq!(a1.len(), ATLAS_SIZE * ATLAS_SIZE * 4);
        assert_eq!(a1, a2, "相同 player_seed 必须稳定生成完全一致的图集");
        assert_eq!(empty.len(), ATLAS_SIZE * ATLAS_SIZE * 4);

        // 所有 6 个长方体的全部 36 个 UV 区域必须落在 64×64 内、完全不透明且具有像素细节而非纯色块。
        let cuboids = build_humanoid_cuboids(PoseAngles::calm_static());
        let mut unique_colors = std::collections::BTreeSet::new();
        for c in &cuboids {
            for r in &c.faces {
                assert!(r.u + r.w <= ATLAS_SIZE && r.v + r.h <= ATLAS_SIZE);
                for dy in 0..r.h {
                    for dx in 0..r.w {
                        let idx = ((r.v + dy) * ATLAS_SIZE + (r.u + dx)) * 4;
                        assert_eq!(a1[idx + 3], 255, "皮肤有效 UV 区域必须不透明");
                        unique_colors.insert((a1[idx], a1[idx + 1], a1[idx + 2]));
                    }
                }
            }
        }
        assert!(unique_colors.len() >= 18, "图集应具备丰富像素艺术色彩层次，实际仅 {}", unique_colors.len());

        // 不同玩家种子应产生稳定的点缀变化。
        let distinct: std::collections::BTreeSet<Vec<u8>> = [
            "Steve", "Alex", "StarTrail", "Aomori", "Amber", "Twilight", "Explorer01", "Explorer99",
        ]
        .into_iter()
        .map(generate_explorer_skin_atlas)
        .collect();
        assert!(distinct.len() >= 4, "不同种子应呈现多种探险家点缀配色");
    }

    #[test]
    fn native_egui_shapes_are_finite_clipped_textured_cached_and_multi_context_safe() {
        let mut preview = SkinPreview::default();
        let ctx_a = Context::default();
        let ctx_b = Context::default();

        // 1) 同 Context 同 seed 仅上传一次 64×64 纹理；切换 seed 后缓存新纹理，切回复用。
        let p_dark = theme::for_mode(ThemeMode::Dark);
        let (out1, up1) = run_preview_frame(&ctx_a, &mut preview, &p_dark, [260.0, 176.0], 176.0, true, "SeedOne", 0.0, vec![]);
        assert_eq!(up1, 1, "首次绘制应上传 1 张 64×64 皮肤图集");
        let (out2, up2) = run_preview_frame(&ctx_a, &mut preview, &p_dark, [260.0, 176.0], 176.0, true, "SeedOne", 0.1, vec![]);
        assert_eq!(up2, 0, "同 Context 同账号应复用已缓存纹理");
        let (_out3, up3) = run_preview_frame(&ctx_a, &mut preview, &p_dark, [260.0, 176.0], 176.0, true, "SeedTwo", 0.2, vec![]);
        assert_eq!(up3, 1, "切换不同账号应生成并缓存新纹理");
        let (_out4, up4) = run_preview_frame(&ctx_a, &mut preview, &p_dark, [260.0, 176.0], 176.0, true, "SeedOne", 0.3, vec![]);
        assert_eq!(up4, 0, "切回已缓存账号应直接命中缓存");

        // 2) 同一 SkinPreview 实例切换至第二个 egui::Context 时，必须在新上下文独立上传并有效绘制。
        let (out_b, up_b) = run_preview_frame(&ctx_b, &mut preview, &p_dark, [260.0, 176.0], 176.0, true, "SeedOne", 0.0, vec![]);
        assert_eq!(up_b, 1, "新 egui::Context 必须拥有独立纹理上传");

        // 3) 校验真实 tessellation 输出：包含绑定对应 Context 皮肤纹理的合法 Mesh，全部顶点与 UV 有限且严格在矩形内。
        let tex_a = get_or_create_atlas(&ctx_a, fnv1a_64("SeedOne"), "SeedOne").texture.id();
        let tex_b = get_or_create_atlas(&ctx_b, fnv1a_64("SeedOne"), "SeedOne").texture.id();
        for (ctx, out, expected_tex, label) in [
            (&ctx_a, out1, tex_a, "ctx_a-1"),
            (&ctx_a, out2, tex_a, "ctx_a-2"),
            (&ctx_b, out_b, tex_b, "ctx_b"),
        ] {
            let bounds = Rect::from_min_size(Pos2::ZERO, vec2(260.0, 176.0));
            let prims = ctx.tessellate(out.shapes, out.pixels_per_point);
            let mut textured_tris = 0usize;
            for cp in prims {
                if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
                    assert!(mesh.is_valid(), "{label}: 非法 mesh");
                    if mesh.texture_id == expected_tex {
                        textured_tris += mesh.indices.len() / 3;
                    }
                    for v in &mesh.vertices {
                        assert!(v.pos.x.is_finite() && v.pos.y.is_finite(), "{label}: 非有限顶点 {:?}", v.pos);
                        assert!(v.uv.x.is_finite() && v.uv.y.is_finite(), "{label}: 非有限 UV {:?}", v.uv);
                        assert!(
                            v.uv.x >= 0.0 && v.uv.x <= 1.0 && v.uv.y >= 0.0 && v.uv.y <= 1.0,
                            "{label}: UV 越界 {:?}",
                            v.uv
                        );
                        assert!(
                            v.pos.x >= bounds.left() - 0.5
                                && v.pos.x <= bounds.right() + 0.5
                                && v.pos.y >= bounds.top() - 0.5
                                && v.pos.y <= bounds.bottom() + 0.5,
                            "{label}: 顶点溢出分配区域 {:?} vs {bounds:?}",
                            v.pos
                        );
                    }
                }
            }
            assert!(
                textured_tris >= 400,
                "{label}: 应输出真实 3D 纹理网格而非扁平剪影（当前纹理三角形数 {textured_tris}）"
            );
        }

        // 4) 全主题预设、深浅模式与极端/退化尺寸均安全无 panic 且无非有限坐标。
        for mode in [ThemeMode::Dark, ThemeMode::Light] {
            for preset in AppearancePreset::ALL {
                let pal = theme::palette_for(mode, &AppearanceSettings::with_preset(preset));
                for (w, h) in [(260.0_f32, 180.0_f32), (140.0, 120.0), (24.0, 24.0), (0.0, 0.0), (200.0, -5.0), (200.0, f32::NAN)] {
                    let (out, _) = run_preview_frame(&ctx_a, &mut preview, &pal, [w.max(1.0), h.max(1.0)], h, true, "ThemeTest", 1.0, vec![]);
                    let prims = ctx_a.tessellate(out.shapes, out.pixels_per_point);
                    for cp in prims {
                        if let egui::epaint::Primitive::Mesh(mesh) = cp.primitive {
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
}
