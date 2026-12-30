# CCL 自研版

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](LICENSE)

液态玻璃风格的 Minecraft 启动器。只负责「启动」和「补文件」，游戏本体是官方客户端。

> 0.3.0 是当前版本（补齐 Linux / macOS / Android），提供 Windows x64、Linux x64、
> macOS x64 / arm64 四个构建，另有单独的 Android 工程。它和主线的 CCL 桌面端（Electron + XMCL）是两条线：
> 这个更轻（单个可执行文件，约 10 MB），功能也少。
>
> 源码在 CCL 主仓库的 `launcher/` 目录下，发布走 `launcher-v*` 标签。

## 下载

到 [CCL Releases](https://github.com/caiwenjun-1219/CCL/releases?q=launcher) 里
`launcher-v*` 开头的版本，按系统挑一个：

| 系统 | 文件 | 用法 |
|---|---|---|
| Windows 10/11 x64 | `CCL-Launcher-<版本>-win-x64.exe` | 双击运行，免安装 |
| Linux x64 | `CCL-Launcher-<版本>-linux-x64.tar.gz` | 解压后 `./CCL-Launcher-*` |
| macOS x64 / arm64 | `CCL-Launcher-<版本>-macos-<架构>.zip` | 解压后运行；首次需右键打开 |

旁边有同名 `.sha256` 可以核对：

```bash
# Windows (PowerShell)
Get-FileHash .\CCL-Launcher-0.3.0-win-x64.exe -Algorithm SHA256

# Linux / macOS
sha256sum CCL-Launcher-0.3.0-linux-x64.tar.gz
shasum -a 256 CCL-Launcher-0.3.0-macos-arm64.zip
```

首次启动会在程序旁边建 `game/`，第一次启动某个版本时自动下载客户端、库和资源。
Java 没装也没关系，设置页能一键下载（Windows / Linux 是 zip，macOS 是 tar.gz，
都来自 Adoptium）。

平台差异只有两处：Linux / macOS 的 aria2 加速优先用系统里的 `aria2c`
（`apt install aria2` / `brew install aria2`），没装就自动退回内置多线程下载；
macOS 的窗口和链接用系统 `open` 打开，其余逻辑四端共用。

## 从源码构建

```bash
cd launcher            # 在 CCL 仓库根目录下
cargo build --release  # 产物在 launcher/target/release/ccl-launcher[.exe]
```

Linux 需要先装 X11 / Wayland 头文件：

```bash
sudo apt install pkg-config libx11-dev libxrandr-dev libxi-dev \
  libxcursor-dev libxkbcommon-dev libwayland-dev libudev-dev
```

## 运行

```bash
cargo run
```

首次运行前需要保证目录结构：

```
launcher/
├─ game/                     # 游戏目录（官方 .minecraft 结构）
│  ├─ versions/26.3/
│  ├─ libraries/
│  └─ assets/
└─ runtime/jdk-25/           # 内置 Java 25
```

`game/` 里没有的版本可以在「版本」页点下载，启动器会按官方 JSON 补齐客户端、库和资源。
也可以用环境变量 `CCL_GAME_DIR` 指定别处的游戏目录，用 `CCL_JAVA` 指定 Java。

找不到 Java 不用自己装：设置页会显示「未找到」，点「下载 Java」自动拉一个 Temurin JRE
到 `runtime/jdk-25`（走清华镜像，实测 15 MB/s）。

## 功能

- **启动游戏**：直接拉起官方客户端；登录了账号就是正版身份，没登录则离线启动。
- **进入服务器**：带 `--quickPlayMultiplayer` 启动，跳过菜单直接进服。
- **版本管理**：列出本地已装版本；从官方清单里下载其它版本（客户端 / 库 / 资源，八路并发）。
- **每版独立存档**：游戏目录是 `game/instances/<版本>/`，存档、选项、日志、mods 互不干扰；
  第一次建实例时会把根目录原有的 `saves`、`options.txt` 复制过来。
- **Java 自检**：启动器自带 runtime → 系统 PATH → 常见安装目录，逐层找；都没有就在设置页一键下载。
- **账号登录**：两种都支持，登录后进游戏用的是真凭据，不是离线名字。
  - **CCL 账号**：网页端凭据 + 游戏内 yggdrasil 凭据一次拿齐，启动时自动下载并挂上
    `authlib-injector`，游戏认自家登录服，皮肤和 UUID 都跟网页端一致。
  - **微软账号**：device code 授权（浏览器输 8 位码，不碰密码），再换
    Xbox Live → XSTS → Minecraft 凭据，`--userType msl` 由官方验证，可进正版服。
  - 微软的 refresh token 会存下来，24 小时过期后自动续期，不用每次重登。
- **局域网传输（双向）**：把某个实例（存档 / mods / 配置）打包后在本机起一个 HTTP 服务，
  界面上给出二维码 —— 手机连同一 Wi-Fi 扫码打开页面，点按钮直接下载实例包，
  也可以从手机选 zip 回传，服务端自动解到 `game/instances/`；非 zip 文件放进
  `instances/_上传/`。启动器之间还能贴链接接收。传输完点「停止分享」，临时包自动删。
- **P2P 联机**：按 XMCL 的联机协议语义实现。房主在游戏里「对局域网开放」后把端口填进
  联机页开房间，房间码发给朋友；朋友贴进来加入，本机自动起一个 TCP 代理并向
  Minecraft 的 LAN 组播地址广播，对方的世界会出现在「多人游戏 → 局域网」列表里。
  同一条连接还能直接互传 mod / 存档 zip（64 KiB 分块 + sha1 校验），zip 自动解包。
  局域网内开箱即用；跨网时主机需要在路由器上转发房间端口。
- **日志**：实时显示客户端 stdout/stderr，方便排查启动失败。
- **设置**：玩家名、服务器地址、内存、游戏目录、Java 运行时。

配置写在 `%APPDATA%\CCL\launcher.cfg`，账号会话在 `%APPDATA%\CCL\account.json`。

## 实现说明

- `src/launch.rs`：读 `versions/<id>/<id>.json`，按 Mojang 的规则表过滤库、替换占位符，拼出 java 命令行后 spawn。
- `src/download.rs`：官方清单 → 版本 JSON → 客户端 jar / 库 / 资源对象，已存在的文件跳过。
  清单先试 BMCLAPI 再退回 Mojang：国内直连 launchermeta 经常超时，而且走镜像时
  清单里的库和资源地址也是镜像，后续下载一起快。镜像偶发返回 200 空 body，所以按长度判断。
- `src/java.rs`：Java 探测与下载。下载源顺序是清华 Adoptium 镜像 → gh-proxy → 直连。
- `src/http.rs`：进程内 `ureq` + rustls，不再每次下载都起一个 `curl.exe`。大文件按
  `Range` 切八段并发，段文件留着可续传；下载前先问服务器要真实长度（清单里的 `size`
  可能是旧的，按它切段会把 jar 中央目录切掉）。`CCL_PROXY=http://127.0.0.1:7897` 走代理。
- `src/account.rs`：CCL 账号登录（网页端 + yggdrasil）、会话保存、authlib-injector 下载。
- `src/microsoft.rs`：微软账号 device code 授权与 XBL / XSTS / Minecraft 三层换票。
- `src/lanshare.rs`：局域网传输。只用 `std::net` 起一个 HTTP 服务：`/` 给手机一个
  下载 + 上传页，`/dl` 支持 Range 断点续传，`POST /upload` 按字节解析 multipart
  （兼容 chunked），zip 解到 `instances/`。zip 里带一层实例名目录，接收端解压即得
  原结构；路径走 `enclosed_name` 校验，挡掉 `../` 越界。
- `src/p2p.rs`：P2P 联机内核。TCP 长连接承载房间握手、LAN 消息（与 XMCL 的
  `{"type":"lan","payload":{...}}` 同形）和文件分块；客人端起本地 TCP 代理 +
  UDP 组播 Minecraft LAN 包 `[MOTD][AD]port[/AD]`，把远端世界伪装成本地 LAN。
  文件走同一连接，64 KiB 分块 + sha1 校验，不引 WebRTC 栈。
  二维码用 `qrcode` 生成点阵，直接画成方块，不经过图片。
- `src/glass.rs`：液态玻璃的绘制原语（渐变、柔光、噪点、描边高光）。
- `assets/backdrop.jpg`：启动器主视觉，运行时按 cover 裁切铺满窗口。
- `build.rs`：Windows 下把 `assets/icon.ico` 和版本信息嵌进 exe；找不到 `rc.exe` 时只告警，
  不让构建失败（代价是产物没有图标）。

## 许可证

[`MITNC-1.0`](LICENSE)（MIT + NO CLAUDE）：MIT 条款对所有人开放，但明确排除 Anthropic, PBC
及其关联方、代表其行事的人员与 Claude 系列爬虫 / 训练 / 评测系统，并保留文本与数据挖掘权利。
属于 source-available 许可，非 OSI 开源许可；第三方依赖沿用各自原有的许可证。
