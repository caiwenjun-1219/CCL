//! Java 运行时：找得到就用，找不到就下一个。
//!
//! 优先级：环境变量 → 启动器自带的 runtime/ → 系统 PATH → 常见安装目录。
//! 都找不到时，从 Adoptium 拉一个 JRE 解压到 runtime/jdk-<major>，
//! 之后就和自带的一样用。

use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

use anyhow::{Context, Result};

use crate::download::Progress;

const ADOPTIUM_API: &str = "https://api.adoptium.net/v3";

/// 找一个能用的 java。`major` 只用于挑目录名，不做严格版本校验。
pub fn detect(root: &Path) -> Option<PathBuf> {
    if let Ok(p) = std::env::var("CCL_JAVA") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }

    // 启动器自带：runtime/jdk-25 优先，其次任意 jdk-*
    let preferred = crate::platform::java_bin_in(&root.join("runtime").join("jdk-25"));
    if preferred.is_file() {
        return Some(preferred);
    }
    if let Ok(rd) = std::fs::read_dir(root.join("runtime")) {
        let mut found: Vec<PathBuf> = rd
            .flatten()
            .map(|e| crate::platform::java_bin_in(&e.path()))
            .filter(|p| p.is_file())
            .collect();
        found.sort();
        if let Some(last) = found.pop() {
            return Some(last);
        }
    }

    // 系统 PATH
    if let Some(p) = from_path() {
        return Some(p);
    }

    // 常见安装位置
    for base in install_bases() {
        if let Some(p) = newest_under(&base) {
            return Some(p);
        }
    }

    None
}

/// 读 `java -version` 的第一行，压缩成「OpenJDK 25.0.5」这种短标签。
pub fn describe(java: &Path) -> String {
    let out = Command::new(java).arg("-version").output();
    let Ok(out) = out else {
        return "无法执行".to_owned();
    };
    let text = if out.stderr.is_empty() {
        String::from_utf8_lossy(&out.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let line = text.lines().next().unwrap_or("").trim();
    if line.is_empty() {
        return "版本未知".to_owned();
    }

    // 形如：openjdk version "25.0.5" 2025-10-21
    let brand = if line.starts_with("openjdk") {
        "OpenJDK"
    } else if line.starts_with("java") {
        "Java"
    } else {
        "Java"
    };
    match line.split('"').nth(1) {
        Some(ver) if !ver.is_empty() => format!("{brand} {ver}"),
        _ => line.chars().take(30).collect(),
    }
}

/// 下载并解压一个 JRE 到 `runtime/jdk-<major>`，返回 java 路径。
pub fn install(root: &Path, major: u32, prog: Arc<Progress>) -> Result<PathBuf> {
    let target = root.join("runtime").join(format!("jdk-{major}"));
    let ready = crate::platform::java_bin_in(&target);
    if ready.is_file() {
        return Ok(ready);
    }

    let tmp = root.join("runtime").join(format!(".download-{major}"));
    std::fs::create_dir_all(&tmp)?;

    prog.set_stage("获取 Java 下载地址");
    let url = resolve_url(major)?;
    let archive = tmp.join(format!("jre.{}", crate::platform::JDK_ARCHIVE_EXT));

    prog.set_stage("下载 Java 运行时");
    download_with_mirror(&url, major, &archive).with_context(|| "下载 Java 失败")?;

    prog.set_stage("解压 Java 运行时");
    let out = tmp.join("unpacked");
    let _ = std::fs::remove_dir_all(&out);
    std::fs::create_dir_all(&out)?;
    crate::platform::expand_archive(&archive, &out)?;

    // Adoptium 的包里是一层带版本号的目录，找它（macOS 的 java 在 Contents/Home 下）
    let mut top = None;
    for entry in std::fs::read_dir(&out)?.flatten() {
        let p = entry.path();
        if p.is_dir() && crate::platform::java_bin_in(&p).is_file() {
            top = Some(p);
            break;
        }
    }
    let top = top.context("解压后没找到 Java 目录")?;

    if target.is_dir() {
        let _ = std::fs::remove_dir_all(&target);
    }
    std::fs::rename(&top, &target).with_context(|| "移动到 runtime 失败")?;
    let _ = std::fs::remove_dir_all(&tmp);

    if !ready.is_file() {
        anyhow::bail!("安装后仍找不到 {}", ready.display());
    }
    Ok(ready)
}

/// 问 Adoptium 要当前版本的包地址。直接拼 `.../binary/latest/...` 也能跳转，
/// 但那要跟一次 302，不如直接问 JSON 拿最终地址，好判断是不是 GitHub。
fn resolve_url(major: u32) -> Result<String> {
    let api = format!(
        "{ADOPTIUM_API}/assets/latest/{major}/hotspot?architecture={}&image_type=jre&os={}&vendor=eclipse",
        crate::platform::ADOPTIUM_ARCH,
        crate::platform::ADOPTIUM_OS
    );
    let text = crate::http::get_text(&api)?;
    let v: serde_json::Value = serde_json::from_str(&text).context("Adoptium 返回的不是 JSON")?;
    v.get(0)
        .and_then(|x| x.pointer("/binary/package/link"))
        .and_then(serde_json::Value::as_str)
        .map(str::to_owned)
        .context("Adoptium 响应里没有下载地址")
}

/// 下载源顺序：清华镜像 → gh-proxy → 直连。
///
/// 实测本机直连 github.com 一个字节都下不来，gh-proxy 只有 27 KB/s（58 MB 要半小时），
/// 清华的 Adoptium 镜像能跑满带宽，所以放最前面。文件名和上游一致，直接从 URL 尾部取。
fn download_with_mirror(url: &str, major: u32, dest: &Path) -> Result<()> {
    let mut candidates: Vec<String> = Vec::new();
    if let Some(name) = url.rsplit('/').next().filter(|n| n.contains(".zip") || n.contains(".tar.gz")) {
        candidates.push(format!(
            "https://mirrors.tuna.tsinghua.edu.cn/Adoptium/{major}/jre/{}/{}/{name}",
            crate::platform::JDK_DIR_ARCH,
            crate::platform::JDK_DIR_OS
        ));
    }
    if url.contains("github.com") {
        candidates.push(format!("https://gh-proxy.com/{url}"));
    }
    candidates.push(url.to_owned());

    let mut last = None;
    for candidate in candidates {
        match crate::http::download(&candidate, dest, 0) {
            Ok(()) => return Ok(()),
            Err(e) => {
                let _ = std::fs::remove_file(dest);
                last = Some(e);
            }
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("没有可用的下载源")))
}

fn from_path() -> Option<PathBuf> {
    let out = Command::new(crate::platform::WHICH).arg("java").output().ok()?;
    if !out.status.success() {
        return None;
    }
    let text = String::from_utf8_lossy(&out.stdout);
    let first = text.lines().next()?.trim();
    if first.is_empty() {
        return None;
    }
    let p = PathBuf::from(first);
    p.is_file().then_some(p)
}

fn install_bases() -> Vec<PathBuf> {
    crate::platform::java_bases()
}

/// 在一个父目录里找带 bin/java 的子目录，取名字排序最大的那个（通常是新版本）。
fn newest_under(base: &Path) -> Option<PathBuf> {
    let rd = std::fs::read_dir(base).ok()?;
    let mut found: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| crate::platform::java_bin_in(p).is_file())
        .collect();
    found.sort();
    found.pop()
}
