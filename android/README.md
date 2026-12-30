# CCL 启动器 · Android

[![License: MITNC-1.0](https://img.shields.io/badge/License-MITNC--1.0-red.svg)](LICENSE)

参考 FCL / Pojav 的启动链路做的 Android 端：版本 JSON 解析、依赖下载、classpath
拼装、参数替换都是 Kotlin 实现；真正跑游戏时在**当前进程内创建 JVM**，不 spawn
`java` 进程 —— 和 FCL 的 `VMLauncher` / `jre_launcher.c` 同一套机制。

## 目录

```
app/src/main/java/top/caiwenjun/ccllauncher/
  MainActivity.kt                 界面：版本 / 用户名 / JRE 路径 / 服务器
  launch/VersionResolver.kt       inheritsFrom 继承链
  launch/GameInstaller.kt         版本清单 -> JSON / jar / libraries / assets
  launch/LaunchArguments.kt       classpath + JVM / 游戏参数（参考 FCL）
  launch/JvmLauncher.kt           JNI 接口
app/src/main/cpp/jre_launcher.c   dlopen libjvm.so + JNI_CreateJavaVM + main()
```

## 构建

```bash
cd android
gradle assembleDebug        # 产物 app/build/outputs/apk/debug/app-debug.apk
```

Gradle 8.14+ / JDK 17+ / Android SDK 35 / NDK 27。工程只编 `arm64-v8a`，
x86 模拟器只能验 UI，跑不了游戏。

## 运行前必须准备 JRE

APK **不包含** JVM 和渲染库。FCL 能跑游戏靠的是 Pojav 维护的 Android 运行时包，
里面有 `libjvm.so`、`libawt_*`、打过补丁的 LWJGL（android natives）、ANGLE/VirGL。
因为体积和许可证原因，这些不随 CCL 仓库分发。

1. 从 PojavLauncher 的 release 取 JRE 运行时包（arm64），解压到手机，例如
   `/sdcard/ccl/jre/`；
2. 确认目录里能看到 `libjvm.so`；
3. 在启动器「JRE 目录」填这个路径；
4. 点「补全文件」下客户端，再点「启动」。

LWJGL 的 android natives 需要放进 `game/libraries/` 并带 `natives-android`
classifier（FCL 的分发里已有）；没有的话只会报 `FindClass` / `UnsatisfiedLinkError`，
这属于运行时缺失，不是参数生成的问题。

「查看参数」按钮会在日志里打印完整命令行，方便和 FCL 的启动参数对照排查。

## 许可证

[`MITNC-1.0`](LICENSE)（MIT + NO CLAUDE），与 `launcher/` 桌面端一致。
