# CaptureTool

**CaptureTool** 是一款使用 Rust 编写的跨平台（Windows / macOS / Android）屏幕截图工具，核心追求 **原生画质**（物理像素 1:1、HDR/广色域色彩保真、无损导出）与 **反应迅速**（常驻极轻、热键秒开、GPU 原生渲染）。

CaptureTool is a cross-platform (Windows / macOS / Android) Rust screen capture utility engineered for **native pixel-exact image quality** (HiDPI 1:1, HDR/ICC color fidelity, lossless PNG/clipboard) and **instant responsiveness** (lightweight resident tray, native GPU overlay).

## Workspace Architecture / 工作区结构

- `crates/capture-core`: 纯 Rust 跨平台核心（物理像素几何、裁剪、标注模型与光栅化、长截屏自动拼接与固定顶栏/底栏去重、HDR scRGB FP16 → SDR Filmic Tone Mapping、高速无损 PNG + `iCCP`/`sRGB` 编码、`CF_DIBV5` 编码）。
- `crates/capture-platform`: 平台原生采集与系统能力抽象。Windows 端支持 PerMonitorV2 DPI、多 GPU DXGI Desktop Duplication（HDR FP16 & SDR）、显示器 ICC 与 SDR 白点读取、DWM 真实窗口边界枚举、双格式（`PNG` + `CF_DIBV5`）无损剪贴板、以及基于 Windows Media Foundation 的原生 H.264 `.mp4` 硬件/软件录屏编码；macOS / 其他平台已预留编译接口。
- `crates/capture-overlay`: 多屏 HiDPI 原生 Direct2D GPU 选区遮罩、窗口边界与 UIA 控件自动吸附、右键智能圈选（Smart Lasso）与滚轮候选切换、放大镜取色与实时尺寸 HUD、交互式标注工具（矩形/箭头/画笔/马赛克/文字 + 滚轮调粗细/字号 + 撤销重做 + DirectWrite 原生文字烘焙）、悬浮贴图置顶（Pin to Screen）、以及区域录屏悬浮控制条（暂停/继续/停止/取消，自动防录屏穿透）。
- `crates/capture-ffi`: 面向 Android（Kotlin + UniFFI）的 FFI 导出边界。
- `apps/desktop`: 桌面端主程序（常驻系统托盘、全局热键、以及 `--info` / `--dump` / `--all` / `--copy` / `--capture-now` CLI 模式）。

## Overlay & Pin Shortcuts / 标注与贴图快捷键

选区确认前（Overlay）：
- `1` / `R`：矩形标注（Rect）
- `2` / `A`：箭头标注（Arrow）
- `3` / `B`：画笔标注（Brush）
- `4` / `M`：马赛克打码（Mosaic）
- `5` / `T`：文字标注（Text，支持中文输入法、`Shift+Enter` 换行、`Enter` 提交）
- `Ctrl+Z` / `Ctrl+Y`（或 `Ctrl+Shift+Z`）：撤销 / 重做
- 滚轮：标注工具激活时调节线宽 / 马赛克块大小 / 字号；右键智能圈选后循环切换对齐候选框（显示 `1/N`）
- 按住 `Shift` 拖框或调节选区边框：实时磁吸对齐最近的视觉边缘与窗口边界（带青色磁吸参考线）
- `P`：贴图置顶（Pin to Screen）
- `V`：区域录屏（Record Screen，导出原生 H.264 `.mp4` 到 `Pictures\CaptureTool`，悬浮控制条支持暂停/继续/停止/取消且自动排除在录制画面外）
- `L`：长截屏（滚动截图，支持自动滚动与手动滚轮拼接、自动去重固定顶栏/底栏与滚动条，完成后自动无损复制到剪贴板并保存 PNG）
- `Enter` / `Ctrl+C` / 双击选区：复制无损图到剪贴板
- `Ctrl+S`：保存 PNG 到 `Pictures\CaptureTool` 并复制
- `Esc` / 右键：逐步退出文字输入 → 退出工具 → 清除选区 → 取消截图

悬浮贴图窗口（Pin to Screen）：
- 左键拖动：跨屏移动贴图
- 滚轮：平滑缩放（20%–500%，靠近 100% 自动吸附 1:1 原尺寸）
- `Ctrl` + 滚轮：调节窗口透明度（20%–100%）
- 双击 / `Ctrl+C`：复制贴图到剪贴板；`Ctrl+S`：保存 PNG
- 右键：快捷菜单（复制 / 保存 / 重置 100% 尺寸 / 重置透明度 / 关闭）；`Esc`：关闭贴图

## Windows Installer / Windows 安装包

- **直接下载**：前往 [GitHub Releases](https://github.com/Water-W/CaptureTool/releases) 下载 `CaptureTool-Setup-v*-x64.exe`（标准安装程序，支持开始菜单、桌面快捷方式、开机自启与系统卸载）或 `CaptureTool-Portable-v*-x64.zip`（免安装绿色版）。
- **自动更新**：安装版启动后会自动在后台检测 GitHub Releases 新版本（每 6 小时复查一次），检测到新版本后自动静默升级并重启；也可随时在系统托盘右键菜单点击 **检查更新** 手动触发。
- **本地打包**：

```powershell
# 生成便携版 ZIP；若本机已安装 Inno Setup 6，同时生成 .exe 安装包
powershell -ExecutionPolicy Bypass -File installer/windows/build-installer.ps1
```

- **自动发布**：推送 `v*` 标签（如 `git tag v0.1.0 && git push origin v0.1.0`）后，GitHub Actions 会自动编译测试并发布 Windows 安装包到 GitHub Releases。

## Build & Run / 构建与运行

需要安装稳定版 Rust（Windows 需 MSVC 工具链与 Windows SDK）：

```sh
cargo build --release --workspace
cargo test --workspace

# 启动常驻托盘与全局热键（默认 Ctrl+Shift+A 触发截图）
cargo run --release -p capturetool

# 立即呼出交互式截图遮罩
cargo run --release -p capturetool -- --capture-now

# CLI 探针与无损抓屏测试
cargo run --release -p capturetool -- --info
cargo run --release -p capturetool -- --dump screenshot.png
cargo run --release -p capturetool -- --all screenshots
cargo run --release -p capturetool -- --copy
```

详细架构与跨平台演进路线见 [docs/architecture.md](docs/architecture.md)。
