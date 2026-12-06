//! HTTP 封装：纯 Rust（ureq + rustls）。
//!
//! 早先直接调系统 curl，好处是零 TLS 依赖、能绕开 schannel 的证书吊销检查，
//! 但八路并发下载会同时起八个 curl.exe，任务管理器里一片进程，进程启动开销也不小。
//! 现在换成进程内连接池：同一个 agent 复用连接，线程再多也只有自己的 socket。
//!
//! rustls 自带 webpki 根证书，不走 Windows 证书吊销检查，顺带解决了
//! 受限网络下 `unexpected eof` 的老问题。

use std::path::Path;
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};

fn agent() -> ureq::Agent {
    let mut builder = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        // 单次读超时：大文件边下边读，不会因为总时长超限被掐断
        .timeout_read(Duration::from_secs(60))
        .redirects(6);

    // 只认显式的 CCL_PROXY，不自动读系统代理：国内镜像走代理反而绕远路。
    // LabyMod 的 CDN 和 Forge 的官方 maven 在国内经常连不上，需要时才开。
    if let Some(url) = proxy_url() {
        if let Ok(proxy) = ureq::Proxy::new(&url) {
            builder = builder.proxy(proxy);
        }
    }
    builder.build()
}

fn proxy_url() -> Option<String> {
    std::env::var("CCL_PROXY").ok().filter(|s| !s.trim().is_empty())
}

/// 有没有配代理。aria2 用不了代理，配了就得换内置下载器。
pub fn proxy_configured() -> bool {
    proxy_url().is_some()
}

/// 取文本。LabyMod 的 CDN 偶尔在 TLS 握手阶段直接断开
/// （`tls connection init failed: unexpected end of file`），单发必挂，重试即可。
pub fn get_text(url: &str) -> Result<String> {
    let mut last = None;
    for attempt in 0..4 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(350 * attempt as u64));
        }
        match agent().get(url).call() {
            Ok(res) => return res.into_string().context("读取响应失败"),
            Err(ureq::Error::Status(code, _)) => last = Some(anyhow!("HTTP {code}")),
            Err(e) => last = Some(anyhow!(e)),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("请求失败")).context(url.to_owned()))
}

/// 探测远端真实字节数。
///
/// 清单里的 `size` 字段不可全信：LabyMod 主 jar 声明 43 859 494，实际 43 859 507，
/// 按声明值切段会少掉 13 字节，拼出来的 zip 中央目录被截断（游戏加载时才炸）。
/// 所以大文件下载前先问服务器要一次真实长度。
fn remote_size(url: &str) -> Option<u64> {
    let res = agent().get(url).set("Range", "bytes=0-0").call().ok()?;
    if let Some(total) = res
        .header("Content-Range")
        .and_then(|cr| cr.rsplit('/').next())
        .and_then(|s| s.trim().parse::<u64>().ok())
    {
        return Some(total);
    }
    if res.status() == 200 {
        return res
            .header("Content-Length")
            .and_then(|s| s.trim().parse::<u64>().ok());
    }
    None
}

/// 下载到文件；目标已存在且大小对得上就跳过。
/// 先写 `.part` 再改名，中途失败不会留下一个看起来完整的半截文件。
pub fn download(url: &str, dest: &Path, expect_size: u64) -> Result<()> {
    // 大文件先对齐真实长度，清单里的 size 可能是旧的
    let size = if expect_size == u64::MAX {
        // 调试钩子用：不信任调用方给的任何长度
        remote_size(url).unwrap_or(0)
    } else if expect_size > 8 * 1024 * 1024 {
        remote_size(url).unwrap_or(expect_size)
    } else {
        expect_size
    };

    if let Ok(meta) = std::fs::metadata(dest) {
        if meta.len() > 0 && (size == 0 || meta.len() == size) {
            return Ok(());
        }
    }
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }

    // 4 MB 以上先交给 aria2：多连接 + 自动重试，比这里的八路 Range 稳。
    // aria2 不可用或失败就往下走，用内置的分段下载兜底。
    if size > 4 * 1024 * 1024 && crate::aria2::try_download(url, dest) {
        if let Ok(meta) = std::fs::metadata(dest) {
            if size == 0 || meta.len() == size {
                return Ok(());
            }
        }
        let _ = std::fs::remove_file(dest);
    }

    download_direct(url, dest, size)
}

/// 不走 aria2 的下载：分段并发 → 单连接重试。aria2 自己的安装包也用它。
pub fn download_direct(url: &str, dest: &Path, size: u64) -> Result<()> {
    if let Some(dir) = dest.parent() {
        std::fs::create_dir_all(dir)?;
    }

    // 大文件单连接很吃亏：LabyMod 主 jar 44 MB，海外 CDN 单连接只有几十 KB/s。
    // 按 Range 切八段并发，服务端不支持 Range 时会整体退回单连接。
    if size > 8 * 1024 * 1024 {
        if let Ok(()) = download_chunked(url, dest, size) {
            return Ok(());
        }
    }

    let mut last = None;
    for attempt in 0..3 {
        if attempt > 0 {
            std::thread::sleep(Duration::from_millis(400 * attempt as u64));
        }
        match fetch_to(url, dest, size) {
            Ok(()) => return Ok(()),
            Err(e) => last = Some(e),
        }
    }
    Err(last
        .unwrap_or_else(|| anyhow!("下载失败"))
        .context(format!("下载失败：{}", dest.display())))
}

/// 按字节区间并发下载，全部到齐后拼成一个文件。
///
/// 分三轮：每轮只补还没下完的段，段文件一直留着。LabyMod 的 CDN 单段经常
/// 几百 KB 就卡住，一次失败就删掉重来会把已经下好的 40 MB 全废掉。
fn download_chunked(url: &str, dest: &Path, size: u64) -> Result<()> {
    const PARTS: u64 = 8;
    let chunk = size.div_ceil(PARTS);
    let span = |i: u64| {
        let start = i * chunk;
        let end = ((i + 1) * chunk).min(size) - 1;
        (start, end)
    };

    for round in 0..4 {
        if round > 0 {
            std::thread::sleep(Duration::from_millis(600 * round as u64));
        }
        let mut handles = Vec::new();
        for i in 0..PARTS {
            let (start, end) = span(i);
            if start >= size {
                break;
            }
            let part = dest.with_extension(format!("part{i}"));
            let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
            if have >= end - start + 1 {
                continue; // 这段已经齐了
            }
            let url = url.to_owned();
            handles.push(std::thread::spawn(move || fetch_range(&url, &part, start, end)));
        }
        if handles.is_empty() {
            break;
        }
        for h in handles {
            let _ = h.join();
        }
    }

    // 有一段落没齐就报错；段文件保留，下次运行接着续传
    for i in 0..PARTS {
        let (start, end) = span(i);
        if start >= size {
            break;
        }
        let part = dest.with_extension(format!("part{i}"));
        let have = std::fs::metadata(&part).map(|m| m.len()).unwrap_or(0);
        if have != end - start + 1 {
            bail!("分段 {i} 未下完（{have}/{}）", end - start + 1);
        }
    }

    // 拼装
    let mut out = std::fs::File::create(dest)?;
    for i in 0..PARTS {
        let part = dest.with_extension(format!("part{i}"));
        if !part.is_file() {
            continue;
        }
        let mut f = std::fs::File::open(&part)?;
        std::io::copy(&mut f, &mut out)?;
        let _ = std::fs::remove_file(&part);
    }
    std::io::Write::flush(&mut out).ok();
    drop(out);

    // 长度对不上说明有段没下全，宁可报错也不要留一个坏文件
    let got = std::fs::metadata(dest)?.len();
    if got != size {
        let _ = std::fs::remove_file(dest);
        bail!("下载不完整：{got}/{size} 字节");
    }
    Ok(())
}

/// 下载单个字节区间到段文件；已下部分自动续传。
fn fetch_range(url: &str, part: &Path, start: u64, end: u64) -> Result<()> {
    let want = end - start + 1;
    let have = std::fs::metadata(part).map(|m| m.len()).unwrap_or(0);
    if have >= want {
        return Ok(());
    }
    let from = start + have;
    let res = agent()
        .get(url)
        .set("Range", &format!("bytes={from}-{end}"))
        .call()
        .map_err(|e| anyhow!("{e}"))?;
    if res.status() != 206 {
        bail!("服务端不支持分段下载");
    }
    let mut reader = res.into_reader();
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(part)?;
    std::io::copy(&mut reader, &mut file).context("传输中断")?;
    std::io::Write::flush(&mut file).ok();
    let got = std::fs::metadata(part)?.len();
    if got > want {
        // 服务端忽略了 Range 的 end，多写的部分要削掉，否则拼装会错位
        file.set_len(want)?;
        return Ok(());
    }
    if got < want {
        bail!("区间 {from}-{end} 只收到 {} 字节", got - have);
    }
    Ok(())
}

fn fetch_to(url: &str, dest: &Path, size: u64) -> Result<()> {
    let res = agent().get(url).call().map_err(|e| anyhow!("{e}"))?;
    let mut reader = res.into_reader();

    let part = dest.with_extension("part");
    {
        let mut file = std::fs::File::create(&part)
            .with_context(|| format!("无法写入 {}", part.display()))?;
        std::io::copy(&mut reader, &mut file).context("传输中断")?;
        std::io::Write::flush(&mut file).ok();
    }
    let got = std::fs::metadata(&part)?.len();
    if size > 0 && got != size {
        let _ = std::fs::remove_file(&part);
        bail!("下载不完整：{got}/{size} 字节");
    }
    std::fs::rename(&part, dest).with_context(|| format!("无法写入 {}", dest.display()))?;
    Ok(())
}

/// POST JSON，返回 (状态码, 响应体)。非 2xx 也当正常返回，让调用方自己看状态码。
pub fn post_json(url: &str, body: &str) -> Result<(u16, String)> {
    post_with(url, "application/json", body, &[])
}

/// POST `application/x-www-form-urlencoded`，微软的 OAuth 端点要这个格式。
pub fn post_form(url: &str, form: &[(&str, &str)]) -> Result<(u16, String)> {
    let body = form
        .iter()
        .map(|(k, v)| format!("{}={}", encode(k), encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    post_with(url, "application/x-www-form-urlencoded", &body, &[])
}

/// POST 二进制正文（multipart 上传用），返回响应文本。
pub fn post_bytes(url: &str, ctype: &str, body: &[u8]) -> Result<String> {
    let mut req = agent().post(url).set("Content-Type", ctype);
    let resp = req.send(body).map_err(|e| match e {
        ureq::Error::Status(_, r) => anyhow!("HTTP {}", r.status()),
        other => anyhow!(other),
    })?;
    resp.into_string().map_err(|e| anyhow!(e))
}

/// POST JSON + 自定义头（XBL / XSTS 要 `x-xbl-contract-version`）。
pub fn post_json_h(
    url: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, String)> {
    post_with(url, "application/json", body, headers)
}

fn post_with(
    url: &str,
    ctype: &str,
    body: &str,
    headers: &[(&str, &str)],
) -> Result<(u16, String)> {
    let mut req = agent().post(url).set("Content-Type", ctype);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.send_string(body) {
        Ok(r) => {
            let code = r.status();
            Ok((code, r.into_string().unwrap_or_default()))
        }
        Err(ureq::Error::Status(code, r)) => Ok((code, r.into_string().unwrap_or_default())),
        Err(e) => Err(anyhow!(e)),
    }
}

/// GET JSON + 自定义头（Minecraft profile 要 Bearer）。
pub fn get_json_h(url: &str, headers: &[(&str, &str)]) -> Result<(u16, String)> {
    let mut req = agent().get(url);
    for (k, v) in headers {
        req = req.set(k, v);
    }
    match req.call() {
        Ok(r) => {
            let code = r.status();
            Ok((code, r.into_string().unwrap_or_default()))
        }
        Err(ureq::Error::Status(code, r)) => Ok((code, r.into_string().unwrap_or_default())),
        Err(e) => Err(anyhow!(e)),
    }
}

/// 只转义表单里真正会出问题的字符，够用且不用引入 url crate。
fn encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char)
            }
            b' ' => out.push('+'),
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod fetch_tests {
    use super::*;

    /// 手动验证下载链路：CCL_TEST_FETCH="<url>|<dest>" cargo test --release -- --nocapture
    #[test]
    fn manual_fetch() {
        let Ok(spec) = std::env::var("CCL_TEST_FETCH") else {
            return;
        };
        let (url, dest) = spec.split_once('|').expect("格式 url|dest");
        let dest = Path::new(dest);
        let _ = std::fs::remove_file(dest);
        let t = std::time::Instant::now();
        download(url, dest, u64::MAX).expect("下载失败");
        let size = std::fs::metadata(dest).map(|m| m.len()).unwrap_or(0);
        eprintln!("OK {} bytes in {:?}", size, t.elapsed());
    }
}
