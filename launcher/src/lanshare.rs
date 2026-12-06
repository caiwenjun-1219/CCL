//! 局域网实例传输。
//!
//! 把 `instances/<版本>` 打成一个 zip，用内置的小 HTTP 服务在局域网上发布，
//! 界面上给出二维码 —— 手机扫码就能下到存档和 mods，不用数据线、不用网盘。
//!
//! 反过来也能收：贴一个 `http://ip:端口/xxx.zip`，下载后解到 `instances/`。
//!
//! 只用 `std::net`，不引 web 框架：就两个路由，没必要。

use std::io::{Read, Seek, SeekFrom, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

/// 超过这个大小的文件直接存，不压缩 —— jar 本身已经是压缩包，再 deflate 纯浪费时间。
const STORE_ABOVE: u64 = 4 * 1024 * 1024;

// ---------------------------------------------------------------- 打包

/// 打包进度：已完成文件数 / 总数，以及当前阶段。
#[derive(Default)]
pub struct PackProgress {
    pub done: AtomicUsize,
    pub total: AtomicUsize,
    pub bytes: AtomicU64,
}

impl PackProgress {
    pub fn ratio(&self) -> f32 {
        let total = self.total.load(Ordering::Relaxed);
        if total == 0 {
            return 0.0;
        }
        self.done.load(Ordering::Relaxed) as f32 / total as f32
    }
}

fn collect(dir: &Path, base: &Path, out: &mut Vec<(PathBuf, PathBuf)>) -> Result<()> {
    for entry in std::fs::read_dir(dir)? {
        let entry = entry?;
        let path = entry.path();
        let rel = path
            .strip_prefix(base)
            .map_err(|_| anyhow!("路径不在实例目录内"))?
            .to_path_buf();
        if path.is_dir() {
            collect(&path, base, out)?;
        } else if path.is_file() {
            out.push((path, rel));
        }
    }
    Ok(())
}

/// 把实例目录打成 zip，返回文件路径。zip 里带一层实例名目录，解压即得原结构。
pub fn pack(instance_dir: &Path, name: &str, prog: &Arc<PackProgress>) -> Result<PathBuf> {
    let mut files = Vec::new();
    collect(instance_dir, instance_dir, &mut files)?;
    prog.total.store(files.len(), Ordering::Relaxed);

    let dir = std::env::temp_dir().join("ccl-share");
    std::fs::create_dir_all(&dir)?;
    let zip_path = dir.join(format!("{name}.zip"));
    let _ = std::fs::remove_file(&zip_path);

    let file = std::fs::File::create(&zip_path)
        .with_context(|| format!("无法创建 {}", zip_path.display()))?;
    let mut zw = zip::ZipWriter::new(file);

    for (abs, rel) in files {
        let size = std::fs::metadata(&abs).map(|m| m.len()).unwrap_or(0);
        let method = if size > STORE_ABOVE {
            zip::CompressionMethod::Stored
        } else {
            zip::CompressionMethod::Deflated
        };
        let opts = zip::write::SimpleFileOptions::default()
            .compression_method(method)
            .unix_permissions(0o644);

        let entry_name = format!("{}/{}", name, rel.to_string_lossy().replace('\\', "/"));
        zw.start_file(entry_name, opts)?;
        let mut src = std::fs::File::open(&abs)?;
        std::io::copy(&mut src, &mut zw)?;

        prog.done.fetch_add(1, Ordering::Relaxed);
        prog.bytes.fetch_add(size, Ordering::Relaxed);
    }

    zw.finish()?;
    Ok(zip_path)
}

// ---------------------------------------------------------------- 发布

/// 一个正在跑的分享。丢掉时自动停掉服务、删掉临时 zip。
pub struct Share {
    pub ip: String,
    pub port: u16,
    pub name: String,
    pub zip: PathBuf,
    pub size: u64,
    pub downloads: Arc<AtomicUsize>,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Share {
    pub fn url(&self) -> String {
        format!("http://{}:{}/", self.ip, self.port)
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        // accept 循环是阻塞的，连自己一下把它叫醒
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
        let _ = std::fs::remove_file(&self.zip);
    }
}

/// 起一个只读的 HTTP 服务，把 zip 挂在 `/dl` 上。
pub fn serve(zip: PathBuf, name: String) -> Result<Share> {
    // 调试时可以钉死端口，方便用 curl 直接验证
    let want_port: u16 = std::env::var("CCL_SHARE_PORT")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let listener = TcpListener::bind(("0.0.0.0", want_port)).context("绑定端口失败")?;
    let port = listener.local_addr()?.port();
    let size = std::fs::metadata(&zip)?.len();
    let stop = Arc::new(AtomicBool::new(false));
    let downloads = Arc::new(AtomicUsize::new(0));

    let worker = {
        let stop = stop.clone();
        let downloads = downloads.clone();
        let zip = zip.clone();
        let name = name.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = conn else { continue };
                let zip = zip.clone();
                let name = name.clone();
                let downloads = downloads.clone();
                // 一次只服务一个连接：局域网传输，够用且省事
                let _ = handle(stream, &zip, &name, &downloads);
            }
        })
    };

    Ok(Share {
        ip: local_ip(),
        port,
        name,
        zip,
        size,
        downloads,
        stop,
        worker: Some(worker),
    })
}

fn handle(
    mut stream: TcpStream,
    zip: &Path,
    name: &str,
    downloads: &Arc<AtomicUsize>,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut buf = [0u8; 2048];
    let n = stream.read(&mut buf)?;
    if n == 0 {
        return Ok(());
    }
    let head = String::from_utf8_lossy(&buf[..n]).to_string();
    let mut lines = head.lines();
    let request = lines.next().unwrap_or_default();
    let mut parts = request.split_whitespace();
    let _method = parts.next().unwrap_or("GET");
    let path = parts.next().unwrap_or("/");

    // 只认一个 Range 头，够断点续传用
    let range = lines
        .find(|l| l.to_ascii_lowercase().starts_with("range:"))
        .and_then(|l| l.split('=').nth(1).map(str::to_owned))
        .and_then(|v| {
            let mut it = v.split('-');
            let start = it.next()?.trim().parse::<u64>().ok()?;
            let end = it.next().and_then(|s| s.trim().parse::<u64>().ok());
            Some((start, end))
        });

    if path == "/" || path.starts_with("/index") {
        let body = index_html(name);
        let _ = stream.write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                body.len()
            )
            .as_bytes(),
        );
        let _ = stream.write_all(body.as_bytes());
        return Ok(());
    }

    if path.starts_with("/dl") {
        downloads.fetch_add(1, Ordering::Relaxed);
        return send_file(&mut stream, zip, name, range);
    }

    let body = "<!doctype html><meta charset=utf-8><p>404";
    let _ = stream.write_all(
        format!(
            "HTTP/1.1 404 Not Found\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
            body.len(),
            body
        )
        .as_bytes(),
    );
    Ok(())
}

fn send_file(
    stream: &mut TcpStream,
    zip: &Path,
    name: &str,
    range: Option<(u64, Option<u64>)>,
) -> Result<()> {
    let mut file = std::fs::File::open(zip)?;
    let total = file.metadata()?.len();
    let filename = format!("{}.zip", sanitize(name));

    let (start, end) = match range {
        Some((s, e)) => (s.min(total.saturating_sub(1)), e.unwrap_or(total - 1).min(total - 1)),
        None => (0, total.saturating_sub(1)),
    };
    if total == 0 {
        bail!("空文件");
    }
    let len = end - start + 1;

    let header = if range.is_some() {
        format!(
            "HTTP/1.1 206 Partial Content\r\nContent-Type: application/zip\r\nContent-Range: bytes {start}-{end}/{total}\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\nContent-Disposition: attachment; filename*=UTF-8''{}\r\nConnection: close\r\n\r\n",
            url_encode(&filename)
        )
    } else {
        format!(
            "HTTP/1.1 200 OK\r\nContent-Type: application/zip\r\nContent-Length: {len}\r\nAccept-Ranges: bytes\r\nContent-Disposition: attachment; filename*=UTF-8''{}\r\nConnection: close\r\n\r\n",
            url_encode(&filename)
        )
    };
    stream.write_all(header.as_bytes())?;

    file.seek(SeekFrom::Start(start))?;
    let mut left = len;
    let mut chunk = vec![0u8; 256 * 1024];
    while left > 0 {
        let want = left.min(chunk.len() as u64) as usize;
        let n = file.read(&mut chunk[..want])?;
        if n == 0 {
            break;
        }
        if stream.write_all(&chunk[..n]).is_err() {
            // 手机端取消下载是常事，不当错误
            return Ok(());
        }
        left -= n as u64;
    }
    let _ = stream.flush();
    Ok(())
}

fn index_html(name: &str) -> String {
    let safe = html_escape(name);
    format!(
        r#"<!doctype html>
<html lang="zh-CN"><head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1">
<title>{safe} · CCL 实例传输</title>
<style>
*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;
background:#0d1015;color:#e8edf5;
font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC","Microsoft YaHei",sans-serif}}
.card{{width:min(92vw,420px);padding:34px 28px;border-radius:20px;
background:linear-gradient(160deg,rgba(255,255,255,.09),rgba(255,255,255,.03));
border:1px solid rgba(255,255,255,.10);text-align:center}}
.tag{{display:inline-block;padding:5px 12px;border-radius:999px;font-size:12px;
background:rgba(19,112,243,.16);color:#7fb4ff;border:1px solid rgba(19,112,243,.35)}}
h1{{margin:16px 0 6px;font-size:21px;font-weight:600;word-break:break-all}}
p{{margin:0 0 24px;color:#8f9bb0;font-size:13px;line-height:1.6}}
a{{display:block;padding:15px;border-radius:13px;text-decoration:none;font-size:15px;font-weight:600;
color:#fff;background:linear-gradient(180deg,#2b8bff,#1370f3);
box-shadow:0 8px 24px rgba(19,112,243,.35)}}
a:active{{transform:scale(.985)}}
.hint{{margin-top:20px;font-size:11.5px;color:#66707f;line-height:1.7}}
</style></head>
<body><div class="card">
<span class="tag">CCL 局域网传输</span>
<h1>{safe}</h1>
<p>整包下载后解压到 <code>game/instances/</code><br>或者用启动器「传输」页直接接收</p>
<a href="/dl">下载实例压缩包</a>
<div class="hint">同一 Wi-Fi 下才能访问 · 传输完记得在启动器里停止分享</div>
</div></body></html>"#
    )
}

// ---------------------------------------------------------------- 接收

/// 从 URL 下载 zip 并解到 `instances/`，返回新实例目录。
pub fn receive(url: &str, game_dir: &Path) -> Result<PathBuf> {
    let tmp = std::env::temp_dir().join("ccl-share").join("incoming.zip");
    if let Some(dir) = tmp.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let _ = std::fs::remove_file(&tmp);

    crate::http::download_direct(url, &tmp, 0).context("下载失败")?;
    let dest = game_dir.join("instances");
    std::fs::create_dir_all(&dest)?;

    let file = std::fs::File::open(&tmp)?;
    let mut za = zip::ZipArchive::new(file).context("不是有效的 zip 包")?;
    for i in 0..za.len() {
        let mut entry = za.by_index(i)?;
        // enclosed_name 会挡掉 ../ 这类越界路径
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        let out = dest.join(&rel);
        if entry.is_dir() {
            std::fs::create_dir_all(&out)?;
            continue;
        }
        if let Some(parent) = out.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let mut f = std::fs::File::create(&out)?;
        std::io::copy(&mut entry, &mut f)?;
    }

    // 顶层目录就是实例名
    let name = za
        .by_index(0)
        .ok()
        .and_then(|e| e.enclosed_name())
        .and_then(|p| p.components().next().map(|c| c.as_os_str().to_owned()))
        .map(|s| s.to_string_lossy().to_string())
        .ok_or_else(|| anyhow!("压缩包里没有内容"))?;

    let _ = std::fs::remove_file(&tmp);
    let dir = dest.join(name);
    if !dir.is_dir() {
        bail!("解压后没找到实例目录");
    }
    Ok(dir)
}

// ---------------------------------------------------------------- 小工具

/// 局域网 IP：连一个外网地址让系统挑出口网卡，不真的发包。
pub fn local_ip() -> String {
    std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| {
            s.connect("223.5.5.5:80")?;
            s.local_addr()
        })
        .map(|a| a.ip().to_string())
        .unwrap_or_else(|_| "127.0.0.1".to_owned())
}

/// 二维码点阵：返回 (边长, 点阵)，true 表示黑块。
pub fn qr_matrix(text: &str) -> Option<(usize, Vec<bool>)> {
    let code = qrcode::QrCode::new(text.as_bytes()).ok()?;
    let width = code.width();
    let colors = code.to_colors();
    Some((width, colors.into_iter().map(|c| c == qrcode::Color::Dark).collect()))
}

fn sanitize(name: &str) -> String {
    name.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' => '_',
            c => c,
        })
        .collect()
}

fn url_encode(s: &str) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_serve_receive() {
        let base = std::env::temp_dir().join("ccl-lanshare-test");
        let _ = std::fs::remove_dir_all(&base);
        let inst = base.join("src").join("instances").join("26.3");
        std::fs::create_dir_all(inst.join("saves")).unwrap();
        std::fs::write(inst.join("saves").join("level.dat"), b"hello-level").unwrap();
        std::fs::write(inst.join("options.txt"), b"fov:70").unwrap();
        std::fs::create_dir_all(inst.join("mods")).unwrap();
        std::fs::write(inst.join("mods").join("a.jar"), vec![7u8; 1000]).unwrap();

        let prog = Arc::new(PackProgress::default());
        let zip = pack(&inst, "26.3", &prog).unwrap();
        let size = std::fs::metadata(&zip).unwrap().len();
        assert!(size > 0, "zip 是空的");
        assert_eq!(prog.done.load(Ordering::Relaxed), 3);

        let share = serve(zip, "26.3".to_owned()).unwrap();
        eprintln!("分享地址 {}", share.url());

        // 首页能打开
        let page = crate::http::get_text(&format!("http://127.0.0.1:{}/", share.port)).unwrap();
        assert!(page.contains("26.3"), "首页没有实例名");
        assert!(page.contains("/dl"), "首页没有下载入口");

        // 收回来
        let dest = base.join("dst");
        std::fs::create_dir_all(&dest).unwrap();
        let out = receive(&format!("http://127.0.0.1:{}/dl", share.port), &dest).unwrap();
        assert!(out.join("saves").join("level.dat").is_file(), "level.dat 丢了");
        assert_eq!(
            std::fs::read(out.join("options.txt")).unwrap(),
            b"fov:70".to_vec()
        );
        assert!(out.join("mods").join("a.jar").is_file());

        // 二维码能生成
        let (w, m) = qr_matrix(&share.url()).expect("二维码生成失败");
        assert!(w > 10 && m.len() == w * w);

        drop(share);
        let _ = std::fs::remove_dir_all(&base);
    }
}
