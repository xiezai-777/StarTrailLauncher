# StarTrail 无头视觉预览（真实 egui 渲染）

本目录是可复用的独立视觉 QA 工具，**不进入正式构建产物**，也不修改基线 `crates/app/src/main.rs`。
渲染链路完全来自生产 UI：

```
Store::open(临时数据目录) -> build_service(store) -> StarTrailApp::from_ctx(&ctx, service)
 -> egui::Context::run_ui(raw, |ui| app.draw(ui)) -> textures_delta (set/partial/free)
 -> ctx.tessellate(frame.shapes, frame.pixels_per_point) -> JSON + RGBA 图集
 -> raster.py 软件光栅化 -> PNG + report.json
```

不是 HTML 仿制、设计稿或 AI 生成图；字体由 egui `system_fonts` 从本机系统字体加载，产物 PNG 只包含烘焙后的像素。

## 文件

| 文件 | 作用 |
| --- | --- |
| `run_preview.sh` | 唯一入口：在临时拷贝注入 `ui_preview.rs`、隔离 target 缓存离线构建、采集、栅格化 |
| `ui_preview.rs` | 注入到临时 `main.rs` 的 preview runner；生成矩阵、离线数据、真实 painter 输出 |
| `raster.py` | 软件光栅化 + mesh/viewport/边界/图层结构检查；`--self-test` 验证栅格器自身 |

## 执行

在 QA 主机（需 `cargo`、`python3`、`numpy`、`Pillow`；这些仅用于 QA，不嵌入产物）：

```bash
TOOLS="$PWD/tools/visual-preview"
python3 "$TOOLS/raster.py" --self-test          # 先验证光栅器不变量
"$TOOLS/run_preview.sh"                        # 默认 60 例全矩阵
```

默认矩阵：`800x520,1160x760,1600x900` × `dark,light` × `0,1,3,5,5-long` × `Home,Settings` = 60 例。
输出默认到 `/tmp/startrail-preview-out`（可用 `STARTRAIL_PREVIEW_OUT` 覆盖）；临时源码与独立 target 缓存在 `项目上级目录下的 .visual-preview-work`（可用 `STARTRAIL_PREVIEW_WORK` 覆盖），均在源目录之外。

自定义矩阵示例（只测慢/窄场景）：

```bash
STARTRAIL_PREVIEW_SIZE=800x520,1600x900 \
STARTRAIL_PREVIEW_THEME=dark,light \
STARTRAIL_PREVIEW_INSTANCES=0,1,3,5,5-long \
STARTRAIL_PREVIEW_PAGES=all \
STARTRAIL_PREVIEW_STRICT=1 \
"$TOOLS/run_preview.sh"
```

环境变量：

| 变量 | 默认 | 说明 |
| --- | --- | --- |
| `STARTRAIL_PREVIEW_SIZE` | `800x520,1160x760,1600x900` | 逗号分隔 `WxH`，200..4096 |
| `STARTRAIL_PREVIEW_MANIFEST` | 未设置 | 可选本地 Mojang 官方清单快照路径，验证真实版本显示；默认使用离线夹具 |
| `STARTRAIL_PREVIEW_PPP` | `1.0` | 设备像素比例 1.0..2.0；不同 DPI 使用不同输出目录 |
| `STARTRAIL_PREVIEW_THEME` | `dark,light` | `dark` / `light` |
| `STARTRAIL_PREVIEW_PRESETS` | `starport` | `starport,aomori,amber,twilight`（独立原生配色，预览测试固定减少动效） |
| `STARTRAIL_PREVIEW_INSTANCES` | `0,1,3,5,5-long` | 实例数；`-long` 使用 63–64 字中文/ASCII 长名与长备注 |
| `STARTRAIL_PREVIEW_PAGES` | `Home,Settings` | `Home,Instances,Download,Versions,Logs,Settings` 或 `all`（含独立 Instances 页面）；`SettingsAll` 展开五个设置分类（也可选 `SettingsJava,SettingsLaunch,SettingsAccounts,SettingsAbout`） |
| `STARTRAIL_PREVIEW_MAX_FRAMES` / `SETTLE_FRAMES` / `FRAME_DELAY_MS` | `80` / `3` / `20` | 等待 worker 数据就绪与稳定帧 |
| `STARTRAIL_PREVIEW_STRICT` | `1` | `1` 时 clip 越界或近空白帧判失败 |
| `STARTRAIL_PREVIEW_OUT` / `WORK` / `SEED_TARGET` | 见上 | 产物 / 临时工作区 / 一次性 target 缓存种子 |

## 产物结构

每例输出 `<case>.json`、`<case>-<texture>.rgba`、`<case>.png`；汇总 `report.json`。
`<case>.json` 包含 `size`、`viewport`、`background`（取自真实 `ctx.style_of(ctx.theme()).visuals.panel_fill`）、
`meta`（theme、instances、long_names、page、pixels_per_point、`primitive_counts`）、
按 tessellate 顺序的 `primitives`（`mesh` / `clear` / `callback`，带 `layer` 与 `clip`）、`atlas`。
`report.json` 每例给出 `meshes/clears/callbacks/layers`、`triangles_total/rasterized/outside_viewport`、
`clip_violations(+examples)`、`geometry_bounds`、`coverage`、`atlas_textures`、`errors/warnings/status`。

## 检查清单

1. **真实链路**：`report.json` 中 `meshes > 0`、`triangles_rasterized > 0`，PNG 目视与生产 UI 一致（中文排版、控件、层级）。
2. **Mesh 合法性**：顶点/UV/clip 全部有限，索引为 3 的倍数且不越界，所有 `tex` 引用存在于图集且 `.rgba` 字节数与声明尺寸一致；运行 `raster.py --self-test` 确认栅格器规则。
3. **Viewport / 边界**：所有 primitive `clip_rect` 在 `[0,W]×[0,H]`（±0.5 pt 容差），`clip_violations == 0`；`coverage` 非空白；`geometry_bounds` 允许滚动内容超出但须被 clip 正确裁切；`800x520` 下可滚动、卡片与按钮不越界。
4. **图层顺序**：`layer` 单调递增，`Clear` 按原顺序重置为背景，`Callback` 数量被显式记录（如有则需人工确认）。
5. **矩阵**：3 尺寸 × 深浅 × 0/1/3/5 实例 × 长名（`5-long`）覆盖空态、单卡、多行网格和 64 字截断/换行；`Home` 与 `Settings` 必测，其余页面用 `PAGES=all`。
6. **深浅色**：`background` 与文本/按钮对比度在两套主题下均清晰；无缺字方块或溢出。
7. **无依赖泄漏**：产物仅 `.json/.rgba/.png`，不含 `.py`、字体文件、凭据或数据目录（每例 `_data` 采集后删除）；`cargo build --offline` 且不访问第三方服务。

## 局限（明确声明）

- **软件光栅化近似**：按 egui_glow 的 premultiplied sRGBA + `ONE / ONE_MINUS_SRC_ALPHA` 在 sRGB 空间混合，未做 GPU sRGB 线性化、MSAA、各向异性过滤或非平凡 `TextureOptions`（如 mipmap/repeat）；颜色与抗锯齿边缘可能与真机 OpenGL 有轻微差异，但布局/边界/图层判定一致。
- **不渲染 `PaintCallback`**：若生产 UI 引入 `Shape::Callback`，`report.json` 会记录并警告，需另由真实 GPU 宿主验证。
- **无原生窗口/输入**：不含系统原生窗口装饰或系统透明/玻璃合成（支持离屏 DPI 缩放），也不模拟鼠标点击、滚动、文本输入或动画时序；仅验证从 `StarTrailApp::draw` 出发的稳态帧。
- **字体依赖本机**：Linux 预览用本机系统 CJK 字体（egui `system_fonts`），与 Windows 微软雅黑等字形宽度不同；最终字体呈现须在目标平台复核。
- **数据为本地夹具**：实例名、备注与离线清单为确定性测试夹具；不测试真实登录、下载、Java 检测或网络异常路径（预置本地 `version_manifest_v2.json` 缓存以避免 bootstrap 发起网络请求）。
- **QA 主机工具**：`run_preview.sh` 内部使用 `python3`/`numpy`/`Pillow` 生成 PNG 与报告，这些依赖只在 QA 主机运行，不进入 StarTrail 二进制或 ZIP。
- **并发隔离**：仅使用独立 `CARGO_TARGET_DIR` + `flock` 保护自己的缓存；首次运行会从已有本地 target 一次性拷贝作为种子，之后增量复用，不与另一 worker 争抢 cargo 锁；不修改基线 `main.rs`，不写凭据，不 git push。
