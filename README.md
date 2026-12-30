# CCL · Cwj Craft Launcher

Minecraft 启动器，两条产品线：

- **桌面端（主线）**：基于 **Electron + Vue（XMCL 内核）**，Windows / macOS / Linux 三端同源，另有 Android 版。功能齐全 —— 实例管理、模组双源、联机大厅、账号中心都在这里。
- **自研版**：`launcher/` 目录下从零用 **Rust + egui** 写的轻量启动器，单文件免安装（约 10 MB），只做「启动」和「补文件」，游戏本体仍是官方客户端。桌面端覆盖 Windows / Linux / macOS，另有 `android/` 下参考 FCL 启动链路的 Android 版。

> 早期用 Tauri 2 + React 写的 1.0.x 版本（PCL2 / HMCL / 原版三套界面）已于 2026-11-27 从 `main` 移除，源码可在该日期之前的提交里找回；安装包仍保留在 Releases。

## 下载

### 桌面端（主线）

| 平台 | 文件 |
|---|---|
| Windows x64 | `CCL-<版本>-win-x64-setup.exe` |
| macOS Intel | `ccl-<版本>-x64.dmg` |
| macOS Apple Silicon | `ccl-<版本>-arm64.dmg` |
| Linux x64 / arm64 | `ccl-<版本>-x64.AppImage`、`ccl-<版本>-arm64.AppImage`（或对应 `tar.xz`） |
| Android arm64 / x86_64 | `CCL-<版本>-android-arm64.apk`、`CCL-<版本>-android-x86_64.apk`（在 [CCL-Android](https://github.com/caiwenjun-1219/CCL-Android/releases) 仓库） |

### 自研版

| 平台 | 文件 |
|---|---|
| Windows x64 | `CCL-Launcher-<版本>-win-x64.exe`（免安装，双击即用） |
| Linux x64 | `CCL-Launcher-<版本>-linux-x64.tar.gz` |
| macOS x64 / arm64 | `CCL-Launcher-<版本>-macos-<架构>.zip` |
| Android arm64 | `android/` 下的 Kotlin 工程；JRE 运行时另备（见 `android/README.md`） |

自研版的发布标签是 `launcher-v*`，和主线的 `v*` 分开：<https://github.com/caiwenjun-1219/CCL/releases?q=launcher>

自研版（`launcher/` 与 `android/`）采用 [`MITNC-1.0`](launcher/LICENSE)（MIT + NO CLAUDE）；主线桌面端沿用上游 MIT 许可（`desktop/LICENSE`）。

- Releases：<https://github.com/caiwenjun-1219/CCL/releases>
- 官网：<https://ccl.caiwenjun.top>
- 论坛：<http://caiwenjuncraftlauncher.free.mbbs.cc>

下载链接统一走加速反代 `https://zh.ccl.caiwenjun.top/dl/gh/<owner>/<repo>/releases/download/<tag>/<file>`，国内直连可用且支持 `Range` 断点续传。

## 功能

| 模块 | 说明 |
|---|---|
| 账户 | 微软正版（设备码）、**第三方皮肤站（LittleSkin / 自定义 Yggdrasil）**、离线模式 |
| 游戏 | 原版 / Fabric / Quilt / Forge / NeoForge，Java 自动匹配，多实例隔离 |
| 模组 | Modrinth + CurseForge 双源、一键安装、整合包导入导出 |
| 联机 | Campfire 房间码 |
| 更新 | 内置检查 + 公告，三端 CI 统一出包 |

## 仓库结构

```
CCL/
├── desktop/                    # Electron 桌面端（pnpm workspace）
│   ├── xmcl-keystone-ui/       # Vue 前端
│   ├── xmcl-electron-app/      # 主进程 / 打包脚本（build.ts + electron-builder）
│   ├── xmcl-runtime/           # 启动器运行时（账户、实例、启动）
│   └── packages/               # @xmcl/* 底层库（user / install / modrinth…）
├── launcher/                   # 自研版启动器桌面端（Rust + egui）
│   └── src/platform.rs         # 三平台差异收拢（路径 / 规则 / natives / Java / aria2）
├── android/                    # 自研版 Android 端（Kotlin + JNI，参考 FCL 启动链路）
├── website/                    # 官网静态站（Python 生成 + wrangler 部署）
├── cloud-worker/               # 早期 Tauri 版的云控后端（Cloudflare Worker，现网仍在跑）
└── .github/workflows/          # desktop-{linux,mac,win} / launcher-release
```

## 构建

### 本地

前置：Node.js 22+、pnpm 11、各平台原生构建工具（Windows 需 VS BuildTools，mac 需 Xcode CLT）。

```bash
cd desktop
pnpm install
pnpm run --prefix xmcl-keystone-ui build          # 渲染进程

# 打当前平台安装包（Linux 可用 CCL_LINUX_TARGETS 裁剪目标）
RELEASE=true CCL_PLATFORM=win CCL_ARCH=x64 pnpm run --prefix xmcl-electron-app build
```

产物落在 `desktop/xmcl-electron-app/build/output/`。`node_datachannel` 是原生模块，**不能跨平台交叉打包**，Windows / macOS / Linux 必须在各自系统上构建。

### CI 发布

推 `v*` tag 会同时触发三条流水线，产物自动挂到同名 Release：

```bash
git tag v2.1.2 && git push origin v2.1.2
```

也可以手动 `workflow_dispatch`，填 `ref` 与 `release_tag` 只跑单端。顺序上先建好 Release（草稿即可）再推 tag，否则 `gh release upload` 找不到目标。

### 自研版

前置：Rust 1.8x+ 和 MSVC 工具链（`winres` 需要 `rc.exe`，VS BuildTools 自带）。

```bash
cd launcher
cargo build --release            # 产物 launcher/target/release/ccl-launcher.exe
```

发布：推 `launcher-v*` 标签，`launcher-windows` 流水线自动出 Windows 包并挂到 Release。

```bash
git tag launcher-v0.1.0 && git push origin launcher-v0.1.0
```

注意前缀不能省 —— 直接用 `v0.1.0` 会和桌面端主线版本号撞车。

## 官网

```bash
cd website
python build.py
cp index.html dist/index.html
npx wrangler deploy
```

## 数据目录

- Windows：`%APPDATA%\CCL`
- macOS：`~/Library/Application Support/CCL`
- Linux：`~/.config/CCL`

自研版额外用 `launcher.cfg`（玩家名、内存、Java 路径等）和 `account.json`（账号会话），也在同一目录；游戏本体和存档放在 exe 旁边的 `game/`。

## 许可

`desktop/` 源自 [XMCL](https://github.com/Voxelum/x-minecraft-launcher)（MIT），CCL 的改动同样以 MIT 发布；随包分发的 Campfire 为 GPL-3.0。

`launcher/` 是独立编写的原创代码，不包含 XMCL 的任何部分，同样以 MIT 发布。
