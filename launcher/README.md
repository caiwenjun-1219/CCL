# CCL 自研版

液态玻璃风格的 Minecraft 启动器。只负责「启动」和「补文件」，游戏本体是官方客户端。

> 0.1.0 是第一个可用的独立版本，只提供 Windows x64 构建。它和主线的 CCL 桌面端
> （Electron + XMCL）是两条线：这个更轻（单个 exe，约 10 MB），功能也少。
>
> 源码在 CCL 主仓库的 `launcher/` 目录下，发布走 `launcher-v*` 标签。

## 下载

到 [CCL Releases](https://github.com/caiwenjun-1219/CCL/releases?q=launcher) 里
`launcher-v*` 开头的那个版本下 `CCL-Launcher-<版本>-win-x64.exe`，双击就能跑，
不需要安装。旁边有同名 `.sha256` 可以核对：

```powershell
Get-FileHash .\CCL-Launcher-0.1.0-win-x64.exe -Algorithm SHA256
```

首次启动会在 exe 旁边建 `game/`，第一次启动某个版本时自动下载客户端、库和资源。
Java 没装也没关系，设置页能一键下载。

## 从源码构建

```bash
cd launcher            # 在 CCL 仓库根目录下
cargo build --release  # 产物在 launcher/target/release/ccl-launcher.exe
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

- **启动游戏**：直接拉起官方客户端，进主菜单（离线登录，不需要账号）。
- **进入服务器**：带 `--quickPlayMultiplayer` 启动，跳过菜单直接进服。
- **版本管理**：列出本地已装版本；从官方清单里下载其它版本（客户端 / 库 / 资源，八路并发）。
- **每版独立存档**：游戏目录是 `game/instances/<版本>/`，存档、选项、日志、mods 互不干扰；
  第一次建实例时会把根目录原有的 `saves`、`options.txt` 复制过来。
- **Java 自检**：启动器自带 runtime → 系统 PATH → 常见安装目录，逐层找；都没有就在设置页一键下载。
- **CCL 账号**：登录 zh.ccl.caiwenjun.top，取昵称与绑定角色；不参与游戏登录。
- **日志**：实时显示客户端 stdout/stderr，方便排查启动失败。
- **设置**：玩家名、服务器地址、内存、游戏目录、Java 运行时。

配置写在 `%APPDATA%\CCL\launcher.cfg`，账号会话在 `%APPDATA%\CCL\account.json`。

## 实现说明

- `src/launch.rs`：读 `versions/<id>/<id>.json`，按 Mojang 的规则表过滤库、替换占位符，拼出 java 命令行后 spawn。
- `src/download.rs`：官方清单 → 版本 JSON → 客户端 jar / 库 / 资源对象，已存在的文件跳过。
  清单先试 BMCLAPI 再退回 Mojang：国内直连 launchermeta 经常超时，而且走镜像时
  清单里的库和资源地址也是镜像，后续下载一起快。镜像偶发返回 200 空 body，所以按长度判断。
- `src/java.rs`：Java 探测与下载。下载源顺序是清华 Adoptium 镜像 → gh-proxy → 直连。
- `src/http.rs`：直接调用系统自带 `curl`，不引 TLS 依赖。Windows 上带 `--ssl-no-revoke`：
  schannel 的证书吊销检查在受限网络下会直接报错，跳过它不影响加密。
- `src/account.rs`：CCL 账号登录与会话保存。
- `src/glass.rs`：液态玻璃的绘制原语（渐变、柔光、噪点、描边高光）。
- `assets/backdrop.jpg`：启动器主视觉，运行时按 cover 裁切铺满窗口。
- `build.rs`：Windows 下把 `assets/icon.ico` 和版本信息嵌进 exe；找不到 `rc.exe` 时只告警，
  不让构建失败（代价是产物没有图标）。
