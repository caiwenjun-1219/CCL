//! aria2 下载后端。
//!
//! 自己实现的八路 Range 并发够用，但比不上 aria2 的多连接 + 自动重试 + 断点续传。
//! 这里用 **RPC 模式常驻一个 aria2c 进程**，所有下载都丢给它排队 ——
//! 不是每个文件起一个 aria2c.exe，任务管理器里始终只有一个。
//!
//! 拿不到 aria2（下载失败 / 启动失败）就返回 None，调用方退回内置的 ureq 分段下载。

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

use anyhow::{anyhow, bail, Result};
use serde_json::{json, Value};

use crate::http;

/// 官方 Windows 构建，静态链接，解出来只有一个 exe。
#[cfg(target_os = "windows")]
const ARIA2_ZIP: &str =
    "https://github.com/aria2/aria2/releases/download/release-1.37.0/aria2-1.37.0-win-64bit-build1.zip";

struct Aria2 {
    child: Mutex<Child>,
    port: u16,
    secret: String,
}

static INSTANCE: OnceLock<Option<Aria2>> = OnceLock::new();
static ROOT: OnceLock<PathBuf> = OnceLock::new();

/// 启动器初始化时调一次，告诉 aria2 把 exe 放哪。
pub fn init(root: &Path) {
    let _ = ROOT.set(root.to_path_buf());
}

/// 启动器根目录，platform 模块找 Windows 版 aria2c 时用。
pub fn root_dir() -> &'static Path {
    ROOT.get().map(|p| p.as_path()).unwrap_or_else(|| Path::new("."))
}

/// 懒启动；失败过就一直返回 None，不再反复重试拖慢下载。
///
/// 配了代理时直接不用 aria2：aria2 走 HTTP 代理请求 HTTPS 会握手失败
/// （`SSL/TLS handshake failure`），改 `--proxy-method=tunnel` 也一样，
/// 而它又不支持 SOCKS5。内置的八路 Range 下载能正常穿代理，交给它更稳。
pub fn get() -> Option<&'static Aria2> {
    if crate::http::proxy_configured() {
        return None;
    }
    INSTANCE.get_or_init(|| Aria2::start().ok()).as_ref()
}

impl Aria2 {
    /// 找不到 exe 就下官方包解出来（仅 Windows）；Linux / macOS 用系统 aria2c。
    fn ensure_exe() -> Result<PathBuf> {
        if let Some(exe) = crate::platform::aria2_command() {
            return Ok(exe);
        }

        #[cfg(not(target_os = "windows"))]
        {
            bail!("系统里没有 aria2c，改用内置下载器");
        }

        #[cfg(target_os = "windows")]
        {
            let root = root_dir().to_path_buf();
            let exe = root.join("runtime").join("aria2").join("aria2c.exe");
            let dir = exe.parent().ok_or_else(|| anyhow!("路径异常"))?.to_path_buf();
            std::fs::create_dir_all(&dir)?;

            let zip_path = dir.join("aria2.zip");
            // 两兆多的包，走内置下载器就够；这里不能递归调 aria2
            http::download_direct(ARIA2_ZIP, &zip_path, 0)?;

            let file = std::fs::File::open(&zip_path)?;
            let mut zip = zip::ZipArchive::new(file)?;
            let mut done = false;
            for i in 0..zip.len() {
                let mut entry = zip.by_index(i)?;
                if !entry.name().to_ascii_lowercase().ends_with("aria2c.exe") {
                    continue;
                }
                let mut buf = Vec::new();
                std::io::Read::read_to_end(&mut entry, &mut buf)?;
                std::fs::write(&exe, buf)?;
                done = true;
                break;
            }
            let _ = std::fs::remove_file(&zip_path);
            if !done {
                bail!("压缩包里没有 aria2c.exe");
            }
            Ok(exe)
        }
    }

    fn start() -> Result<Aria2> {
        let exe = Self::ensure_exe()?;
        let port = free_port();
        // 随机口令：进程号 + 纳秒时间戳，够用且不引 rand
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let secret = format!("{:x}{:x}", std::process::id(), nanos);

        let mut cmd = Command::new(&exe);
        cmd.args([
            "--enable-rpc",
            "--rpc-listen-all=false",
            &format!("--rpc-listen-port={port}"),
            &format!("--rpc-secret={secret}"),
            // 一个任务最多 8 连接，同时跑 6 个任务：家用带宽够用又不会把路由打满
            "--split=8",
            "--max-connection-per-server=8",
            "--min-split-size=1M",
            "--max-concurrent-downloads=6",
            "--file-allocation=none",
            "--auto-file-renaming=false",
            "--allow-overwrite=true",
            "--continue=true",
            "--summary-interval=0",
            "--console-log-level=warn",
            "--disable-ipv6=true",
            // 别让 aria2 自己去读用户的全局配置
            "--no-conf=true",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .stdin(Stdio::null());

        // 不走代理：见 `get()` 的说明。要下境外源就设 CCL_PROXY，那时由内置下载器接管。

        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            // 绝不能弹黑框
            cmd.creation_flags(0x0800_0000);
        }

        let child = cmd.spawn().map_err(|e| anyhow!("启动 aria2c 失败：{e}"))?;
        let aria = Aria2 {
            child: Mutex::new(child),
            port,
            secret,
        };

        // 等 RPC 起来，最多 6 秒
        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            if aria.rpc("aria2.getVersion", vec![]).is_ok() {
                return Ok(aria);
            }
            std::thread::sleep(Duration::from_millis(120));
        }
        bail!("aria2c RPC 没起来")
    }

    fn rpc(&self, method: &str, mut params: Vec<Value>) -> Result<Value> {
        let mut all = vec![json!(format!("token:{}", self.secret))];
        all.append(&mut params);
        let body = json!({
            "jsonrpc": "2.0",
            "id": "ccl",
            "method": method,
            "params": all,
        })
        .to_string();
        let (_, text) = http::post_json(&format!("http://127.0.0.1:{}/jsonrpc", self.port), &body)?;
        let v: Value = serde_json::from_str(&text).map_err(|_| anyhow!("RPC 返回不是 JSON"))?;
        if let Some(err) = v.get("error") {
            bail!("{}", err["message"].as_str().unwrap_or("RPC 出错"));
        }
        Ok(v["result"].clone())
    }

    /// 下一个文件并等它完成。失败时把半截文件清掉，免得下次被当成"已下载"。
    fn fetch(&self, url: &str, dest: &Path) -> Result<()> {
        let dir = dest
            .parent()
            .ok_or_else(|| anyhow!("目标路径没有父目录"))?
            .to_path_buf();
        std::fs::create_dir_all(&dir)?;
        let name = dest
            .file_name()
            .and_then(|s| s.to_str())
            .ok_or_else(|| anyhow!("文件名异常"))?;

        let gid = self
            .rpc(
                "aria2.addUri",
                vec![
                    json!([url]),
                    json!({ "dir": dir.display().to_string(), "out": name }),
                ],
            )?
            .as_str()
            .unwrap_or_default()
            .to_owned();
        if gid.is_empty() {
            bail!("aria2 没返回 gid");
        }

        let started = Instant::now();
        let mut last_bytes = 0u64;
        let mut stalled = 0;
        loop {
            std::thread::sleep(Duration::from_millis(300));
            let st = self.rpc(
                "aria2.tellStatus",
                vec![
                    json!(gid),
                    json!(["status", "completedLength", "totalLength", "errorCode"]),
                ],
            )?;
            let status = st["status"].as_str().unwrap_or("");
            match status {
                "complete" => return Ok(()),
                "error" | "removed" => {
                    let code = st["errorCode"].as_str().unwrap_or("?");
                    let _ = std::fs::remove_file(dest);
                    bail!("aria2 下载失败（errorCode {code}）");
                }
                _ => {
                    let done: u64 = st["completedLength"]
                        .as_str()
                        .and_then(|s| s.parse().ok())
                        .unwrap_or(0);
                    if done > last_bytes {
                        last_bytes = done;
                        stalled = 0;
                    } else {
                        stalled += 1;
                    }
                    // 45 秒一点没动就当它挂了
                    if stalled > 150 {
                        let _ = self.rpc("aria2.forceRemove", vec![json!(gid)]);
                        let _ = std::fs::remove_file(dest);
                        bail!("aria2 下载卡住");
                    }
                    // 硬上限：单文件两小时
                    if started.elapsed() > Duration::from_secs(7200) {
                        let _ = self.rpc("aria2.forceRemove", vec![json!(gid)]);
                        bail!("aria2 下载超时");
                    }
                }
            }
        }
    }
}

/// 给内置下载器用：大文件优先交给 aria2。
pub fn try_download(url: &str, dest: &Path) -> bool {
    match get() {
        Some(aria) => aria.fetch(url, dest).is_ok(),
        None => false,
    }
}

/// 用户自己填的下载链接也走 aria2，返回保存路径。aria2 不可用时退回内置下载器。
pub fn download_to(url: &str, dir: &Path, name: &str) -> Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let dest = dir.join(name);
    match get() {
        Some(aria) => aria.fetch(url, &dest)?,
        None => http::download_direct(url, &dest, 0)?,
    }
    Ok(dest)
}

fn free_port() -> u16 {
    std::net::TcpListener::bind("127.0.0.1:0")
        .ok()
        .and_then(|l| l.local_addr().ok())
        .map(|a| a.port())
        .unwrap_or(6899)
}

/// 退出时收掉 aria2，别在后台留个进程。
pub fn shutdown() {
    if let Some(Some(aria)) = INSTANCE.get() {
        if let Ok(mut child) = aria.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}
