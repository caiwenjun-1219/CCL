//! 平台抽象：把桌面三平台的差异集中在这里。
//!
//! Minecraft 官方 JSON 用的是自己的一套命名（`osx` 而不是 `macos`，
//! `x86_64` 而不是 `amd64`），别和 Rust / Adoptium 的命名混了。
//! macOS 的 arm64 机器跑的是官方 x86_64 natives（靠 Rosetta），
//! 所以 MC 侧仍报 x86_64，只有下载 JRE 时才用 aarch64。

use std::path::{Path, PathBuf};
use std::process::Command;

#[cfg(target_os = "windows")]
pub const OS_NAME: &str = "windows";
#[cfg(target_os = "linux")]
pub const OS_NAME: &str = "linux";
#[cfg(any(target_os = "macos", target_os = "ios"))]
pub const OS_NAME: &str = "osx";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos", target_os = "ios")))]
pub const OS_NAME: &str = "unknown";

// 官方版本 JSON 里只有 x86 / x86_64 两种 arch
#[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
pub const MC_ARCH: &str = "x86_64";
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
pub const MC_ARCH: &str = "x86";

#[cfg(target_os = "windows")]
pub const CLASSPATH_SEP: &str = ";";
#[cfg(not(target_os = "windows"))]
pub const CLASSPATH_SEP: &str = ":";

#[cfg(target_os = "windows")]
pub const JAVA_EXE: &str = "java.exe";
#[cfg(not(target_os = "windows"))]
pub const JAVA_EXE: &str = "java";

/// 用系统默认程序打开文件或网址；Windows 用 explorer 不带窗口地转交。
pub fn open(target: &str) {
    #[cfg(target_os = "windows")]
    let opener = "explorer";
    #[cfg(target_os = "linux")]
    let opener = "xdg-open";
    #[cfg(target_os = "macos")]
    let opener = "open";
    #[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
    let opener = "xdg-open";
    let _ = Command::new(opener).arg(target).spawn();
}

pub fn open_path(path: &Path) {
    open(&path.to_string_lossy());
}

pub fn native_classifier() -> &'static str {
    match OS_NAME {
        "windows" => "natives-windows",
        "linux" => "natives-linux",
        "osx" => "natives-osx",
        _ => "natives-linux",
    }
}

// ---------------------------------------------------------------- Java 安装

/// Adoptium API 的 os 参数。
#[cfg(target_os = "windows")]
pub const ADOPTIUM_OS: &str = "windows";
#[cfg(target_os = "linux")]
pub const ADOPTIUM_OS: &str = "linux";
#[cfg(target_os = "macos")]
pub const ADOPTIUM_OS: &str = "mac";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub const ADOPTIUM_OS: &str = "linux";

/// Adoptium API 的 arch 参数。macOS arm64 下载原生 aarch64 JRE。
#[cfg(target_arch = "aarch64")]
pub const ADOPTIUM_ARCH: &str = "aarch64";
#[cfg(not(target_arch = "aarch64"))]
pub const ADOPTIUM_ARCH: &str = "x64";

/// 镜像目录用的架构名，和 API 一致。
pub const JDK_DIR_ARCH: &str = ADOPTIUM_ARCH;
/// 镜像目录用的系统名。
#[cfg(target_os = "windows")]
pub const JDK_DIR_OS: &str = "windows";
#[cfg(target_os = "linux")]
pub const JDK_DIR_OS: &str = "linux";
#[cfg(target_os = "macos")]
pub const JDK_DIR_OS: &str = "mac";
#[cfg(not(any(target_os = "windows", target_os = "linux", target_os = "macos")))]
pub const JDK_DIR_OS: &str = "linux";

/// Adoptium 只有 macOS 发 tar.gz，Windows / Linux 是 zip。
#[cfg(target_os = "macos")]
pub const JDK_ARCHIVE_EXT: &str = "tar.gz";
#[cfg(not(target_os = "macos"))]
pub const JDK_ARCHIVE_EXT: &str = "zip";

/// 系统 PATH 里查 java 用的命令。
#[cfg(target_os = "windows")]
pub const WHICH: &str = "where";
#[cfg(not(target_os = "windows"))]
pub const WHICH: &str = "which";

/// 常见 JDK 安装位置。Windows 读环境变量，Linux 扫 /usr/lib/jvm，
/// macOS 扫 JavaVirtualMachines 里的 Home 目录。
pub fn java_bases() -> Vec<PathBuf> {
    let mut bases = Vec::new();

    if cfg!(target_os = "windows") {
        for var in ["ProgramFiles", "ProgramFiles(x86)", "LOCALAPPDATA"] {
            let Ok(root) = std::env::var(var) else { continue };
            let root = PathBuf::from(root);
            bases.push(root.join("Java"));
            bases.push(root.join("Eclipse Adoptium"));
            bases.push(root.join("Microsoft"));
            bases.push(root.join("BellSoft"));
            bases.push(root.join("Programs").join("Eclipse Adoptium"));
            bases.push(root.join("Programs").join("Microsoft"));
            bases.push(root.join("Zulu"));
        }
    }

    if cfg!(target_os = "linux") {
        for dir in ["/usr/lib/jvm", "/usr/java", "/opt/java", "/opt/jdk"] {
            bases.push(PathBuf::from(dir));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            bases.push(home.join(".sdkman/candidates/java"));
            bases.push(home.join(".jdks"));
        }
    }

    if cfg!(target_os = "macos") {
        for dir in [
            "/Library/Java/JavaVirtualMachines",
            "/System/Library/Java/JavaVirtualMachines",
        ] {
            bases.push(PathBuf::from(dir));
        }
        if let Some(home) = std::env::var_os("HOME") {
            let home = PathBuf::from(home);
            bases.push(home.join("Library/Java/JavaVirtualMachines"));
        }
    }

    bases
}

/// macOS 的 JDK 包里 java 在 `Contents/Home/bin/java`；其它平台是 `bin/java`。
pub fn java_bin_in(dir: &Path) -> PathBuf {
    let direct = dir.join("bin").join(JAVA_EXE);
    if direct.is_file() || !cfg!(target_os = "macos") {
        return direct;
    }
    dir.join("Contents/Home/bin").join(JAVA_EXE)
}

/// 解压 Java 安装包。Windows 用 tar / PowerShell，Unix 用 unzip / tar。
pub fn expand_archive(archive: &Path, dest: &Path) -> anyhow::Result<()> {
    if cfg!(target_os = "windows") {
        let out = Command::new("tar")
            .arg("-xf")
            .arg(archive)
            .arg("-C")
            .arg(dest)
            .output()
            .context("调用 tar 失败")?;
        if out.status.success() {
            return Ok(());
        }
        let ps = format!(
            "Expand-Archive -LiteralPath '{}' -DestinationPath '{}' -Force",
            archive.display(),
            dest.display()
        );
        let out = Command::new("powershell")
            .args(["-NoProfile", "-NonInteractive", "-Command", &ps])
            .output()
            .context("调用 PowerShell 失败")?;
        if !out.status.success() {
            anyhow::bail!("解压失败：{}", String::from_utf8_lossy(&out.stderr).trim());
        }
        return Ok(());
    }

    // Linux: zip 用 unzip，tar.gz 用 tar；两者互为兜底（GNU tar 不认 zip，
    // 但 macOS 的 bsdtar 认，python3 也能解 zip）。
    let flag = if JDK_ARCHIVE_EXT == "tar.gz" { "-xzf" } else { "-xf" };
    let out = Command::new("tar")
        .args([flag, &archive.to_string_lossy(), "-C", &dest.to_string_lossy()])
        .output();
    if out.map(|o| o.status.success()).unwrap_or(false) {
        return Ok(());
    }
    let out = Command::new("python3")
        .args(["-m", "zipfile", "-e", &archive.to_string_lossy(), &dest.to_string_lossy()])
        .output();
    if out.map(|o| o.status.success()).unwrap_or(false) {
        return Ok(());
    }
    anyhow::bail!("解压 {} 失败：系统里找不到可用的 unzip / tar / python3", archive.display())
}

use anyhow::Context;

// ---------------------------------------------------------------- aria2

/// Windows 用下载好的静态 exe；Linux / macOS 直接用系统包管理器装的 aria2c，
/// 找不到就返回 None，调用方退回内置八路 Range 下载（功能不缺，只是慢一点）。
pub fn aria2_command() -> Option<PathBuf> {
    #[cfg(target_os = "windows")]
    {
        let root = crate::aria2::root_dir();
        let exe = root.join("runtime").join("aria2").join("aria2c.exe");
        if exe.is_file() {
            return Some(exe);
        }
        None
    }
    #[cfg(not(target_os = "windows"))]
    {
        let out = Command::new("which").arg("aria2c").output().ok()?;
        if !out.status.success() {
            return None;
        }
        let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
        p.is_file().then_some(p)
    }
}
