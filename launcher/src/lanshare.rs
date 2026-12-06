//! 局域网实例传输（双向）。
//!
//! 把 `instances/<版本>` 打成一个 zip，用内置的小 HTTP 服务在局域网上发布，
//! 界面上给出二维码 —— 手机扫码就能下到存档和 mods，不用数据线、不用网盘。
//!
//! 反过来也能收：
//!   - 手机浏览器直接在网页里选 zip 上传，服务端自动解包到 `instances/`；
//!   - 启动器之间贴 `http://ip:端口/xxx.zip`，下载后解到 `instances/`。
//!
//! 只用 `std::net`，不引 web 框架：几个路由，没必要。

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
    /// 手机端从这里上传成功的次数
    pub uploads: Arc<AtomicUsize>,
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

/// 起一个 HTTP 服务：zip 挂 `/dl`，手机上传走 `POST /upload`。
pub fn serve(zip: PathBuf, name: String, game_dir: PathBuf) -> Result<Share> {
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
    let uploads = Arc::new(AtomicUsize::new(0));

    let worker = {
        let stop = stop.clone();
        let downloads = downloads.clone();
        let uploads = uploads.clone();
        let zip = zip.clone();
        let name = name.clone();
        let game_dir = game_dir.clone();
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                let Ok(stream) = conn else { continue };
                let zip = zip.clone();
                let name = name.clone();
                let downloads = downloads.clone();
                let uploads = uploads.clone();
                let game_dir = game_dir.clone();
                // 一次只服务一个连接：局域网传输，够用且省事
                let _ = handle(stream, &zip, &name, &downloads, &uploads, &game_dir);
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
        uploads,
        stop,
        worker: Some(worker),
    })
}

/// 一次 HTTP 请求：方法、路径、头、正文。
struct Request {
    method: String,
    path: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl Request {
    fn header(&self, key: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(key))
            .map(|(_, v)| v.as_str())
    }
}

/// 读完整请求（含 body）。上传的 zip 可能几十 MB，必须按 Content-Length 读完。
fn read_request(stream: &mut TcpStream) -> Result<Request> {
    stream.set_read_timeout(Some(Duration::from_secs(30)))?;
    let mut raw = Vec::with_capacity(4096);
    let mut chunk = [0u8; 16 * 1024];
    let head_end;
    loop {
        let n = stream.read(&mut chunk)?;
        if n == 0 {
            bail!("连接提前关闭");
        }
        raw.extend_from_slice(&chunk[..n]);
        if let Some(pos) = find_bytes(&raw, b"\r\n\r\n") {
            head_end = pos + 4;
            break;
        }
        if raw.len() > 64 * 1024 {
            bail!("请求头过大");
        }
    }

    let head = String::from_utf8_lossy(&raw[..head_end]);
    let mut lines = head.split("\r\n");
    let request_line = lines.next().unwrap_or_default();
    let mut parts = request_line.split_whitespace();
    let method = parts.next().unwrap_or("GET").to_owned();
    let path = parts.next().unwrap_or("/").to_owned();
    let headers: Vec<(String, String)> = lines
        .filter_map(|l| l.split_once(':'))
        .map(|(k, v)| (k.trim().to_owned(), v.trim().to_owned()))
        .collect();

    let len = headers
        .iter()
        .find(|(k, _)| k.eq_ignore_ascii_case("content-length"))
        .and_then(|(_, v)| v.parse::<usize>().ok());
    let chunked = headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("transfer-encoding") && v.to_ascii_lowercase().contains("chunked"));
    // 浏览器上传大文件时可能带 Expect: 100-continue，先回一句让它继续发
    if headers
        .iter()
        .any(|(k, v)| k.eq_ignore_ascii_case("expect") && v.to_ascii_lowercase().contains("100-continue"))
    {
        let _ = stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n");
    }

    let mut body = Vec::new();
    let mut pending = if raw.len() > head_end { raw[head_end..].to_vec() } else { Vec::new() };
    if let Some(len) = len {
        while pending.len() < len {
            let n = stream.read(&mut chunk)?;
            if n == 0 {
                break;
            }
            pending.extend_from_slice(&chunk[..n]);
        }
        body.extend_from_slice(&pending[..len.min(pending.len())]);
    } else if chunked {
        // chunked: [size in hex]\r\n[data]\r\n ... 0\r\n\r\n
        loop {
            while find_bytes(&pending, b"\r\n").is_none() {
                let n = stream.read(&mut chunk)?;
                if n == 0 {
                    return Ok(Request { method, path, headers, body });
                }
                pending.extend_from_slice(&chunk[..n]);
            }
            let eol = find_bytes(&pending, b"\r\n").unwrap();
            let size_text = String::from_utf8_lossy(&pending[..eol]);
            let size = usize::from_str_radix(size_text.split(';').next().unwrap_or("0").trim(), 16)
                .map_err(|_| anyhow!("chunked 长度解析失败"))?;
            pending.drain(..eol + 2);
            if size == 0 {
                break;
            }
            while pending.len() < size + 2 {
                let n = stream.read(&mut chunk)?;
                if n == 0 {
                    break;
                }
                pending.extend_from_slice(&chunk[..n]);
            }
            body.extend_from_slice(&pending[..size.min(pending.len())]);
            if pending.len() >= size + 2 {
                pending.drain(..size + 2);
            } else {
                break;
            }
        }
    }

    Ok(Request { method, path, headers, body })
}

fn find_bytes(hay: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() || hay.len() < needle.len() {
        return None;
    }
    hay.windows(needle.len()).position(|w| w == needle)
}

fn handle(
    mut stream: TcpStream,
    zip: &Path,
    name: &str,
    downloads: &Arc<AtomicUsize>,
    uploads: &Arc<AtomicUsize>,
    game_dir: &Path,
) -> Result<()> {
    let req = match read_request(&mut stream) {
        Ok(r) => r,
        Err(_) => return Ok(()),
    };
    let path = req.path.split('?').next().unwrap_or("/");

    let range = req
        .header("range")
        .and_then(|v| v.split('=').nth(1))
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

    if path == "/upload" && req.method == "POST" {
        let result = handle_upload(&req, game_dir);
        let ok = result.is_ok();
        let msg = match result {
            Ok(s) => s,
            Err(e) => format!("上传失败：{}", html_escape(&format!("{e:#}"))),
        };
        if ok {
            uploads.fetch_add(1, Ordering::Relaxed);
        }
        let body = upload_result_html(&msg, ok);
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

/// 解析 multipart/form-data，返回 (文件名, 内容) 列表。按字节处理，不碰编码。
fn parse_multipart(body: &[u8], boundary: &str) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let delim = format!("--{boundary}");
    let mut rest = body;
    loop {
        let Some(start) = find_bytes(rest, delim.as_bytes()) else { break };
        let after = &rest[start + delim.len()..];
        if after.starts_with(b"--") {
            break; // 结尾分隔符
        }
        // 分隔符后是 CRLF，然后到 \r\n\r\n 之间是这个 part 的头
        let after = after.strip_prefix(b"\r\n").unwrap_or(after);
        let Some(head_end) = find_bytes(after, b"\r\n\r\n") else { break };
        let head = String::from_utf8_lossy(&after[..head_end]);
        let filename = head.lines().find_map(|l| {
            let (k, v) = l.split_once(':')?;
            if !k.trim().eq_ignore_ascii_case("content-disposition") {
                return None;
            }
            v.split(';').find_map(|seg| {
                let seg = seg.trim();
                let raw = seg.strip_prefix("filename=")?;
                Some(raw.trim().trim_matches('"').to_owned())
            })
        });
        let data_start = head_end + 4;
        let data_after = &after[data_start..];
        // 找下一个 \r\n--boundary 作为本 part 数据结尾
        let next_delim = format!("\r\n{delim}");
        let end = find_bytes(data_after, next_delim.as_bytes())
            .or_else(|| find_bytes(data_after, delim.as_bytes()))
            .unwrap_or(data_after.len());
        if let Some(name) = filename {
            if !name.is_empty() {
                out.push((name, data_after[..end].to_vec()));
            }
        }
        rest = &data_after[end..];
        if rest.is_empty() {
            break;
        }
    }
    out
}

/// 手机上传：zip 解到 instances/，其他文件存到 instances/_上传/。
fn handle_upload(req: &Request, game_dir: &Path) -> Result<String> {
    let content_type = req.header("content-type").unwrap_or_default();
    let boundary = content_type
        .split(';')
        .find_map(|seg| seg.trim().strip_prefix("boundary="))
        .map(|b| b.trim().trim_matches('"'))
        .ok_or_else(|| anyhow!("不是 multipart 表单"))?;
    let files = parse_multipart(&req.body, boundary);
    if files.is_empty() {
        bail!("没收到文件");
    }

    let dest = game_dir.join("instances");
    std::fs::create_dir_all(&dest)?;
    let mut notes = Vec::new();

    for (filename, bytes) in files {
        let safe = sanitize(&filename);
        let tmp = std::env::temp_dir().join("ccl-share").join("upload").join(&safe);
        if let Some(parent) = tmp.parent() {
            std::fs::create_dir_all(parent)?;
        }
        std::fs::write(&tmp, &bytes)?;

        if safe.to_ascii_lowercase().ends_with(".zip") {
            let file = std::fs::File::open(&tmp)?;
            match unzip_into(file, &dest) {
                Ok(dir) => {
                    notes.push(format!("<b>{}</b> → 实例 {}", html_escape(&safe), html_escape(&dir)));
                }
                Err(e) => {
                    let _ = std::fs::remove_file(&tmp);
                    notes.push(format!("<b>{}</b> 解包失败：{}", html_escape(&safe), html_escape(&e.to_string())));
                }
            }
        } else {
            let inbox = dest.join("_上传");
            std::fs::create_dir_all(&inbox)?;
            let target = inbox.join(&safe);
            std::fs::write(&target, &bytes)?;
            notes.push(format!("<b>{}</b> → instances/_上传/", html_escape(&safe)));
        }
        let _ = std::fs::remove_file(&tmp);
    }
    Ok(format!("上传完成：{}", notes.join("<br>")))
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
<p>整包下载后解压到 <code>game/instances/</code><br>也可以把手机里的实例 zip 传回电脑</p>
<a href="/dl">下载 {safe} 实例包</a>
<form method="post" action="/upload" enctype="multipart/form-data" style="margin-top:14px">
<label style="display:block;padding:15px;border-radius:13px;font-size:15px;font-weight:600;
color:#fff;background:rgba(255,255,255,.09);border:1px dashed rgba(127,180,255,.55);cursor:pointer">
选择 zip / 文件
<input type="file" name="file" multiple style="display:none" onchange="this.form.submit()">
</label>
</form>
<div class="hint">zip 自动解到 instances/，其他文件存入 instances/_上传/<br>
同一 Wi-Fi 下才能访问 · 传输完记得在启动器里停止分享</div>
</div></body></html>"#
    )
}

fn upload_result_html(msg: &str, ok: bool) -> String {
    format!(
        r#"<!doctype html><html lang="zh-CN"><head><meta charset="utf-8">
<meta name="viewport" content="width=device-width,initial-scale=1"><title>上传结果 · CCL</title>
<style>*{{box-sizing:border-box}}
body{{margin:0;min-height:100vh;display:flex;align-items:center;justify-content:center;
background:#0d1015;color:#e8edf5;font-family:-apple-system,BlinkMacSystemFont,"Segoe UI","PingFang SC",sans-serif}}
.card{{width:min(92vw,420px);padding:34px 28px;border-radius:20px;text-align:center;
background:linear-gradient(160deg,rgba(255,255,255,.09),rgba(255,255,255,.03));border:1px solid rgba(255,255,255,.10)}}
h1{{margin:0 0 12px;font-size:20px}} p{{color:#9fb0c6;font-size:13px;line-height:1.7}}
a{{display:inline-block;margin-top:18px;padding:12px 26px;border-radius:12px;color:#fff;text-decoration:none;
background:linear-gradient(180deg,#2b8bff,#1370f3)}}</style></head>
<body><div class="card"><h1>{}</h1><p>{}</p><a href="/">返回</a></div></body></html>"#,
        if ok { "上传成功" } else { "上传失败" },
        msg
    )
}

// ---------------------------------------------------------------- 接收

/// 把一个 zip 解到 `instances/`，返回新实例目录。上传、URL 接收、P2P 共用。
pub fn import_zip<R: Read + Seek>(reader: R, dest: &Path) -> Result<String> {
    unzip_into(reader, dest)
}

fn unzip_into<R: Read + Seek>(reader: R, dest: &Path) -> Result<String> {
    let mut za = zip::ZipArchive::new(reader).context("不是有效的 zip 包")?;
    let mut top: Option<String> = None;
    for i in 0..za.len() {
        let mut entry = za.by_index(i)?;
        // enclosed_name 会挡掉 ../ 这类越界路径
        let Some(rel) = entry.enclosed_name() else {
            continue;
        };
        if top.is_none() {
            top = rel.components().next().map(|c| c.as_os_str().to_string_lossy().to_string());
        }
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
    let name = top.ok_or_else(|| anyhow!("压缩包里没有内容"))?;
    if !dest.join(&name).is_dir() {
        bail!("解压后没找到实例目录");
    }
    Ok(name)
}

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
    let name = unzip_into(file, &dest)?;
    let _ = std::fs::remove_file(&tmp);
    Ok(dest.join(name))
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

        let share = serve(zip, "26.3".to_owned(), base.join("src")).unwrap();
        eprintln!("分享地址 {}", share.url());

        // 首页能打开，且带上传表单
        let page = crate::http::get_text(&format!("http://127.0.0.1:{}/", share.port)).unwrap();
        assert!(page.contains("26.3"), "首页没有实例名");
        assert!(page.contains("/dl"), "首页没有下载入口");
        assert!(page.contains("/upload"), "首页没有上传入口");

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

        // 手机端 multipart 上传一个 zip，自动解回实例
        let boundary = "----ccltestboundary";
        let mut multipart = Vec::new();
        multipart.extend_from_slice(format!("--{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"back.zip\"\r\nContent-Type: application/zip\r\n\r\n").as_bytes());
        let mut packed = Vec::new();
        {
            let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut packed));
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("back/notes.txt", opts).unwrap();
            std::io::Write::write_all(&mut zw, b"from-phone").unwrap();
            zw.finish().unwrap();
        }
        multipart.extend_from_slice(&packed);
        multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let upload = crate::http::post_bytes(
            &format!("http://127.0.0.1:{}/upload", share.port),
            format!("multipart/form-data; boundary={boundary}").as_str(),
            &multipart,
        )
        .expect("上传请求失败");
        assert!(upload.contains("上传完成"), "上传没成功: {upload}");
        assert!(upload.contains("back"), "没有解包记录");
        let uploaded = base.join("src").join("instances").join("back").join("notes.txt");
        assert_eq!(
            std::fs::read(&uploaded).unwrap_or_else(|e| panic!("上传文件没落盘 {}: {e}", uploaded.display())),
            b"from-phone".to_vec(),
            "手机上传的文件没解到实例目录"
        );
        assert_eq!(share.uploads.load(Ordering::Relaxed), 1);

        // 二维码能生成
        let (w, m) = qr_matrix(&share.url()).expect("二维码生成失败");
        assert!(w > 10 && m.len() == w * w);

        drop(share);
        let _ = std::fs::remove_dir_all(&base);
    }
}
