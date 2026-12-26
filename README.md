# StarTrail Rust 原生版

面向 Windows 10/11 x64 的轻量 Minecraft Java 版启动器：纯 Rust 单可执行文件，**无 Electron / Chromium / WebView2 / Tauri 网页壳 / Node / .NET / 打包 Java**。`crates/core` 为跨平台核心库，Linux 可完整编译与测试；`crates/app` 为原生中文 GUI。

## 目标平台与运行形态

| 项 | 说明 |
|---|---|
| 正式目标 | `x86_64-pc-windows-msvc`（Windows 10/11 x64），单个 `StarTrail.exe` |
| GUI | egui / eframe 0.38 + `glow`（OpenGL），禁用 `wgpu`、`default_fonts`、web/browser/clipboard/persistence 特性 |
| 字体 | 优先从本机加载 Inter（英文与数字）和 MiSans / HarmonyOS Sans SC（中文），真实 400/500/600 字重，缺失时使用系统字体回退；**不嵌入字体文件** |
| CRT | `.cargo/config.toml` 对 `x86_64-pc-windows-msvc` 使用 `-C target-feature=+crt-static`，静态链接 MSVC CRT；系统图形/网络 DLL 仍由 Windows 提供 |
| Release 配置 | `strip = true`、`opt-level = "s"`、`lto = true`、`codegen-units = 1`、`panic = "abort"`；发布版启用 `windows_subsystem = "windows"` |
| 数据目录 | Windows `%APPDATA%\StarTrail\startrail-data`（可用环境变量覆盖） |

体积预算（Windows CI 实测门限）：ZIP stretch ≤ 5 MiB、硬上限 ≤ 10 MiB；EXE ≤ 15 MiB。Linux 本地构建仅作尺寸参考，**不代表 Windows MSVC 实测值**。


### 离线档案自定义皮肤（基于 R13）
- 在账号中心切换到本地离线档案，点击对应玩家的「自定义皮肤 / 更换皮肤」。
- 导入本地 64×64 PNG，可选经典四像素手臂或纤细三像素手臂；64×32 旧版皮肤支持经典模型并自动转换。按档案保存像素，不上传图片，也不保存源文件路径。
- 导入后首页 3D 预览立即使用该档案的自定义皮肤，支持透明外层、原有旋转与鼠标交互。可恢复默认或导出标准 PNG；导出不会覆盖已有文件。
- **游戏内显示**：原版离线 Java 游戏不会读取启动器皮肤。若你已为当前模组实例安装兼容的 CustomSkinLoader 并启用 LocalSkin，可在编辑器手动同步到该实例的 `CustomSkinLoader/LocalSkin/skins/<昵称>.png`。仅写入本地 PNG，不安装模组、不改其配置、不替换他人已有皮肤，也不提供正版身份或服务器全局皮肤服务。游戏内效果需在支持的实例中验证。参考 [CustomSkinLoader 的本地皮肤说明](https://github.com/xfl03/MCCustomSkinLoader/wiki/How-to-Use/95370c5ac988ec05a494bbfb0eb9021de72f4a41)。

### 排版与字体
R11 保留经典双栏信息架构，主题色联动的纯色原生标题栏、白色导航、像素风加载器图标与克制的高亮。左侧采用纯 egui 网格实现的实时 3D 默认「星轨探险家」像素皮肤（原生六段立体人体、64×64 纹理、深度排序与方向光），支持慢速转动、拖拽、双击复位与减少动效；这是本地原创默认预览，不宣称拉取微软账户皮肤。实例技术参数保留在实例设置。右侧支持真实最近游玩（仅在成功启动游戏进程后记录）、官方版本清单资讯、本地更新公告及可编辑纯文本内容，任务空闲时隐藏；各模块可独立保存显示偏好，不执行外部 HTML/脚本。默认无壁纸，原有右侧可选背景、深浅主题和所有启动功能保留。

R10 回归经典原生桌面启动器：清爽浅色主题为新配置默认值，顶部六页导航（首页 / 实例管理 / 下载中心 / 版本管理 / 运行日志 / 设置），左侧固定启动面板（账号、实例、真实启动状态和主操作），右侧可自定义主页。右侧快捷入口、最近实例、任务等区块支持独立保存显示偏好，完整实例库仍位于独立页面。原有深色模式、主题预设、圆角、密度、减少动效均保留；默认关闭壁纸，内置原创方块山谷或自选 PNG/JPEG 背景为可选项，仅作用于右侧主页。原生标题栏窗口控制、SVG 风格抗锯齿图标和 Ctrl+1 至 Ctrl+6 快捷导航保持不变，未引入额外运行时。既有配置显式选择的主题和壁纸不会被覆盖。

R8 在原生 Rust/egui 架构下统一 4px 间距、语义颜色、控件尺寸与交互状态，精简首页与侧栏，重绘星轨体素台地插画，并将设置拆分为外观、游戏与 Java、下载与启动、账号与集成、存储与关于五类。分类导航保持可见，内容独立滚动；比例设置采用百分比，保留完整外观预设和所有功能。

R7 统一语义 Typography 令牌、冷调墨色、DPI 对齐和真实中英文回退。可在 Windows 为当前用户安装官方 MiSans / HarmonyOS Sans SC 与 Inter 的 Regular、Medium、SemiBold 静态字体，重新启动即可使用，也可通过 `STARTRAIL_FONT_DIR` 指向自选本地字体目录。设置页「存储与关于」显示实际解析的字体与字重状态。没有安装时不会自动下载或伪造字重。

官方字体来源：[Inter（SIL OFL 1.1）](https://rsms.me/inter/)、[MiSans（小米）](https://hyperos.mi.com/font/)、[HarmonyOS Sans（华为）](https://github.com/huawei-fonts/HarmonyOS-Sans)。字体权利归各自权利人；StarTrail 不分发这些字库。

## 自行合法配置（必须）

启动器不内置任何账号、密钥或下载授权，也不绕过任何官方授权：

1. **Microsoft Client ID**：在 Azure Portal 自行注册「移动和桌面应用程序」，开启设备码授权流程，把 Client ID 填入「设置」。默认值 `YOUR_MICROSOFT_CLIENT_ID` 是占位符，未配置时**不会发起任何认证请求**。登录走官方 `devicecode` → `token` → XBL → XSTS → Minecraft 所有权与档案验证，仅用于确认你已合法拥有 Minecraft Java 版；取消登录会真正使 `AccountService` 的 in-flight 轮询/刷新失效（`AuthProvider::cancel_device`）。本地离线档案与微软正版凭据独立；不提供伪造正版登录、任意 token 注入或授权绕过。
2. **CurseForge API Key**：在 CurseForge 开发者门户自行申请，填入「设置」。默认 `YOUR_CURSEFORGE_API_KEY` 为占位符，未配置时不调用 CurseForge 接口；Key 只发往 `api.curseforge.com`，下载 CDN 不携带 Key。作者未授权分发的模组在官方 `download-url` 返回 403 时明确报错，**不猜测 CDN 地址、不绕过作者授权**。
3. **Java**：仅检测本机已安装 Java；需要下载时必须在界面显式触发 Adoptium 官方安全下载（SHA-256 + size + 官方主机白名单），不隐式下载。

## 已真实落地的能力

- **生产入口**：`crates/app/src/main.rs` 直接组装真实 `AppService`：`Store` + `TaskManager(settings.download_concurrency)` + `HttpClient` + `AccountService` + `JavaProviderImpl` + `MinecraftService`（同时承担 `ManifestProvider` 与 `LoaderProvider`）+ `NativeModProvider` + `LauncherService::with_real_resolver`（以 `AccountService::ensure_valid_auth` 作为唯一凭据来源）。不含任何生产 mock；mock provider 仅存在于测试。数据目录打不开时以原生窗口提示，不 panic。
- **安全基础设施**（`crates/core`）：路径白名单与防逃逸/符号链接、SHA-1/256/512、ZIP slip/重名/压缩炸弹限额与原子解压、无 async runtime 任务池（并发/取消/重试/单调进度）、ureq 3 + native TLS（Windows Schannel/OS 根证书）、手工 redirect（≤5，禁 HTTPS→HTTP 降级）、主机精确白名单、跨域剥离密钥头、日志脱敏、原子 JSON 配置与本地凭据保护（Windows DPAPI / Unix 0600）。
- **正版认证**：Microsoft OAuth 2.0 设备码全流程、严格验证 URL 白名单、3xx 凭据保护、刷新令牌轮换、所有权与档案校验，取消真实生效。
- **版本与安装**：官方 `version_manifest_v2.json`（缓存 30 min）、版本继承链、客户端 JAR / assets / libraries / natives / 日志配置下载与 SHA-1 + size 校验、完整性校验与删除。
- **加载器**：Fabric 元数据、Forge/NeoForge Maven，官方安装器 HTTPS + `.sha1` 校验 + 独立进程执行，生成版本 JSON 校验。**Forge < 1.13 官方安装器不支持无人值守 `--installClient`，本启动器明确报错，需手动运行官方安装器后刷新版本列表**。
- **Java**：本机检测（注册表/PATH/常见目录）、托管运行时显式下载、按版本要求精确 major 选择，不静默回退。
- **启动**：继承链解析、危险 JVM 参数阻断、`${...}` 替换、真实进程 spawn / 日志脱敏落盘 / 停止；启动前强制 `ensure_valid_auth`，调用方传入的 token 不能覆盖或绕过正式授权。
- **模组 / 整合包**：CurseForge 搜索/文件列表/文件详情/官方 download-url、Modrinth 搜索/版本/CDN SHA-1、本地模组启停/删除、CF ZIP 与 `.mrpack` 安全导入（双哈希、可选文件选择与回滚）。`ModProvider` 的四个新增接口（`modrinth_search`、`cf_get_file`、`cf_download_url`、`import_cf_zip`）已由 `NativeModProvider` 真实覆写。
- **原生中文 GUI**：首页 / 实例管理 / 下载中心 / 版本管理 / 运行日志 / 设置，全部磁盘与网络操作在 worker 线程执行，UI 不阻塞；任务列表、取消/重试、对话框与错误提示均由真实 provider 的 `Result` 驱动。

## 构建与测试

```bash
cargo test --workspace --offline --locked
cargo check --workspace --offline --locked
cargo build --release --workspace --offline --locked
```

Windows x64 真机 CI 与体积门限见 `.github/workflows/rust-windows.yml`（`cargo test --workspace --locked`、`cargo build --release --locked -p startrail-app --target x86_64-pc-windows-msvc`，并打包 ZIP、校验 EXE ≤ 15 MiB / ZIP ≤ 10 MiB、对 > 5 MiB 发出警告、上传产物）。依赖固定于 `Cargo.lock`，未引入 `wgpu`、WebView 或浏览器运行时。

## 当前验证状态与未验证边界

- **已验证**：Linux 下 `cargo test --workspace --offline --locked` 全部通过（含 196 项单测/集成测试，覆盖认证安全、Java provider、原版安装、启动命令与模组/ZIP 安全）；`cargo check --workspace --offline --locked` 与 `cargo build --release --workspace --offline --locked` 通过；`x86_64-pc-windows-gnu` 交叉 `cargo check` 通过。
- **Linux 尺寸参考**：Release `startrail-app` 约 6.5 MiB，`zip -9` 约 5.2 MiB。仅为本地参考，Windows MSVC 静态 CRT 结果以 GitHub Actions 实测为准。
- **尚未验证**：真实 Windows GUI 启动、真实进入游戏、真实 Microsoft 账号登录、真实官方游戏/模组下载与安装。测试全部使用 fake transport / 本地 fixture，不连接真实账号或第三方服务；不宣称 Windows 图形界面或游戏运行已成功。
- **待合并**：UI worker 的模组新增界面仍在独立工作区收尾；本次主干交付保持既有 UI 业务流程不变，仅完成真实 `AppService` composition、四个 `ModProvider` trait wrapper 真实接线与 `cancel_device` 接线，等待最终 UI 文件合并后再做整体回归。
- **不支持**：旧 Forge < 1.13 的无人值守安装、将本地离线档案伪装为正版在线身份、绕过 CurseForge 作者分发授权、WebView/浏览器内嵌。

本交付不推送、不发布；源码审计、公开独立 `rust-native` 分支、GitHub Actions 与文件交付由 root 负责。
