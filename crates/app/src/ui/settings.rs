//! 设置页：主题、Java 检测与显式安装、CF 密钥、微软 Client ID、数据目录。

use super::helpers::{cf_key_is_placeholder, format_bytes};
use super::widgets::{self, BannerLevel};
use super::worker::{Payload, RequestKind};
use super::StarTrailApp;
use egui::Ui;
use startrail_core::constants::PLACEHOLDER_CF_KEY;
use startrail_core::model::{SettingsPatch, ThemeMode};

#[derive(Default)]
pub struct SettingsUi {
    pub ms_client_id: String,
    pub cf_key_input: String,
    pub install_major: u32,
    pub apply_installed: bool,
    pub java_error: Option<String>,
    pub ms_error: Option<String>,
}

impl StarTrailApp {
    pub(super) fn draw_settings(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        if self.settings_ui.install_major == 0 {
            self.settings_ui.install_major = 21;
            self.settings_ui.apply_installed = self.settings.java_path.is_none();
        }
        if self.settings_ui.ms_client_id.is_empty() {
            self.settings_ui.ms_client_id = self.settings.microsoft_client_id.clone();
        }

        let width = ui.available_width();
        let two_col = width >= 900.0;
        let (left, right) = if two_col {
            (width * 0.5 - 6.0, width * 0.5 - 6.0)
        } else {
            (width, width)
        };

        let render_left = |app: &mut StarTrailApp, ui: &mut Ui| {
            app.draw_settings_appearance(ctx, ui);
            ui.add_space(10.0);
            app.draw_settings_java(ctx, ui);
        };
        let render_right = |app: &mut StarTrailApp, ui: &mut Ui| {
            app.draw_settings_cf(ctx, ui);
            ui.add_space(10.0);
            app.draw_settings_auth(ctx, ui);
            ui.add_space(10.0);
            app.draw_settings_about(ctx, ui);
        };

        if two_col {
            ui.horizontal_top(|ui| {
                ui.set_width(left);
                render_left(self, ui);
                ui.set_width(right);
                render_right(self, ui);
            });
        } else {
            ui.set_width(left);
            render_left(self, ui);
            ui.add_space(10.0);
            render_right(self, ui);
        }
    }

    pub(super) fn patch_settings(&mut self, ctx: &egui::Context, patch: SettingsPatch) {
        let svc = self.service.clone();
        self.dispatch(ctx, RequestKind::SettingsSave, move || {
            Ok(Payload::Settings(svc.store.update_settings(patch)?))
        });
    }

    fn draw_settings_appearance(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_panel(ui, &p, "外观与交互", |ui| {
            ui.horizontal_wrapped(|ui| {
                widgets::muted(ui, &p, "界面主题");
                for (mode, label) in [(ThemeMode::Dark, "深色"), (ThemeMode::Light, "浅色")] {
                    let active = self.settings.theme == mode;
                    let text = if active { format!("● {label}") } else { label.to_owned() };
                    if widgets::ghost_btn(ui, &p, &text, !active) {
                        self.patch_settings(ctx, SettingsPatch { theme: Some(mode), ..Default::default() });
                    }
                }
                if widgets::ghost_btn(ui, &p, "切换主题", true) {
                    let next = match self.settings.theme {
                        ThemeMode::Dark => ThemeMode::Light,
                        ThemeMode::Light => ThemeMode::Dark,
                    };
                    self.patch_settings(ctx, SettingsPatch { theme: Some(next), ..Default::default() });
                }
            });
            ui.horizontal(|ui| {
                let mut conc = self.settings.download_concurrency;
                if ui.add(egui::Slider::new(&mut conc, 1..=8).text("下载并发")).changed() {
                    self.patch_settings(ctx, SettingsPatch { download_concurrency: Some(conc), ..Default::default() });
                }
            });
            ui.horizontal(|ui| {
                let mut retries = self.settings.max_retries;
                if ui.add(egui::Slider::new(&mut retries, 0..=5).text("单文件重试次数")).changed() {
                    self.patch_settings(ctx, SettingsPatch { max_retries: Some(retries), ..Default::default() });
                }
            });
            ui.horizontal(|ui| {
                let mut mem = self.settings.memory_mb;
                if ui.add(egui::Slider::new(&mut mem, 512..=16384).step_by(512.0).text("默认内存 MiB")).changed() {
                    self.patch_settings(ctx, SettingsPatch { memory_mb: Some(mem), ..Default::default() });
                }
            });
            let mut close_launch = self.settings.close_on_launch;
            if ui.checkbox(&mut close_launch, "游戏启动后最小化启动器").changed() {
                self.patch_settings(ctx, SettingsPatch { close_on_launch: Some(close_launch), ..Default::default() });
            }
            let mut close_exit = self.settings.close_after_game_exit;
            if ui.checkbox(&mut close_exit, "游戏退出时关闭启动器").changed() {
                self.patch_settings(ctx, SettingsPatch { close_after_game_exit: Some(close_exit), ..Default::default() });
            }
            widgets::faint(ui, &p, "注：demoMode 不会伪造任何下载或搜索结果；所有页面均直连生产 provider 契约。");
        });
    }

    fn draw_settings_java(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_panel(ui, &p, "Java 检测与显式安装", |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::ghost_btn(ui, &p, "↻ 检测 Java", !self.busy(RequestKind::JavaDetected) && !self.busy(RequestKind::JavaManaged)) {
                        self.refresh_java(ctx);
                    }
                });
            });
            if let Some(err) = &self.settings_ui.java_error {
                widgets::banner(ui, &p, BannerLevel::Error, err);
            }
            ui.horizontal_wrapped(|ui| {
                widgets::muted(ui, &p, "默认 Java（留空则自动选择）");
                let mut path = self.settings.java_path.clone().unwrap_or_default();
                if ui.text_edit_singleline(&mut path).lost_focus() && path != self.settings.java_path.clone().unwrap_or_default() {
                    self.patch_settings(ctx, SettingsPatch { java_path: Some(path.clone()), ..Default::default() });
                }
                if widgets::ghost_btn(ui, &p, "浏览…", true) {
                    self.dialogs.open_path_picker(path.clone(), true, super::dialogs::PathTarget::JavaPath);
                }
                if widgets::ghost_btn(ui, &p, "自动选择", self.settings.java_path.is_some()) {
                    self.patch_settings(ctx, SettingsPatch { java_path: Some(String::new()), ..Default::default() });
                }
            });
            if self.java_detected.is_empty() {
                widgets::banner(ui, &p, BannerLevel::Warn,
                    "未检测到可用 Java。MC 1.20.5+ 需要 Java 21，1.18–1.20.4 需要 Java 17，更早版本需要 Java 8。");
            } else {
                let detected: Vec<_> = self.java_detected.iter().take(8).cloned().collect();
                for j in detected {
                    ui.horizontal_wrapped(|ui| {
                        widgets::badge(ui, &p, format!("Java {} · {}", j.major, j.version), Some(p.accent));
                        widgets::faint(ui, &p, format!("{} · {}", j.source, j.path));
                        if widgets::ghost_btn(ui, &p, "设为默认", true) {
                            self.patch_settings(ctx, SettingsPatch { java_path: Some(j.path.clone()), ..Default::default() });
                        }
                    });
                }
            }
            if !self.java_managed.is_empty() {
                widgets::section_label(ui, &p, "已托管的 Java 运行时");
                let managed = self.java_managed.clone();
                for j in &managed {
                    ui.horizontal_wrapped(|ui| {
                        widgets::faint(ui, &p, format!("Java {} · {}", j.major, j.path));
                        if widgets::ghost_btn(ui, &p, "使用", true) {
                            self.patch_settings(ctx, SettingsPatch { java_path: Some(j.path.clone()), ..Default::default() });
                        }
                    });
                }
            }
            ui.separator();
            widgets::section_label(ui, &p, "显式安装托管 Java（仅在点击时向 Adoptium 官方源发起请求）");
            let majors = [
                (8, "Java 8 · MC 1.16.5 及更早"),
                (16, "Java 16 · MC 1.17"),
                (17, "Java 17 · MC 1.18–1.20.4"),
                (21, "Java 21 · MC 1.20.5–25.x"),
                (25, "Java 25 · MC 26.x+"),
            ];
            egui::ComboBox::from_label("主版本")
                .selected_text(format!("Java {}", self.settings_ui.install_major))
                .show_ui(ui, |ui| {
                    for (major, label) in majors {
                        ui.selectable_value(&mut self.settings_ui.install_major, major, label);
                    }
                });
            ui.checkbox(&mut self.settings_ui.apply_installed, "安装成功后设为默认 Java（手工路径始终优先）");
            let platform_ok = cfg!(windows) && cfg!(target_arch = "x86_64");
            if !platform_ok {
                widgets::banner(ui, &p, BannerLevel::Warn,
                    "托管 Java 显式安装仅面向 Windows x64；当前平台不会发起下载。请手动安装所需 Java 并在上方选择路径。");
            }
            if widgets::primary_btn(ui, &p, &format!("显式安装 Java {}", self.settings_ui.install_major),
                platform_ok && !self.busy(RequestKind::JavaEnsure))
            {
                let svc = self.service.clone();
                let major = self.settings_ui.install_major;
                let apply = self.settings_ui.apply_installed.then(|| "settings".to_owned());
                self.dispatch(ctx, RequestKind::JavaEnsure, move || {
                    let task = svc.java.ensure_runtime(major, apply, None)?;
                    Ok(Payload::Unit(format!("已加入 Java {major} 安装队列：{}", task.id)))
                });
            }
        });
    }

    fn draw_settings_cf(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_panel(ui, &p, "CurseForge API v1 密钥", |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::chip(ui, &p, self.cf_key.configured, if self.cf_key.configured { "已配置" } else { "未配置" });
                });
            });
            widgets::muted(ui, &p, &format!(
                "占位符 {PLACEHOLDER_CF_KEY} 会被显式拒绝，不会向 api.curseforge.com 发任何请求。密钥仅运行时输入、密码显示、不入日志。"
            ));
            ui.add(egui::TextEdit::singleline(&mut self.settings_ui.cf_key_input)
                .password(true)
                .hint_text(PLACEHOLDER_CF_KEY)
                .desired_width(f32::INFINITY));
            ui.horizontal_wrapped(|ui| {
                let disabled = self.settings_ui.cf_key_input.trim().is_empty() || self.busy(RequestKind::CfKeySet);
                if widgets::primary_btn(ui, &p, "保存密钥", !disabled) {
                    let key = self.settings_ui.cf_key_input.trim().to_owned();
                    if cf_key_is_placeholder(&key) {
                        self.notify_err(format!("API Key 非法或仍为占位符 {PLACEHOLDER_CF_KEY}，未保存"));
                    } else {
                        let svc = self.service.clone();
                        self.dispatch(ctx, RequestKind::CfKeySet, move || {
                            Ok(Payload::CfKey(svc.mods.set_cf_key(&key)?))
                        });
                    }
                    self.settings_ui.cf_key_input.clear();
                }
                if widgets::danger_btn(ui, &p, "清除密钥", self.cf_key.configured && !self.busy(RequestKind::CfKeyClear)) {
                    let svc = self.service.clone();
                    self.dispatch(ctx, RequestKind::CfKeyClear, move || {
                        Ok(Payload::CfKey(svc.mods.clear_cf_key()?))
                    });
                }
            });
            widgets::faint(ui, &p, format!("来源：{} · {}（不显示真实密钥值）",
                self.cf_key.source, if self.cf_key.encrypted { "系统加密" } else { "仅文件权限保护" }));
        });
    }

    fn draw_settings_auth(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_panel(ui, &p, "微软正版账号", |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    widgets::chip(ui, &p, self.auth.signed_in,
                        if self.auth.signed_in { self.auth.username.as_deref().unwrap_or("已登录") } else { "未登录" });
                });
            });
            widgets::banner(ui, &p, BannerLevel::Info,
                "仅支持合法微软 OAuth 2.0 设备码登录已拥有 Minecraft Java 版的账号；无离线登录、不绕过认证或所有权。Client ID 需自行在 Azure Portal 注册。");
            ui.horizontal_wrapped(|ui| {
                widgets::muted(ui, &p, "Microsoft Client ID");
                ui.add(egui::TextEdit::singleline(&mut self.settings_ui.ms_client_id).desired_width(220.0));
                if widgets::ghost_btn(ui, &p, "保存", true) {
                    let id = self.settings_ui.ms_client_id.trim().to_owned();
                    self.patch_settings(ctx, SettingsPatch { microsoft_client_id: Some(id), ..Default::default() });
                    self.refresh_auth(ctx);
                }
            });
            if let Some(err) = &self.settings_ui.ms_error {
                widgets::banner(ui, &p, BannerLevel::Error, err);
            }
            widgets::faint(ui, &p, &self.auth.message);
            ui.horizontal_wrapped(|ui| {
                if widgets::primary_btn(ui, &p, if self.auth.signed_in { "查看 / 重新登录" } else { "开始微软设备码登录" }, self.auth.client_id_configured) {
                    self.dialogs.ms_login = true;
                }
                if self.auth.signed_in && widgets::danger_btn(ui, &p, "退出登录", !self.busy(RequestKind::AuthLogout)) {
                    let svc = self.service.clone();
                    self.dispatch(ctx, RequestKind::AuthLogout, move || {
                        Ok(Payload::Auth(svc.auth.logout()?))
                    });
                }
            });
            if !self.auth.client_id_configured {
                widgets::banner(ui, &p, BannerLevel::Warn,
                    "当前 Client ID 仍为占位符；不会发起任何认证请求。请先填入你自己的 Azure 应用（移动和桌面）Client ID。");
            }
        });
    }

    fn draw_settings_about(&mut self, ctx: &egui::Context, ui: &mut Ui) {
        let p = self.palette;
        widgets::section_panel(ui, &p, "存储与关于", |ui| {
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if widgets::ghost_btn(ui, &p, "打开数据目录", !self.busy(RequestKind::OpenLocal)) {
                        self.open_data_dir(ctx);
                    }
                });
            });
            widgets::muted(ui, &p, format!("数据目录：{}", self.settings.data_dir));
            widgets::faint(ui, &p, format!("StarTrail v{} · eframe/egui 0.38 · glow/OpenGL", startrail_core::constants::LAUNCHER_VERSION));
            widgets::faint(ui, &p, format!("实例 {} 个 · 已安装版本 {} 个 · 检测到 Java {} 个",
                self.instances.len(), self.installed_versions.len(), self.java_detected.len()));
            widgets::faint(ui, &p, "原创中文界面；不嵌入 WebView/Chromium/Node/.NET，不下载字库，不复制任何私有代码或资产。");
            let _ = format_bytes(0);
        });
    }
}
