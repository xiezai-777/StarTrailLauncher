# 星轨启动器 · StarTrail

原创的 Minecraft Java 版桌面启动器（Electron + TypeScript + React/Vite，中文界面），面向 **Windows x64**，设计目标是提供版本安装、实例管理、正版登录、模组/整合包下载与任务管理的完整核心体验，而不复制任何第三方启动器的代码、美术或商标。

> **重要状态说明**：本项目是仍在开发中的 0.1.0 版本。自动化测试覆盖了核心逻辑与 UI 测试替身，但**尚未在真实 Windows GUI 中完成启动/安装验证，也尚未验证真实 Minecraft 游戏启动成功**。请按下文「已实测能力」与「尚未验证 / 已知限制」理解当前交付状态。

---

## 1. 环境要求

| 项目 | 要求 |
| --- | --- |
| Node.js | 24.15+（jsdom 31.3.0 要求 `^22.22.2 \|\| ^24.15.0 \|\| >=26.0.0`，Electron 45 要求 >=22.12.0；含 npm 10+） |
| 目标运行平台 | Windows 10/11 x64（原生库安装与游戏命令按 Windows x64 设计） |
| 开发平台 | Windows / macOS / Linux 均可编译与测试；Linux 无图形环境无法实测 Electron GUI |
| 微软正版账号 | 必须拥有 Minecraft Java 版，并自行注册 Azure 应用 |
| CurseForge API key | 可选，运行时自行填写；仓库仅含占位符；Modrinth 导入与下载不需要 |

本集成快照的依赖版本：Electron 45.8.2、Zod 4.6.7、Vitest 5.1.2、jsdom 31.3.0。安装依赖（锁文件 `package-lock.json` 为 lockfileVersion 3，请使用 `npm ci` 保证可重复）：

```bash
npm ci
npx install-electron --no   # Electron 45 不再通过 postinstall 自动下载二进制；已在共享依赖中预装时可跳过
```

> `package.json` 中的 `allowScripts` 为非标准 npm 字段，不会触发 Electron 二进制下载；`scripts/dev.mjs`、`scripts/start.mjs` 找不到二进制时会明确提示执行 `npx install-electron --no`。

---

## 2. 运行与开发

```bash
npm run dev            # 开发模式：先编译 Electron 主进程，启动 Vite，再打开 Electron
npm start              # 生产模式：如未构建则自动构建，Electron 加载 dist-renderer/index.html
npm run build          # 类型检查 + 渲染层构建 + 主进程编译
npm run typecheck      # 仅类型检查
npm test               # Vitest 全部单元测试（含 tests/renderer-ui.test.ts）
npm run test:ui        # 离线 UI 冒烟：仅执行 tests/renderer-ui.test.ts（Vitest + JSDOM）
npm run test:watch     # Vitest 监听模式
```

**`npm run dev` 的工作方式（跨平台 Node 启动脚本 `scripts/dev.mjs`）**

1. Electron 主进程入口是编译后的 `dist-electron/main/index.js`，**不是** `tsx` 直接执行的 TS 文件；脚本先调用 `tsc -p tsconfig.node.json` 编译主进程与 preload。
2. 启动 Vite 开发服务器（默认 `http://127.0.0.1:5173`，可用 `--port=xxxx` 覆盖），等待 HTTP 就绪。
3. 以环境变量 `VITE_DEV_SERVER_URL` 启动 Electron，使主进程 `BrowserWindow.loadURL()` 指向 Vite，渲染层支持热更新。主进程严格校验该 URL 必须精确为 `http://127.0.0.1:<有效端口>/`；仅在这种由本进程显式传入的开发 URL 下，才对 Vite 的 inline React Refresh 与本地回环 HMR WebSocket 放开必要的 CSP 项（`script-src` 增加 `'unsafe-inline'`，`connect-src` 增加该端口的 `http`/`ws` 源）。生产 CSP 完全不变，且始终启用 `sandbox: true`、`contextIsolation: true`、`nodeIntegration: false`、`webSecurity: true`。无效的开发 URL 会被忽略并按生产 CSP 加载；开发模式下导航仅允许该 dev origin，生产模式下仅允许本应用自身 `dist-renderer` 内的 `file://`，拒绝任意外部或其他本地文件导航。
4. 可选启动 `tsc --watch --preserveWatchOutput` 监视主进程改动（`--no-watch` 关闭）。
5. Ctrl+C / SIGTERM / 子进程异常退出时会清理所有子进程树（Windows 使用 `taskkill /T /F`，POSIX 使用进程组信号），并打印明确错误原因；被信号终止时按失败退出，绝不视为成功。

常用选项：

```bash
node scripts/dev.mjs --no-watch --port=5174
node scripts/start.mjs --build   # 强制重新构建后启动生产模式
```

> 修改 `src/main/**` 后需要重启 `npm run dev` 才会生效；修改 `src/renderer/**` 可由 Vite 热更新。

### 2.1 Windows x64 自动 Java 运行时（显式安装步骤）

启动器**不会**在启动、检测或点击「启动游戏」时偷偷下载大型 JRE。使用步骤：

1. 若已在「设置」或实例窗口中手工指定 `javaPath`，该路径始终优先；不会因检测到托管运行时而被自动覆盖。
2. 在「设置 → Windows x64 自动 Java 运行时」选择所需 Java 主版本（默认按当前选中实例版本的 `requiredJavaMajor` 预选：MC 1.16.5 及更早 = Java 8、1.17 = 16、1.18–1.20.4 = 17、1.20.5–25.x = 21、26.x+ = 25），或在「新建/编辑实例」中直接点击「显式安装所需 Java X 运行时」。版本号严格匹配，不用更高的 major 代替旧版要求。
3. 勾选「安装成功后设为默认 Java / 使用此运行时」（已有手工路径时默认不勾选）后点击显式安装按钮；主进程调用 `ensureWindowsRuntime(roots, { major, allowNewerMajor: false }, ctx)` 创建 `java` 任务。
4. 在任务面板查看下载/解压进度、取消或重试；下载、校验、解压、发布均带安全校验与回滚，失败或取消不会破坏已有运行时目录。成功后使用返回的 `javaPath`/`JavaInfo` 写入设置/实例或直接用于启动，不拼接猜测路径。已有兼容的托管运行时会直接复用，不重复下载。
5. 非 Windows x64（例如 macOS / Linux / Windows arm64）在两处 UI 都会明确提示仅支持 Windows x64 并禁用安装按钮；请手动安装对应 Java 后在下拉框/设置中指定路径。

托管运行时位于数据目录 `runtimes/java-<major>-win-x64`，下载缓存位于 `cache/runtimes`；「设置」和实例下拉框通过 `discoverManagedRuntimes` 显示已校验的托管 Java。

---

## 3. 凭据与占位符（严禁提交真实密钥）

仓库内**不包含任何真实凭据**，`.env.example` 与默认设置只使用明确占位符：

| 用途 | 占位符 | 配置位置 |
| --- | --- | --- |
| 微软 OAuth 设备码登录 | `YOUR_MICROSOFT_CLIENT_ID` | 应用「设置」或环境变量 `MICROSOFT_CLIENT_ID` |
| CurseForge API v1 | `YOUR_CURSEFORGE_API_KEY` | 应用「设置」或环境变量 `CURSEFORGE_API_KEY` |

- 微软登录需要在 Azure Portal 自行注册支持「移动和桌面应用程序」的应用并配置重定向 URI，且必须遵守微软关于 Minecraft 账号认证与许可的条款；未配置占位符以外的有效 Client ID 时**不会发起任何登录请求**。
- CurseForge key 未配置或仍为占位符时，客户端在发出任何 HTTP 请求前即抛出 `CFKeyRequiredError`，UI 显示占位符提示且**不会调用 `api.curseforge.com`**。
- CurseForge 下载链接在下载时实时向 API 索取，不缓存 `x-api-key` 到 CDN 请求；若作者未授权 API 分发，会给出「请前往 CurseForge 网页下载」提示。
- 密钥优先使用 Electron `safeStorage`（Windows DPAPI）加密保存；若系统不可用则以明文保存并在 `app:getInfo` 中标记 `safeStorageAvailable: false`。请勿将 `.env`、`secrets.json` 或任何密钥文件提交到仓库（已在 `.gitignore` 中排除）。

配置方式（**不会自动加载 `.env`**）：`src/main/config.ts` 只读取**实际进程环境变量**中的 `CURSEFORGE_API_KEY` 与 `MICROSOFT_CLIENT_ID`，`scripts/dev.mjs`、`scripts/start.mjs` 也不会解析 `.env`。**把 `.env` 复制到项目目录不会让应用自动读取它**。真实可用方式有两种：

1. **推荐**：在应用「设置」页运行时填写，凭据经 Electron `safeStorage`（Windows DPAPI）加密后保存在应用数据目录的 `secrets.json`（不属于仓库）；
2. 在启动 Electron 的**同一进程环境**中注入环境变量（仅这两项凭据变量生效，不记录其值）：

```bash
# PowerShell (Windows)
$env:CURSEFORGE_API_KEY="YOUR_CURSEFORGE_API_KEY"
$env:MICROSOFT_CLIENT_ID="YOUR_MICROSOFT_CLIENT_ID"
npm start

# Bash (macOS / Linux)
CURSEFORGE_API_KEY=YOUR_CURSEFORGE_API_KEY MICROSOFT_CLIENT_ID=YOUR_MICROSOFT_CLIENT_ID npm start
```

`.env.example` 仅作为占位符参考；真实 `.env`、`.env.*`（`!.env.example` 除外）、`secrets.json`、token/credential 文件及 `tests/.tmp/` 均已被 `.gitignore` 排除，打包回退包也不会读取它们。

---

## 4. Windows 打包

所有打包均为**未签名**构建（`--publish never`、`-c.win.signAndEditExecutable=false`），不涉及证书、签名密钥或自动发布。产物输出到 `release/`。

### 4.1 优先推荐：免安装目录 + 完整 ZIP

```bash
npm run pack:win:dir
```

等价于先 `npm run build`，再执行：

```bash
electron-builder --win --dir --x64 -c.win.signAndEditExecutable=false --publish never
```

脚本随后使用 `yazl` 将 `release/win-unpacked` 的**全部文件**打包为可重复的 ZIP：

- 条目按名称排序，时间戳固定（支持 `SOURCE_DATE_EPOCH`），忽略符号链接；
- 文件名：`release/StarTrail-<version>-win-x64-unpacked.zip`；
- 输出文件条目数与 SHA-256，便于校验与复现。

此方式跳过了 Windows exe 资源编辑/签名工具链（rcedit / winCodeSign），只需 Electron 的 `win32-x64` 二进制，是最容易成功的免安装交付方式。

### 4.2 正常 Windows 环境：便携版 / NSIS 安装程序

```bash
npm run pack:win            # 一次构建 dir + portable + nsis（Electron 只下载一次）
npm run pack:win:portable   # release/StarTrail-Portable-<version>.exe
npm run pack:win:nsis       # release/StarTrail-Setup-<version>.exe（可选安装目录、桌面/开始菜单快捷方式）
```

便携版与 NSIS 安装程序同样未签名，在 Windows 上首次运行可能出现 SmartScreen 提示，属正常现象。

### 4.3 网络受限环境的可重复失败与回退

electron-builder 需要从 GitHub 下载 `electron-v45.8.2-win32-x64.zip` 及 NSIS 工具链。若当前主机（例如受限 Linux 容器）无法访问，`scripts/pack-win.mjs` **只尝试一次，不自动重试失败下载**，并将命令、缓存路径与**脱敏后的**输出写入 `release/pack-win-<mode>-failure.log`（移除本地绝对路径、URL 查询参数、凭据/token 赋值，仅供公开 CI 上传）。在 Linux 上不会重复尝试下载 NSIS / Portable 工具链（`--try-cross` 才会强制尝试）。

```bash
npm run pack:win:dir:fallback    # 单次尝试（60s 超时），网络失败时生成回退包
```

回退产物 `release/StarTrail-<version>-win-x64-source-bundle-fallback.zip` **仅包含严格 allowlist 内的源码、固定配置、脚本与已构建产物，不含 `electron.exe`，不能作为 Windows 可执行程序使用**；allowlist 明确排除 `.env*`、凭据/token/日志/缓存、符号链接与 `tests/.tmp` 运行数据（`tests` 仅 `.test.ts`/`.test.tsx`），绝不读取打包真实凭据。其中 `BUILD-NOTE.txt` 说明在 Windows 上复现完整构建的命令。每次成功打包后脚本仅报告**本次新生成**的产物并校验 ZIP CRC、`StarTrail.exe` 存在性与 PE 头；`release/` 中的历史 EXE/ZIP 不会被报告为当前成功。

打包缓存统一放在项目内 `.cache/electron` 与 `.cache/electron-builder`（已由 `.gitignore` 排除），避免写入只读的家目录缓存。

---

## 5. GitHub Actions CI

`.github/workflows/ci.yml` 提供 Windows CI（`windows-latest`）：

- 触发方式：`workflow_dispatch`（手动按需运行）、`push` 到 `main`、`pull_request`；
- 步骤：`npm ci` → `npm test` → `npm run test:ui`（显式执行离线 JSDOM UI 冒烟，属于 `npm test` 子集）→ `npm run typecheck` → `npm run build` → `npm run pack:win`（未签名 Windows x64 `dir ZIP + portable + NSIS`）；
- 上传前显式校验三项独立文件：便携版 `release/StarTrail-Portable-<version>.exe`、完整免安装 ZIP `release/StarTrail-<version>-win-x64-unpacked.zip`、NSIS 安装包 `release/StarTrail-Setup-<version>.exe`，并分别通过 `actions/upload-artifact@v4` 上传；失败时仅上传已脱敏的打包日志；
- `permissions: contents: read`，**不读取任何 secrets / token，不包含 release 或 publish 步骤**。

---

## 6. 已实测能力、对外功能清单与测试覆盖

当前整合快照：`npm test` 共 **29 个测试文件、283 项测试**全部通过；`npm run test:ui` 离线执行 `tests/renderer-ui.test.ts`（1 个文件 / 4 项测试）全部通过；`npm run typecheck` 与 `npm run build` 全部通过。对外功能清单：

- **版本与依赖规则**（`tests/version-rules.test.ts`、`tests/rules-compat.test.ts`）：官方 Mojang `version_manifest_v2` 发布版/快照筛选、继承链合并与循环检测、OS/arch/feature 规则、Maven 备用下载地址与原生库分类器、Java 主版本需求解析。
- **下载完整性与缓存**（`tests/download-integrity.test.ts`、`tests/http-redirect-security.test.ts`）：本地 HTTP 服务下 SHA-1/大小校验、`.part` 原子落盘、缓存命中、失败自动重试与取消中止、损坏文件清理、原生 DLL 提取排除规则、逐跳主机白名单与重定向安全、已安装文件完整性校验。
- **命令与路径安全**（`tests/command-path.test.ts`、`tests/paths-security.test.ts`、`tests/path-containment.test.ts`）：路径穿越/盘符/NUL/Windows 保留名拦截、实例隔离目录、完整 Java 启动参数构造、危险 JVM 参数拦截、访问令牌日志脱敏；目录统计与克隆对符号链接安全跳过而不解除防护，模组写入/下载目的路径明确拒绝符号链接与 junction。
- **CurseForge 过滤与授权**（`tests/cf-filters.test.ts`、`tests/cf-modrinth-client.test.ts`）：占位符识别、无 key 时零网络请求与 `CFKeyRequiredError`、搜索/文件参数与映射、下载 URL HTTPS 校验与作者分发授权限制、日志 URL 脱敏；Modrinth v2 公开源无需密钥。
- **CurseForge 整合包 ZIP 导入**（`tests/import-security.test.ts`、`tests/download-worker.test.ts`）：manifest 校验、zip-slip/反斜杠穿越/符号链接/缺失 manifest 拒绝、仅解压 `overrides`、任务取消与失败回滚。
- **Modrinth `.mrpack` 导入**（`tests/mrpack-import.test.ts`、`tests/mrpack-ipc.test.ts`）：离线预检（不下载、不写盘）、严格 `modrinth.index.json` 与 RFC 3986 HTTPS URL/主机白名单校验、zip-slip/压缩炸弹/重复与大小写冲突拒绝、客户端覆盖层与忽略 `server-overrides`、**默认不下载 optional 且需显式勾选**、独立目录 + 隔离 staging + SHA-1/SHA-512 校验、进度与取消、失败/取消完整回滚；导入后生成 `source: 'modrinth'` 实例并标示「待安装」，可一键安装所需 Minecraft / loader；不触发 CurseForge 请求。
- **正版账号与 IPC 合并**（`tests/auth-launch-security.test.ts`、`tests/auth-ipc.test.ts`）：微软设备码 → XBL → XSTS → Minecraft 所有权/档案校验；`authStartDevice` 不提前清除旧账号；退出登录与 Client ID 改动调用 `cancelDeviceCode(store)`（退出仍 `clearAuth`）；旧 poll 在最终有效会话边界内原子写回，防止过期轮询覆盖凭据；`src/main/index.ts` 使用 `auth.ts` 导出的 `canonicalMsVerificationUrl`，外部打开仅允许官方验证地址。
- **任务队列与实例管理**（`tests/tasks.test.ts`、`tests/tasks-reliability.test.ts`、`tests/tasks-retry-race.test.ts`、`tests/instance-config.test.ts`、`tests/instance-update.test.ts`、`tests/ipc-instance.test.ts`）：并发与进度事件、失败重试与新任务 ID、取消运行中任务、实例克隆/更新/目录统计/模组启停删除。
- **Windows x64 自动 Java 运行时**（`tests/runtime.test.ts`、`tests/runtime-ipc.test.ts`、`tests/runtime-ui.test.ts`）：仅官方 Eclipse Adoptium v3 `BinaryAssetView` 审核（HTTPS 主机/路径白名单、vendor=eclipse、Windows x64、主版本/文件名/发布标签/SHA-256 一致性）、官方大小上限与逐跳白名单下载、SHA-256 校验、安全解压（拒绝 zip-slip/符号链接/重复路径/压缩炸弹）、单一嵌套 `java.exe` 与版本/架构复验、事务式发布与回滚；`java:ensureRuntime` 仅在用户显式点击「安装托管 Java」后创建 `java` 任务，严格按 `requiredJavaMajor` 以 `{ allowNewerMajor: false }` 请求，复用已有兼容托管运行时、手工 Java 路径始终优先，任务支持进度/取消/失败且返回 `javaPath`/`JavaInfo` 直接用于设置、实例与启动；真实下载由离线微型 ZIP fixture 与模拟 inspector 替代。
- **渲染层交互**（`tests/renderer-ui.test.ts`、`tests/renderer-features.test.ts`）：显式 IPC 测试替身下首页空状态、创建实例、无凭据启动提示、明暗主题切换、下载/版本/设置页面可见、无 key 时不调用 CF 接口、`.mrpack` 预览确认（默认不选可选文件、显式勾选）与「待安装」安装入口、自动 Java 运行时显式点击才入队。

其他已实现模块：Forge/NeoForge 发现与官方 installer 调用、Java 检测（PATH / JAVA_HOME / Windows 注册表 / 常见目录 / 托管运行时）、进程日志缓冲与环形记录、CSP + `contextIsolation` + `sandbox` + Zod IPC 校验。所有认证、导入与 IPC 测试均为离线 mock，不接触真实账号或真实密钥。

---

## 7. 尚未验证 / 已知限制

请务必注意，以下内容**没有在本工作目录中实测通过**：

1. **未在真实 Windows GUI 中启动或安装**：当前开发环境为 Linux 无图形显示，Electron 窗口、CSP 注入、preload/IPC 真实联调、Windows NSIS 安装与 portable 运行均未实测成功；本仓库不宣称 Windows GUI 已可用。
2. **未成功启动 Minecraft 本体**：没有真实微软账号与有效 Client ID，也未下载真实游戏文件；无有效凭据时启动会明确提示「未登录有效的微软正版账号」。
3. **真实外部接口未验证**：微软设备码登录链（Device Code → XBL → XSTS → Minecraft）、真实 Microsoft Client ID、真实 CurseForge API key、Modrinth / Mojang / Fabric / Forge / NeoForge 以及 `.mrpack` 依赖文件的真实网络下载均未做端到端验证；所有 IPC/UI/导入集成测试均使用离线替身。
4. **自动 Java 运行时未做真机端到端验证**：`api.adoptium.net` 真实元数据、真实 Temurin Windows x64 ZIP 下载/解压、真实 `java -version` 输出及游戏进程加载均未在 Windows 真机实测；测试使用官方 schema 的微型合成 ZIP 与模拟 inspector，且未在真实 Windows GUI 中点击安装/启动。仅 Windows x64 支持该自动安装，其他平台明确禁用；启动时不会隐式下载 JRE。
5. **加载器限制**：Fabric 版本链实现较完整；Forge/NeoForge 依赖官方 installer 支持无人值守 `--installClient`，旧版 installer 可能失败，需要手动运行 installer 后在应用内点击「刷新已安装版本」。
6. **平台范围**：原生库提取与游戏命令按 Windows x64 设计；macOS / Linux 仅用于开发、测试与源码构建，不保证可启动游戏。
7. **打包与运行限制**：工作目录中已有 Electron 45.8.2 未签名 win-x64 完整免安装 ZIP（`release/StarTrail-0.1.0-win-x64-unpacked.zip`，由前序打包步骤生成并报告 CRC 校验通过）；**本轮 Java 运行时整合未重新执行打包，也未在 Windows 真机上运行该 exe**。portable/NSIS 在 Linux 上未尝试交叉构建/下载工具链（旧失败日志见 `release/pack-win-portable-failure.log`），安装程序/便携 exe 的构建与运行仍需在 Windows 主机或 CI 上验证。
8. **其他**：未做代码签名；`scripts/ui-smoke.mjs` 为跨平台的离线 Vitest + JSDOM 入口，不依赖 `playwright`，其测试仅模拟渲染层交互（包含于 `npm test`），**不代表真实 Windows GUI / Electron 启动**；设备码登录轮询仍在单个 IPC 调用中等待，可通过退出登录或变更 Client ID 取消，暂无独立的「取消登录」按钮。

---

## 8. 本工作目录实测记录（Linux 无图形环境）

| 命令 | 实际结果 |
| --- | --- |
| `npm test`（本轮 Java 运行时整合快照） | 通过：29 个文件 / 283 项测试（含 29 项运行时安全测试、9 项离线 IPC 连线测试、5 项运行时 UI 测试，以及 auth IPC、`.mrpack` IPC 与路径逃逸回归） |
| `npm run test:ui`（本轮） | 通过：`scripts/ui-smoke.mjs` 离线调用本地 Vitest，执行 `tests/renderer-ui.test.ts`（1 个文件 / 4 项测试），含 `.mrpack` 确认、待安装交互与显式 Java 运行时安装入口；无 Playwright / 浏览器 / 网络 |
| `npm run typecheck`、`npm run build`（本轮） | 通过；`dist-electron` 与 `dist-renderer` 重新生成成功 |
| `npm test`（升级前基线） | 2 项失败：`tests/instance-config.test.ts` 目录统计跳过符号链接、`tests/path-containment.test.ts` mods 外部链接；已在 `src/main/config.ts` 实际修复（先 lstat 跳过链接，再经 `resolveWithin` 严格校验），未放宽 `paths.ts`、未删改断言 |
| `npm ci --dry-run --offline`（早期记录） | 通过；当时 `package-lock.json` 与 `package.json` 依赖一致，本轮未改动依赖或锁文件 |
| `node scripts/dev.mjs --no-watch --port=5199`（早期 Electron 35 记录） | 主进程编译成功、Vite 就绪（HTTP 200）、Electron 被拉起；随后 Electron 在沙箱中因 `process_singleton_posix.cc: socket() failed: Operation not permitted (1)` 退出（SIGTRAP），脚本报告异常并清理所有子进程。**未启动 GUI**；Electron 45.8.2 下未重跑 |
| `node scripts/start.mjs`（早期 Electron 35 记录） | 生产加载路径正确，Electron 同样因沙箱禁止 Unix socket 退出（SIGTRAP），错误被如实报告且子进程清理完毕。**未启动 GUI**；Electron 45.8.2 下未重跑 |
| `npm run pack:win:dir:fallback`（第一轮 Electron 35.2.0 旧记录） | 成功（单次尝试）：`release/win-unpacked` 含 `StarTrail.exe`；完整 ZIP `release/StarTrail-0.1.0-win-x64-unpacked.zip`（82 条目，125809090 bytes，SHA256 `0a24021254b7e298611c7ee60ff45928e2bbd37f8b2bb443c1705c0bd0edf0f8`）。**未在 Windows 上运行该 exe，本轮未重新打包** |
| 免安装 ZIP 复验（第一轮旧记录，`yauzl` 逐条目 CRC） | 通过：仍为 82 条目、125809090 bytes、SHA256 `0a24021254b7e298611c7ee60ff45928e2bbd37f8b2bb443c1705c0bd0edf0f8`，含根目录 `StarTrail.exe`（199155712 bytes）；未重新下载 |
| `node scripts/pack-win.mjs --portable --no-build --fallback`（第一轮旧记录） | Linux 上未尝试交叉构建/下载；严格 allowlist 重新生成 `release/StarTrail-0.1.0-win-x64-source-bundle-fallback.zip`（107 个 allowlist 文件、131 ZIP 条目、403484 bytes、SHA256 `84627f02adf4a3f358e7e765768fc018188f529e2dd50a60f8231d0bf18b78c7`，CRC 校验通过）；ZIP 仅含固定配置与源码/测试 `.test.ts`，不含 `tests/.tmp`、`.env` 真值、凭据/token/日志/符号链接；非 Windows 可执行产物 |
| `node scripts/pack-win.mjs --portable --try-cross --fallback --timeout=120000`（第一轮旧记录） | 单次尝试后在下载 NSIS 工具链阶段超时，写入 `release/pack-win-portable-failure.log`，生成旧回退包；**未重复下载** |
| `scripts/*.mjs --help`、`node --check`、`sanitizeLogText` 脱敏检查 | 全部通过；失败日志已去除本地绝对路径、URL 查询/凭据与 token 赋值 |

> 上述结果仅证明编译、测试、脚本编排、allowlist 回退包与免安装目录 ZIP 生成/校验可用；**不能证明 Windows GUI、portable/NSIS 安装程序或 Minecraft 游戏实际启动成功**。

---

## 9. 目录结构

```text
src/main/         Electron 主进程：配置、IPC、下载、版本/加载器、认证（mc/auth.ts）、Windows x64 托管 Java 运行时（mc/runtime.ts、mc/runtime-service.ts）、CurseForge/Modrinth（含 modrinth/import.ts .mrpack）、启动器
src/preload/      受限 preload 桥（startrail.invoke）
src/renderer/     React/Vite 渲染层：首页、下载中心、版本管理、设置、日志
src/shared/       常量、类型、IPC 通道与 Zod 校验、纯 Java 版本需求规则（java.ts）
scripts/          跨平台启动、打包与离线 UI 冒烟脚本（dev / start / pack-win / generate-icon / ui-smoke）
tests/            Vitest 自动化测试（测试临时数据写入 tests/.tmp，已忽略）
.github/workflows/ci.yml  Windows 未签名构建 CI
build/            原创图标 icon.png 与 icon.ico
```

---

## 10. 许可与声明

本项目采用 [MIT License](LICENSE) 开源，依赖均为公开第三方包（见 `package.json` / `package-lock.json`）。

StarTrail 是独立开发项目，与 Mojang Studios、Microsoft、CurseForge、PCL2 或任何第三方启动器无关联，**不捆绑、不分发 Minecraft 游戏本体或任何受版权保护的游戏文件**。Minecraft 名称与相关商标归其各自权利人所有；使用正版登录与游戏下载前请遵守微软与 Mojang 的相关条款。
