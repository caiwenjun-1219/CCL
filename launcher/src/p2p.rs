//! XMCL 风格 P2P 内核。
//!
//! XMCL 的联机思路（见其 P2P 协议文档）拆开看是四件事：
//!   1. 两端通过房间建立一条可靠、有序的数据通道（XMCL 用 WebRTC DataChannel）；
//!   2. 主机把 Minecraft「开放到局域网」的 motd + 端口通过通道发给客人；
//!   3. 客人在本机起一个 TCP 代理，把代理端口伪装成 LAN 世界广播给本地 Minecraft；
//!   4. 同一条通道顺带传文件（mods / 存档），不必再走网盘。
//!
//! 这里用 TCP 长连接承载第 1、4 步（可靠有序，语义与 DataChannel 一致），
//! 用 UDP 组播承载第 3 步（Minecraft 原生的 LAN 发现格式），不引 WebRTC 栈。
//! 局域网内开箱即用；跨网需要主机做端口映射，或后续接中继信令。
//!
//! 帧协议（小端）：
//!   [u32 len][u8 kind][payload...]
//! kind 见 [`Kind`]。文件按 64 KiB 分块，收齐后校验 sha1。

use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{anyhow, bail, Context, Result};
use sha1::{Digest, Sha1};

/// Minecraft LAN 发现组播地址与端口（1.8+ 一直没变）。
const LAN_MULTICAST: (&str, u16) = ("224.0.0.252", 4445);
const CHUNK: usize = 64 * 1024;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
enum Kind {
    Hello = 1,
    Lan = 2,
    FileBegin = 3,
    FileChunk = 4,
    FileEnd = 5,
    Text = 6,
    Close = 7,
}

impl Kind {
    fn from_u8(v: u8) -> Result<Self> {
        Ok(match v {
            1 => Self::Hello,
            2 => Self::Lan,
            3 => Self::FileBegin,
            4 => Self::FileChunk,
            5 => Self::FileEnd,
            6 => Self::Text,
            7 => Self::Close,
            _ => bail!("未知帧类型 {v}"),
        })
    }
}

// ---------------------------------------------------------------- 帧

fn send_frame(w: &mut TcpStream, kind: Kind, payload: &[u8]) -> Result<()> {
    let len = payload.len() as u32;
    w.write_all(&len.to_le_bytes())?;
    w.write_all(&[kind as u8])?;
    w.write_all(payload)?;
    w.flush()?;
    Ok(())
}

fn recv_frame(r: &mut TcpStream) -> Result<(Kind, Vec<u8>)> {
    let mut len_buf = [0u8; 4];
    r.read_exact(&mut len_buf)?;
    let len = u32::from_le_bytes(len_buf) as usize;
    if len > 16 * 1024 * 1024 {
        bail!("帧过大，可能不是 CCL 房间");
    }
    let mut kind_buf = [0u8; 1];
    r.read_exact(&mut kind_buf)?;
    let kind = Kind::from_u8(kind_buf[0])?;
    let mut payload = vec![0u8; len];
    r.read_exact(&mut payload)?;
    Ok((kind, payload))
}

/// XMCL 兼容的 LAN 消息。序列化成它文档里的 JSON 形状，便于对照调试。
#[derive(Clone, Debug, Default)]
pub struct LanInfo {
    pub motd: String,
    pub port: u16,
}

impl LanInfo {
    fn to_wire(&self) -> Vec<u8> {
        // 与 XMCL 一致：{"type":"lan","payload":{"motd":"...","port":...}}
        let motd = self
            .motd
            .replace('\\', "\\\\")
            .replace('"', "\\\"")
            .replace('\n', "\\n");
        format!(
            "{{\"type\":\"lan\",\"payload\":{{\"motd\":\"{motd}\",\"port\":{}}}}}",
            self.port
        )
        .into_bytes()
    }

    fn from_wire(bytes: &[u8]) -> Result<Self> {
        let text = String::from_utf8_lossy(bytes);
        let port = text
            .split("\"port\"")
            .nth(1)
            .and_then(|s| s.split(':').nth(1))
            .and_then(|s| s.trim_start().chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse::<u16>().ok())
            .ok_or_else(|| anyhow!("LAN 消息里没有端口"))?;
        // 从 "motd":" 后面读到一个未转义的 " 为止
        let raw = text
            .find("\"motd\":\"")
            .map(|i| {
                let rest = &text[i + 8..];
                let bytes = rest.as_bytes();
                let mut k = 0;
                while k < bytes.len() {
                    if bytes[k] == b'"' && (k == 0 || bytes[k - 1] != b'\\') {
                        break;
                    }
                    k += 1;
                }
                &rest[..k]
            })
            .unwrap_or("CCL LAN");
        // 按顺序还原转义，先处理 \\ 会破坏 \\"，用占位符绕开
        let motd = raw
            .replace("\\\\", "\u{0}")
            .replace("\\\"", "\"")
            .replace("\\n", "\n")
            .replace("\u{0}", "\\");
        Ok(Self { motd, port })
    }
}

// ---------------------------------------------------------------- 房间

/// 房间码：`ip:端口#校验`。校验位防止连错房间。
#[derive(Clone, Debug)]
pub struct Room {
    pub addr: SocketAddr,
    pub token: String,
}

impl Room {
    pub fn code(&self) -> String {
        format!("{}#{}", self.addr, self.token)
    }

    pub fn parse(code: &str) -> Result<Self> {
        let code = code.trim().trim_start_matches("ccl://");
        let (addr, token) = code
            .split_once('#')
            .ok_or_else(|| anyhow!("房间码格式应为 IP:端口#校验"))?;
        let addr = addr
            .parse::<SocketAddr>()
            .or_else(|_| addr.parse::<IpAddr>().map(|ip| SocketAddr::new(ip, 25565)))
            .context("房间码里的地址不对")?;
        Ok(Self { addr, token: token.to_owned() })
    }
}

/// 房主端：监听房间，等客人连进来。
pub struct Host {
    token: String,
    port: u16,
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl Host {
    /// 开房间。`lan_port` 是 Minecraft「开放到局域网」显示的端口。
    pub fn open(lan_port: u16, motd: &str, inbox: PathBuf, game_dir: PathBuf) -> Result<Self> {
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let server = listener.try_clone()?;
        let token = format!("{:04}", rand_u16() % 10000);
        let stop = Arc::new(AtomicBool::new(false));
        let lan = LanInfo { motd: motd.to_owned(), port: lan_port };

        let stop_thread = stop.clone();
        let token_thread = token.clone();
        let worker = std::thread::spawn(move || {
            while !stop_thread.load(Ordering::Relaxed) {
                match server.accept() {
                    Ok((mut stream, peer)) => {
                        eprintln!("[p2p] 客人 {peer} 接入");
                        if let Err(e) = host_session(&mut stream, &token_thread, &lan, &inbox, &game_dir) {
                            eprintln!("[p2p] 会话结束: {e:#}");
                        }
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(120));
                    }
                    Err(_) => break,
                }
            }
        });

        Ok(Self { token, port, stop, worker: Some(worker) })
    }

    pub fn room(&self) -> Room {
        let ip = crate::lanshare::local_ip()
            .parse::<IpAddr>()
            .unwrap_or(IpAddr::V4(Ipv4Addr::LOCALHOST));
        Room { addr: SocketAddr::new(ip, self.port), token: self.token.clone() }
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

fn host_session(
    stream: &mut TcpStream,
    token: &str,
    lan: &LanInfo,
    inbox: &Path,
    game_dir: &Path,
) -> Result<()> {
    stream.set_read_timeout(Some(Duration::from_secs(60)))?;
    let (kind, payload) = recv_frame(stream)?;
    if kind != Kind::Hello || String::from_utf8_lossy(&payload) != token {
        send_frame(stream, Kind::Close, b"bad token")?;
        bail!("房间校验失败");
    }
    send_frame(stream, Kind::Lan, &lan.to_wire())?;

    let mut incoming = FileReceiver::new(inbox.to_path_buf(), game_dir.to_path_buf());
    loop {
        let (kind, payload) = match recv_frame(stream) {
            Ok(v) => v,
            Err(e) if format!("{e:#}").contains("unexpected end of file") => break,
            Err(e) => return Err(e),
        };
        match kind {
            Kind::FileBegin | Kind::FileChunk | Kind::FileEnd => {
                incoming.feed(kind, &payload)?;
            }
            Kind::Text => {
                eprintln!("[p2p] {}", String::from_utf8_lossy(&payload));
            }
            Kind::Close => break,
            _ => {}
        }
    }
    Ok(())
}

/// 客人端：连房间，拿 LAN 信息，起虚拟 LAN 代理，并复用连接传文件。
pub struct Guest {
    stream: Option<TcpStream>,
    pub lan: Option<LanInfo>,
    pub proxy_port: Option<u16>,
    stop: Arc<AtomicBool>,
    workers: Vec<std::thread::JoinHandle<()>>,
    beacon: Option<LanBeacon>,
}

impl Guest {
    pub fn join(room: &Room) -> Result<Self> {
        let mut stream = TcpStream::connect_timeout(&room.addr, Duration::from_secs(8))
            .context("连不上房间，检查 IP/端口或主机端口映射")?;
        stream.set_nodelay(true)?;
        stream.set_read_timeout(Some(Duration::from_secs(60)))?;
        send_frame(&mut stream, Kind::Hello, room.token.as_bytes())?;
        let (kind, payload) = recv_frame(&mut stream)?;
        if kind != Kind::Lan {
            bail!("对方不是 CCL 房间");
        }
        let lan = LanInfo::from_wire(&payload)?;

        // 虚拟 LAN：本地监听一个端口，转发到对端的真实 MC LAN 端口
        let listener = TcpListener::bind(("0.0.0.0", 0))?;
        listener.set_nonblocking(true)?;
        let proxy_port = listener.local_addr()?.port();
        let stop = Arc::new(AtomicBool::new(false));
        let target = room.addr.ip();
        let remote_port = lan.port;
        let stop_proxy = stop.clone();
        let worker = std::thread::spawn(move || {
            while !stop_proxy.load(Ordering::Relaxed) {
                match listener.accept() {
                    Ok((client, _)) => {
                        let target = target;
                        std::thread::spawn(move || {
                            match TcpStream::connect_timeout(
                                &SocketAddr::new(target, remote_port),
                                Duration::from_secs(5),
                            ) {
                                Ok(mut upstream) => {
                                    let _ = pump_pair(client, upstream);
                                }
                                Err(e) => eprintln!("[p2p] 连游戏端口失败: {e}"),
                            }
                        });
                    }
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(100));
                    }
                    Err(_) => break,
                }
            }
        });

        // 周期性广播假 LAN 消息，让本地 MC 在「局域网」列表里看到世界
        let beacon = LanBeacon::start(proxy_port, &lan.motd)?;

        Ok(Self {
            stream: Some(stream),
            lan: Some(lan),
            proxy_port: Some(proxy_port),
            stop,
            workers: vec![worker],
            beacon: Some(beacon),
        })
    }

    /// 把本机的文件推给房主。
    pub fn send_file(&mut self, path: &Path, progress: Option<Arc<AtomicU64>>) -> Result<()> {
        let stream = self.stream.as_mut().ok_or_else(|| anyhow!("房间已断开"))?;
        let bytes = std::fs::read(path)?;
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_string())
            .unwrap_or_else(|| "file".to_owned());
        let digest = sha1_hex(&bytes);
        let meta = format!(
            "{{\"name\":\"{}\",\"size\":{},\"sha1\":\"{}\"}}",
            name.replace('"', "\\\""),
            bytes.len(),
            digest
        );
        send_frame(stream, Kind::FileBegin, meta.as_bytes())?;
        for (i, chunk) in bytes.chunks(CHUNK).enumerate() {
            send_frame(stream, Kind::FileChunk, chunk)?;
            if let Some(p) = &progress {
                p.store(((i + 1) * CHUNK).min(bytes.len()) as u64, Ordering::Relaxed);
            }
        }
        send_frame(stream, Kind::FileEnd, b"")?;
        if let Some(p) = &progress {
            p.store(bytes.len() as u64, Ordering::Relaxed);
        }
        Ok(())
    }
}

impl Drop for Guest {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(mut s) = self.stream.take() {
            let _ = send_frame(&mut s, Kind::Close, b"bye");
        }
        for h in self.workers.drain(..) {
            let _ = h.join();
        }
        // beacon 跟着房间一起停：离开房间后本地 MC 列表里的假世界消失
        drop(self.beacon.take());
    }
}

fn pump_pair(mut a: TcpStream, mut b: TcpStream) -> Result<()> {
    let mut a_read = a.try_clone()?;
    let mut b_read = b.try_clone()?;
    let t = std::thread::spawn(move || {
        let mut buf = vec![0u8; 32 * 1024];
        loop {
            match a_read.read(&mut buf) {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    if b.write_all(&buf[..n]).is_err() {
                        break;
                    }
                    let _ = b.flush();
                }
            }
        }
    });
    let mut buf = vec![0u8; 32 * 1024];
    loop {
        match b_read.read(&mut buf) {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                if a.write_all(&buf[..n]).is_err() {
                    break;
                }
                let _ = a.flush();
            }
        }
    }
    let _ = t.join();
    Ok(())
}

// ---------------------------------------------------------------- LAN 广播

struct LanBeacon {
    stop: Arc<AtomicBool>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl LanBeacon {
    /// 用 Minecraft 原生 LAN 发现格式广播：`[MOTD][AD]port[/AD]`。
    fn start(port: u16, motd: &str) -> Result<Self> {
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let motd = motd.to_owned();
        let (mcast, _) = LAN_MULTICAST;
        let worker = std::thread::spawn(move || {
            let socket = UdpSocket::bind("0.0.0.0:0").expect("LAN 广播绑定失败");
            let _ = socket.set_multicast_ttl_v4(1);
            // 组播走默认出口网卡；多网卡机器由系统按路由选。
            let packet = format!("[{}][AD]{}[/AD]", motd, port);
            while !stop_thread.load(Ordering::Relaxed) {
                let _ = socket.send_to(packet.as_bytes(), (mcast, LAN_MULTICAST.1));
                std::thread::sleep(Duration::from_millis(1500));
            }
        });
        Ok(Self { stop, worker: Some(worker) })
    }
}

impl Drop for LanBeacon {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(h) = self.worker.take() {
            let _ = h.join();
        }
    }
}

// ---------------------------------------------------------------- 文件接收

struct FileReceiver {
    inbox: PathBuf,
    game_dir: PathBuf,
    current: Option<PartialFile>,
}

struct PartialFile {
    name: String,
    size: usize,
    sha1: String,
    data: Vec<u8>,
}

impl FileReceiver {
    fn new(inbox: PathBuf, game_dir: PathBuf) -> Self {
        Self { inbox, game_dir, current: None }
    }

    fn feed(&mut self, kind: Kind, payload: &[u8]) -> Result<()> {
        match kind {
            Kind::FileBegin => {
                let text = String::from_utf8_lossy(payload);
                let name = text
                    .split("\"name\":\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .unwrap_or("unnamed")
                    .replace("\\\"", "\"");
                let size = text
                    .split("\"size\":")
                    .nth(1)
                    .and_then(|s| s.chars().take_while(|c| c.is_ascii_digit()).collect::<String>().parse().ok())
                    .unwrap_or(0);
                let sha1 = text
                    .split("\"sha1\":\"")
                    .nth(1)
                    .and_then(|s| s.split('"').next())
                    .unwrap_or("")
                    .to_owned();
                self.current = Some(PartialFile { name, size, sha1, data: Vec::with_capacity(size) });
            }
            Kind::FileChunk => {
                let f = self.current.as_mut().ok_or_else(|| anyhow!("没收到文件头"))?;
                f.data.extend_from_slice(payload);
            }
            Kind::FileEnd => {
                let f = self.current.take().ok_or_else(|| anyhow!("没收到文件头"))?;
                if f.data.len() != f.size {
                    bail!("文件长度不符：{} / {}", f.data.len(), f.size);
                }
                if !f.sha1.is_empty() {
                    let got = sha1_hex(&f.data);
                    if got != f.sha1 {
                        bail!("文件校验失败，可能传输出错");
                    }
                }
                let name = sanitize_name(&f.name);
                let lower = name.to_ascii_lowercase();
                let target = if lower.ends_with(".zip") {
                    // zip 直接解到 instances/
                    let dest = self.game_dir.join("instances");
                    std::fs::create_dir_all(&dest)?;
                    let tmp = std::env::temp_dir().join("ccl-share").join("p2p").join(&name);
                    if let Some(parent) = tmp.parent() {
                        std::fs::create_dir_all(parent)?;
                    }
                    std::fs::write(&tmp, &f.data)?;
                    let file = std::fs::File::open(&tmp)?;
                    let result = crate::lanshare::import_zip(file, &dest);
                    let _ = std::fs::remove_file(&tmp);
                    result.context("解包失败")?;
                    dest.join(name.trim_end_matches(".zip"))
                } else {
                    let dir = self.inbox.clone();
                    std::fs::create_dir_all(&dir)?;
                    let path = dir.join(&name);
                    std::fs::write(&path, &f.data)?;
                    path
                };
                eprintln!("[p2p] 收到文件 {}", target.display());
            }
            _ => {}
        }
        Ok(())
    }
}

fn sanitize_name(name: &str) -> String {
    let base = Path::new(name)
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "unnamed".to_owned());
    base.chars()
        .map(|c| match c {
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|' | '\0' => '_',
            c => c,
        })
        .collect()
}

// ---------------------------------------------------------------- 小工具

fn rand_u16() -> u16 {
    use std::time::{SystemTime, UNIX_EPOCH};
    let nanos = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().subsec_nanos();
    (nanos ^ (std::process::id() << 8)) as u16
}

fn sha1_hex(bytes: &[u8]) -> String {
    let digest = Sha1::digest(bytes);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// 给 UI 用的连接快照。
#[derive(Default)]
pub struct Status {
    pub code: String,
    pub peer: String,
    pub lan: String,
    pub files: u64,
    pub error: String,
}

/// 后台房间状态，主线程通过它取快照。
#[derive(Default)]
pub struct Shared {
    pub host: Mutex<Option<Host>>,
    pub guest: Mutex<Option<Guest>>,
    pub files: AtomicU64,
    pub active: Mutex<HashMap<String, String>>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lan_wire_roundtrip() {
        let lan = LanInfo { motd: "我的世界 [ così\" ]".to_owned(), port: 54321 };
        let wire = lan.to_wire();
        let back = LanInfo::from_wire(&wire).unwrap();
        assert_eq!(back.port, 54321);
        assert_eq!(back.motd, lan.motd);
    }

    #[test]
    fn room_parse() {
        let room = Room { addr: SocketAddr::from(([192, 168, 1, 9], 12345)), token: "0421".to_owned() };
        let code = room.code();
        let back = Room::parse(&code).unwrap();
        assert_eq!(back.addr, room.addr);
        assert_eq!(back.token, room.token);
    }

    #[test]
    fn file_over_tcp() {
        let base = std::env::temp_dir().join("ccl-p2p-test");
        let _ = std::fs::remove_dir_all(&base);
        let inbox = base.join("inbox");
        let game = base.join("game");
        std::fs::create_dir_all(&inbox).unwrap();
        std::fs::create_dir_all(&game).unwrap();

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let payload = vec![42u8; CHUNK * 2 + 17];
        let digest = sha1_hex(&payload);
        let expected = payload.clone();

        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut rx = FileReceiver::new(inbox.clone(), game.clone());
            let (kind, head) = recv_frame(&mut s).unwrap();
            assert_eq!(kind, Kind::FileBegin);
            rx.feed(kind, &head).unwrap();
            loop {
                let (kind, p) = recv_frame(&mut s).unwrap();
                rx.feed(kind, &p).unwrap();
                if kind == Kind::FileEnd {
                    break;
                }
            }
            assert_eq!(std::fs::read(inbox.join("payload.bin")).unwrap(), expected);
        });

        let mut client = TcpStream::connect(addr).unwrap();
        let meta = format!("{{\"name\":\"payload.bin\",\"size\":{},\"sha1\":\"{}\"}}", payload.len(), digest);
        send_frame(&mut client, Kind::FileBegin, meta.as_bytes()).unwrap();
        for c in payload.chunks(CHUNK) {
            send_frame(&mut client, Kind::FileChunk, c).unwrap();
        }
        send_frame(&mut client, Kind::FileEnd, b"").unwrap();
        server.join().unwrap();
        let _ = std::fs::remove_dir_all(&base);
    }
}
