//! 极薄的 HTTP 封装：直接用系统自带的 curl。
//!
//! 不引 TLS 依赖，也绕开国内网络对某些库的握手问题；断点、重试都交给 curl。

use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

use anyhow::{bail, Context, Result};

/// Windows 自带的 curl 走 schannel，证书吊销检查在离线/受限网络下会直接
/// 报 `unexpected eof` 或 000。`--ssl-no-revoke` 跳过这一步，不影响加密本身。
fn ssl_flags() -> &'static [&'static str] {
    if cfg!(windows) {
        &["--ssl-no-revoke"]
    } else {
        &[]
    }
}

pub fn get_text(url: &str) -> Result<String> {
    let mut cmd = Command::new("curl");
    cmd.args(ssl_flags())
        .args(["-sS", "-L", "--fail", "--retry", "2", "-m", "60", url]);
    let out = cmd.output().context("调用 curl 失败")?;
    if !out.status.success() {
        bail!("请求失败：{}", String::from_utf8_lossy(&out.stderr).trim());
    }
    Ok(String::from_utf8_lossy(&out.stdout).into_owned())
}

/// 下载到文件；目标已存在且非空就跳过。
pub fn download(url: &str, dest: &Path, expect_size: u64) -> Result<()> {
    if let Ok(meta) = std::fs::metadata(dest) {
        if meta.len() > 0 && (expect_size == 0 || meta.len() == expect_size) {
            return Ok(());
        }
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let out = Command::new("curl")
        .args(ssl_flags())
        .args([
            "-sS", "-L", "--fail", "--retry", "3", "--retry-delay", "1", "-m", "600", "-o",
        ])
        .arg(dest)
        .arg(url)
        .output()
        .context("调用 curl 失败")?;
    if !out.status.success() {
        bail!(
            "下载失败：{}（{}）",
            dest.display(),
            String::from_utf8_lossy(&out.stderr).trim()
        );
    }
    Ok(())
}

/// POST JSON，返回 (状态码, 响应体)。
pub fn post_json(url: &str, body: &str) -> Result<(u16, String)> {
    let mut child = Command::new("curl")
        .args(ssl_flags())
        .args([
            "-sS",
            "-m",
            "30",
            "-X",
            "POST",
            "-H",
            "Content-Type: application/json",
            "--data-binary",
            "@-",
            "-w",
            "\n%{http_code}",
            url,
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("调用 curl 失败")?;

    child
        .stdin
        .as_mut()
        .context("无法写入请求体")?
        .write_all(body.as_bytes())?;

    let out = child.wait_with_output()?;
    let text = String::from_utf8_lossy(&out.stdout).into_owned();
    let (body, code) = text.rsplit_once('\n').unwrap_or(("", "0"));
    Ok((code.trim().parse().unwrap_or(0), body.to_owned()))
}
