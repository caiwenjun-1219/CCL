//! CCL 启动器：液态玻璃外壳 + 官方 Minecraft 客户端托管。

// release 构建不带控制台窗口：双击 exe 时不会先弹一个黑框。
// debug 构建保留控制台，方便看日志和 panic。
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod account;
mod aria2;
mod download;
mod glass;
mod http;
mod java;
mod lanshare;
mod launch;
mod microsoft;
mod p2p;
mod theme;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::Receiver;
use std::sync::Arc;

use eframe::egui;
use egui::{Align2, Color32, FontId, Pos2, Rect, Sense, Stroke, StrokeKind, Vec2};

use launch::{Game, LaunchSpec};

/// 左侧导航栏宽度。
const RAIL_W: f32 = 88.0;

fn main() -> eframe::Result {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([1180.0, 740.0])
            .with_min_inner_size([980.0, 620.0])
            .with_icon(window_icon())
            .with_title("CCL"),
        ..Default::default()
    };
    eframe::run_native("CCL", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

/// 任务栏 / 标题栏图标。资源编进二进制，换机器也不会丢图。
fn window_icon() -> egui::IconData {
    let bytes = include_bytes!("../assets/icon.png");
    match image::load_from_memory(bytes) {
        Ok(img) => {
            let img = img.to_rgba8();
            let (width, height) = img.dimensions();
            egui::IconData { rgba: img.into_raw(), width, height }
        }
        // 图挂了也不能让启动器起不来，退化成 1x1 透明。
        Err(_) => egui::IconData { rgba: vec![0, 0, 0, 0], width: 1, height: 1 },
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Home,
    Versions,
    Account,
    Transfer,
    P2p,
    Logs,
    Settings,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AccountTab {
    Ccl,
    Microsoft,
}

#[derive(Clone)]
struct Config {
    name: String,
    addr: String,
    memory_mb: u32,
    version: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            name: "Player".to_owned(),
            addr: "127.0.0.1:25565".to_owned(),
            memory_mb: 2048,
            version: String::new(),
        }
    }
}

/// 版本浏览器：列出全部版本，按加载器筛选，支持搜索和滚动。
struct Browser {
    open: bool,
    /// 当前筛选的加载器；Vanilla 下再按 release/snapshot/远古 分
    tab: download::Loader,
    query: String,
    scroll: f32,
    /// 选中的 MC 版本，底部那条加载器版本选择针对它
    picked: String,
    /// picked 可用的加载器版本
    loaders: Vec<String>,
    loaders_for: String,
    loaders_rx: Option<Receiver<Result<Vec<String>, String>>>,
    /// 底部条上当前选中的加载器版本下标
    loader_idx: usize,
    error: String,
}

impl Default for Browser {
    fn default() -> Self {
        Self {
            open: false,
            tab: download::Loader::Vanilla,
            query: String::new(),
            scroll: 0.0,
            picked: String::new(),
            loaders: Vec::new(),
            loaders_for: String::new(),
            loaders_rx: None,
            loader_idx: 0,
            error: String::new(),
        }
    }
}

struct App {
    page: Page,
    cfg: Config,
    versions: Vec<String>,
    version: String,
    /// 工程根（game/ 与 runtime/ 的父目录）
    root: PathBuf,
    game_dir: PathBuf,
    java: PathBuf,
    /// `java -version` 的一行摘要，设置页显示用
    java_note: String,
    /// 正在下的 Java 运行时
    java_dl: Option<Arc<download::Progress>>,

    game: Option<Game>,
    logs: Vec<String>,
    status: String,
    time: f64,

    session: Option<account::Session>,
    login_name: String,
    login_pass: String,
    login_code: String,
    login_rx: Option<Receiver<Result<account::Session, String>>>,
    login_error: String,

    /// 账号页当前看的是哪个 tab
    account_tab: AccountTab,
    /// 设置页的通用下载：用户填链接，aria2 下到 downloads/
    dl_url: String,
    dl_rx: Option<Receiver<Result<String, String>>>,

    /// 局域网传输：正在分享的实例、打包进度、接收任务
    share: Option<lanshare::Share>,
    share_rx: Option<Receiver<Result<lanshare::Share, String>>>,
    share_prog: Option<Arc<lanshare::PackProgress>>,
    share_target: String,
    share_error: String,
    qr_cache: Option<(String, usize, Vec<bool>)>,
    recv_url: String,
    recv_rx: Option<Receiver<Result<String, String>>>,

    /// P2P 联机：房间码、本机 LAN 端口、对方房间、文件发送
    p2p_motd: String,
    p2p_port: String,
    p2p_room: String,
    p2p_send: String,
    p2p_host: Option<p2p::Host>,
    p2p_guest: Option<p2p::Guest>,
    p2p_rx: Option<Receiver<Result<p2p::Guest, String>>>,
    p2p_file_rx: Option<Receiver<Result<String, String>>>,
    p2p_progress: Option<Arc<AtomicU64>>,
    p2p_error: String,

    /// 微软登录：用户码、进度、取消开关
    ms_rx: Option<Receiver<microsoft::Event>>,
    ms_code: Option<microsoft::DeviceCode>,
    ms_stage: String,
    ms_cancel: Arc<AtomicBool>,

    manifest: Vec<download::VersionEntry>,
    manifest_rx: Option<Receiver<Result<Vec<download::VersionEntry>, String>>>,
    manifest_error: String,
    dl: Option<Arc<download::Progress>>,
    /// 正在装的版本显示名（加载器版本是拼出来的，和列表里的 MC 号不一样）
    dl_version: String,
    browser: Browser,

    backdrop: Option<egui::TextureHandle>,
    /// 标题栏只刷一次深色
    titlebar_done: bool,
    shot_path: Option<String>,
    frames: u32,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        theme::install_fonts(&cc.egui_ctx);

        let root = project_root();
        aria2::init(&root);
        let game_dir = std::env::var("CCL_GAME_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|_| root.join("game"));
        let java = java::detect(&root).unwrap_or_else(|| PathBuf::from("java"));
        let java_note = if java.is_file() {
            java::describe(&java)
        } else {
            "未找到".to_owned()
        };
        let versions = scan_versions(&game_dir);

        let mut cfg = load_config();
        if cfg.version.is_empty() || !versions.iter().any(|v| *v == cfg.version) {
            cfg.version = versions.first().cloned().unwrap_or_else(|| "26.3".to_owned());
        }

        let page = match std::env::var("CCL_PAGE").unwrap_or_default().as_str() {
            "versions" => Page::Versions,
            "account" => Page::Account,
            "transfer" => Page::Transfer,
            "p2p" => Page::P2p,
            "logs" => Page::Logs,
            "settings" => Page::Settings,
            _ => Page::Home,
        };

        let mut app = Self {
            page,
            version: cfg.version.clone(),
            cfg,
            versions,
            root,
            game_dir,
            java,
            java_note,
            java_dl: None,
            game: None,
            logs: Vec::new(),
            status: "就绪".to_owned(),
            time: 0.0,
            session: account::load(),
            login_name: String::new(),
            login_pass: String::new(),
            login_code: String::new(),
            login_rx: None,
            login_error: String::new(),
            dl_url: String::new(),
            dl_rx: None,
            share: None,
            share_rx: None,
            share_prog: None,
            share_target: String::new(),
            share_error: String::new(),
            qr_cache: None,
            recv_url: String::new(),
            recv_rx: None,
            p2p_motd: "CCL 局域网世界".to_owned(),
            p2p_port: "25565".to_owned(),
            p2p_room: String::new(),
            p2p_send: String::new(),
            p2p_host: None,
            p2p_guest: None,
            p2p_rx: None,
            p2p_file_rx: None,
            p2p_progress: None,
            p2p_error: String::new(),
            account_tab: if std::env::var("CCL_ACC_TAB").as_deref() == Ok("ms") {
                AccountTab::Microsoft
            } else {
                AccountTab::Ccl
            },
            ms_rx: None,
            ms_code: None,
            ms_stage: String::new(),
            ms_cancel: Arc::new(AtomicBool::new(false)),
            manifest: Vec::new(),
            manifest_rx: None,
            manifest_error: String::new(),
            dl: None,
            dl_version: String::new(),
            browser: Browser::default(),
            backdrop: load_backdrop(&cc.egui_ctx),
            titlebar_done: false,
            shot_path: std::env::var("CCL_SHOT").ok(),
            frames: 0,
        };

        // 版本清单在后台拉，界面不等它
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let _ = tx.send(download::manifest().map_err(|e| format!("{e:#}")));
        });
        app.manifest_rx = Some(rx);

        if let Ok(pair) = std::env::var("CCL_LOGIN") {
            if let Some((u, pw)) = pair.split_once(':') {
                app.login_name = u.to_owned();
                app.login_pass = pw.to_owned();
                app.login_rx = Some(account::login_ccl_async(u.to_owned(), pw.to_owned(), String::new()));
            }
        }
        // CCL_DOWNLOAD=26.3 或 CCL_DOWNLOAD=fabric:26.3:0.16.9 便于命令行验证
        if let Ok(spec) = std::env::var("CCL_DOWNLOAD") {
            let parts: Vec<&str> = spec.split(':').collect();
            let (loader, mc, ver) = match parts.first().copied() {
                Some("fabric") if parts.len() >= 2 => (
                    download::Loader::Fabric,
                    parts[1].to_owned(),
                    parts.get(2).map(|s| s.to_string()),
                ),
                Some("quilt") if parts.len() >= 2 => (
                    download::Loader::Quilt,
                    parts[1].to_owned(),
                    parts.get(2).map(|s| s.to_string()),
                ),
                Some("forge") if parts.len() >= 2 => (
                    download::Loader::Forge,
                    parts[1].to_owned(),
                    parts.get(2).map(|s| s.to_string()),
                ),
                Some("neoforge") if parts.len() >= 2 => (
                    download::Loader::NeoForge,
                    parts[1].to_owned(),
                    parts.get(2).map(|s| s.to_string()),
                ),
                Some("labymod") if parts.len() >= 2 => (
                    download::Loader::LabyMod,
                    parts[1].to_owned(),
                    parts.get(2).map(|s| s.to_string()),
                ),
                _ => (download::Loader::Vanilla, spec.clone(), None),
            };
            app.start_download(download::InstallRequest {
                mc,
                loader,
                loader_version: ver,
            });
        }
        if std::env::var("CCL_JAVA_DOWNLOAD").is_ok() {
            app.download_java();
        }
        // 截图验收用：直接打开版本浏览器
        if std::env::var("CCL_BROWSER").is_ok() {
            app.browser.open = true;
            if let Ok(tab) = std::env::var("CCL_BROWSER_TAB") {
                app.browser.tab = match tab.as_str() {
                    "fabric" => download::Loader::Fabric,
                    "quilt" => download::Loader::Quilt,
                    "forge" => download::Loader::Forge,
                    "neoforge" => download::Loader::NeoForge,
                    "labymod" => download::Loader::LabyMod,
                    _ => download::Loader::Vanilla,
                };
            }
        }
        // 调试：CCL_FETCH="<url>|<本地路径>"，走一遍下载链路后退出。
        // 传 u64::MAX 是让下载器自己去问服务器要真实长度，好覆盖 aria2 / 分段两条路。
        if let Ok(spec) = std::env::var("CCL_FETCH") {
            if let Some((url, dest)) = spec.split_once('|') {
                let r = http::download(url, Path::new(dest), u64::MAX);
                let msg = match r {
                    Ok(()) => "ok".to_owned(),
                    Err(e) => format!("{e:#}"),
                };
                let _ = std::fs::write(format!("{dest}.result"), msg);
                std::process::exit(0);
            }
        }
        // 调试：CCL_SHARE_TARGET=<实例名> 自动选中，配 CCL_SHARE_AUTO=1 直接开始分享
        if let Ok(t) = std::env::var("CCL_SHARE_TARGET") {
            app.share_target = t;
            if std::env::var("CCL_SHARE_AUTO").is_ok() {
                app.start_share();
            }
        }
        // 调试：直接拉起微软登录，方便验证 device code 全链路
        if std::env::var("CCL_MS_LOGIN").is_ok() {
            app.account_tab = AccountTab::Microsoft;
            app.ms_stage = "正在申请登录码…".to_owned();
            app.ms_rx = Some(account::login_microsoft_async(app.ms_cancel.clone()));
        }
        if std::env::var("CCL_LAUNCH").is_ok() {
            app.start_game(None);
        }
        app
    }

    // ------------------------------------------------------------ 启动

    fn start_game(&mut self, server: Option<String>) {
        if self.cfg.name.trim().is_empty() {
            self.cfg.name = "Player".to_owned();
        }

        // 有会话就把真凭据带进游戏；CCL 账号还得先把 authlib-injector 备好，
        // 否则游戏不认自建登录服，会当成离线启动。
        let auth = match &self.session {
            Some(s) if s.game.is_live() => {
                let mut agent = None;
                if s.game.yggdrasil.is_some() {
                    match account::ensure_authlib_injector(&self.game_dir) {
                        Ok(jar) => {
                            agent = Some(format!(
                                "{}={}",
                                jar.display(),
                                s.game.yggdrasil.clone().unwrap_or_default()
                            ));
                        }
                        Err(e) => {
                            self.status = format!("认证组件下载失败：{e:#}");
                            return;
                        }
                    }
                }
                launch::Auth {
                    name: s.game.name.clone(),
                    uuid: s.game.uuid.clone(),
                    access_token: s.game.access_token.clone(),
                    user_type: s.game.user_type.clone(),
                    java_agent: agent,
                }
            }
            _ => launch::Auth {
                name: self.cfg.name.trim().to_owned(),
                ..Default::default()
            },
        };

        let spec = LaunchSpec {
            game_dir: self.game_dir.clone(),
            java: self.java.clone(),
            version: self.version.clone(),
            username: auth.name.clone(),
            memory_mb: self.cfg.memory_mb,
            auth,
            server,
        };
        match launch::launch(&spec) {
            Ok(game) => {
                self.status = "游戏已启动".to_owned();
                self.game = Some(game);
            }
            Err(e) => {
                self.status = format!("启动失败：{e:#}");
            }
        }
    }

    /// 用户自己贴链接下载，走 aria2，存到 <根>/downloads/
    fn start_file_download(&mut self) {
        let url = self.dl_url.trim().to_owned();
        if url.is_empty() {
            return;
        }
        let dir = self.root.join("downloads");
        let name = url
            .rsplit('/')
            .next()
            .unwrap_or("")
            .split('?')
            .next()
            .unwrap_or("")
            .to_owned();
        let name = if name.is_empty() || !name.contains('.') {
            "download.bin".to_owned()
        } else {
            name
        };

        let (tx, rx) = std::sync::mpsc::channel();
        let task_name = name.clone();
        std::thread::spawn(move || {
            let r = aria2::download_to(&url, &dir, &task_name)
                .map(|p| p.display().to_string())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
        });
        self.dl_rx = Some(rx);
        self.status = format!("开始下载 {name}");
    }

    fn start_download(&mut self, req: download::InstallRequest) {
        let prog = download::Progress::new();
        let label = match &req.loader_version {
            Some(v) if !v.is_empty() => req.loader.version_id(&req.mc, v),
            // 没指定加载器版本时，装完之前还不知道具体用哪个，先显示个大概
            _ => format!("{} {}", req.loader.label(), req.mc),
        };
        self.dl = Some(prog.clone());
        self.dl_version = label.clone();
        self.status = format!("正在下载 {label}");
        download::install(self.game_dir.clone(), req, prog);
    }

    // ------------------------------------------------------------ 版本浏览器

    /// 全屏覆盖层：按加载器筛选、搜索、滚动，选中后安装。
    fn version_browser(&mut self, ui: &mut egui::Ui, p: &egui::Painter, full: Rect) {
        let ctx = ui.ctx().clone();
        p.rect_filled(full, egui::CornerRadius::ZERO, theme::black(0.66));

        let card = Rect::from_center_size(
            full.center(),
            Vec2::new(
                (full.width() - 100.0).min(980.0),
                (full.height() - 80.0).min(740.0),
            ),
        );

        let shade = ui.interact(full, egui::Id::new("vb-shade"), Sense::click());
        if shade.clicked() {
            self.browser.open = false;
            return;
        }
        // 吃掉卡片内的点击，避免穿透到遮罩
        let _ = ui.interact(card, egui::Id::new("vb-card"), Sense::click());

        // 卡片本身是半透明玻璃，底下先垫一层实心暗底，否则后面的页面会透上来
        p.rect_filled(card, theme::RADIUS_LG, theme::black(0.82));
        glass::glass(p, card, theme::RADIUS_LG, Some(card.center()));
        let inner = card.shrink2(Vec2::new(28.0, 22.0));

        p.text(
            inner.left_top(),
            Align2::LEFT_TOP,
            "添加版本",
            FontId::proportional(21.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(inner.left(), inner.top() + 28.0),
            Align2::LEFT_TOP,
            "原版全版本（含快照与远古版）与五种加载器",
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );

        let close = Rect::from_min_size(
            Pos2::new(inner.right() - 30.0, inner.top() - 2.0),
            Vec2::splat(30.0),
        );
        if ghost_button(ui, p, close, "✕", "vb-close") {
            self.browser.open = false;
            return;
        }

        // 加载器筛选
        let ty = inner.top() + 54.0;
        let mut tx = inner.left();
        for loader in download::Loader::ALL {
            let w = 82.0;
            let r = Rect::from_min_size(Pos2::new(tx, ty), Vec2::new(w, 30.0));
            let active = self.browser.tab == loader;
            let resp = ui.interact(r, egui::Id::new(("vb-tab", loader.label())), Sense::click());
            let fill = if active {
                theme::fade(theme::ACCENT, 0.24)
            } else if resp.hovered() {
                theme::white(0.07)
            } else {
                theme::white(0.03)
            };
            p.rect_filled(r, theme::md(), fill);
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                loader.label(),
                FontId::proportional(12.0),
                if active { theme::TEXT } else { theme::TEXT_DIM },
            );
            if resp.clicked() && !active {
                self.browser.tab = loader;
                self.browser.picked.clear();
                self.browser.loaders.clear();
                self.browser.loaders_rx = None;
                self.browser.error.clear();
                self.browser.scroll = 0.0;
            }
            tx += w + 7.0;
        }

        // 搜索
        let search = Rect::from_min_size(
            Pos2::new(tx + 10.0, ty),
            Vec2::new((inner.right() - tx - 10.0).max(120.0), 30.0),
        );
        p.rect_filled(search, theme::md(), theme::white(0.05));
        ui.put(
            search.shrink2(Vec2::new(10.0, 4.0)),
            egui::TextEdit::singleline(&mut self.browser.query)
                .hint_text("搜索版本号")
                .frame(egui::Frame::NONE)
                .text_color(theme::TEXT),
        );

        // 过滤
        let q = self.browser.query.trim().to_lowercase();
        let vanilla = self.browser.tab.is_vanilla();
        let rows: Vec<download::VersionEntry> = self
            .manifest
            .iter()
            .filter(|v| {
                // 加载器只对正式版有对应构建
                if !vanilla && v.kind != "release" {
                    return false;
                }
                q.is_empty() || v.id.to_lowercase().contains(&q)
            })
            .map(|v| download::VersionEntry {
                id: v.id.clone(),
                kind: v.kind.clone(),
                released: v.released.clone(),
            })
            .collect();

        // 列表
        let bar_h = 70.0;
        let list_rect = Rect::from_min_max(
            Pos2::new(inner.left(), ty + 46.0),
            Pos2::new(inner.right(), inner.bottom() - bar_h),
        );

        if rows.is_empty() {
            p.text(
                list_rect.left_top(),
                Align2::LEFT_TOP,
                if self.manifest_error.is_empty() {
                    "没有匹配的版本"
                } else {
                    "版本列表获取失败，检查网络后重试"
                },
                FontId::proportional(12.0),
                theme::TEXT_FAINT,
            );
        }

        let row_h = 44.0;
        let max_scroll = (rows.len() as f32 * row_h - list_rect.height()).max(0.0);
        if list_rect.contains(ctx.pointer_latest_pos().unwrap_or(Pos2::ZERO)) {
            let dy = ctx.input(|i| i.smooth_scroll_delta.y);
            if dy.abs() > 0.5 {
                self.browser.scroll = (self.browser.scroll - dy).clamp(0.0, max_scroll);
            }
        }
        self.browser.scroll = self.browser.scroll.clamp(0.0, max_scroll);

        let clip = p.with_clip_rect(list_rect);
        let mut clicked_row: Option<String> = None;
        for (i, v) in rows.iter().enumerate() {
            let y = list_rect.top() + i as f32 * row_h - self.browser.scroll;
            let row = Rect::from_min_size(
                Pos2::new(list_rect.left(), y),
                Vec2::new(list_rect.width(), row_h - 3.0),
            );
            if row.bottom() < list_rect.top() {
                continue;
            }
            if row.top() > list_rect.bottom() {
                break;
            }

            let selected = self.browser.picked == v.id;
            let resp = ui.interact(row, egui::Id::new(("vb-row", i)), Sense::click());
            let fill = if selected {
                theme::fade(theme::ACCENT, 0.26)
            } else if resp.hovered() {
                theme::white(0.09)
            } else {
                theme::white(0.035)
            };
            clip.rect_filled(row, theme::md(), fill);

            clip.text(
                Pos2::new(row.left() + 16.0, row.center().y),
                Align2::LEFT_CENTER,
                &v.id,
                FontId::proportional(13.5),
                theme::TEXT,
            );
            clip.text(
                Pos2::new(row.left() + 168.0, row.center().y),
                Align2::LEFT_CENTER,
                v.kind_label(),
                FontId::proportional(11.0),
                theme::TEXT_FAINT,
            );
            clip.text(
                Pos2::new(row.left() + 250.0, row.center().y),
                Align2::LEFT_CENTER,
                &v.released,
                FontId::proportional(11.0),
                theme::TEXT_FAINT,
            );

            let installed = self.versions.iter().any(|x| *x == v.id);
            if installed {
                clip.text(
                    Pos2::new(row.right() - 16.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    "已安装",
                    FontId::proportional(11.0),
                    theme::TEXT_FAINT,
                );
            }
            if resp.clicked() {
                clicked_row = Some(v.id.clone());
            }
        }

        // 滚动条
        if max_scroll > 0.0 {
            let track = Rect::from_min_size(
                Pos2::new(list_rect.right() - 4.0, list_rect.top()),
                Vec2::new(3.0, list_rect.height()),
            );
            p.rect_filled(track, egui::CornerRadius::same(2), theme::white(0.06));
            let h = (list_rect.height() / (rows.len() as f32 * row_h) * list_rect.height())
                .max(24.0);
            let t = self.browser.scroll / max_scroll;
            let thumb = Rect::from_min_size(
                Pos2::new(track.left(), track.top() + (track.height() - h) * t),
                Vec2::new(3.0, h),
            );
            p.rect_filled(thumb, egui::CornerRadius::same(2), theme::fade(theme::ACCENT, 0.6));
        }

        // 选中某个 MC 版本后，加载器要异步查可用版本
        if let Some(id) = clicked_row {
            self.browser.picked = id.clone();
            self.browser.error.clear();
            if !vanilla {
                let loader = self.browser.tab;
                self.browser.loaders.clear();
                self.browser.loader_idx = 0;
                self.browser.loaders_for = format!("{}-{id}", loader.label());
                let (tx, rx) = std::sync::mpsc::channel();
                self.browser.loaders_rx = Some(rx);
                std::thread::spawn(move || {
                    let _ = tx.send(
                        download::loader_versions(loader, &id).map_err(|e| format!("{e:#}")),
                    );
                });
            }
        }

        // 底部操作条
        let bar = Rect::from_min_size(
            Pos2::new(inner.left(), inner.bottom() - bar_h + 14.0),
            Vec2::new(inner.width(), bar_h - 14.0),
        );
        p.rect_filled(bar, theme::md(), theme::white(0.035));

        let picked = self.browser.picked.clone();
        let mut info = if picked.is_empty() {
            "先在列表里选一个版本".to_owned()
        } else {
            format!("已选 {picked}")
        };

        if !vanilla && !picked.is_empty() {
            if let Some(e) = Some(self.browser.error.clone()).filter(|e| !e.is_empty()) {
                info = e;
            } else if self.browser.loaders.is_empty() {
                info = format!("{info} · 正在查询 {} 版本…", self.browser.tab.label());
            } else {
                let idx = self.browser.loader_idx.min(self.browser.loaders.len() - 1);
                let lv = &self.browser.loaders[idx];
                info = format!("{info} · {} {lv}", self.browser.tab.label());

                let left = Rect::from_min_size(
                    Pos2::new(bar.left() + 250.0, bar.center().y - 13.0),
                    Vec2::new(26.0, 26.0),
                );
                if ghost_button(ui, p, left, "◀", "vb-prev") && idx > 0 {
                    self.browser.loader_idx = idx - 1;
                }
                let right = Rect::from_min_size(
                    Pos2::new(bar.left() + 282.0, bar.center().y - 13.0),
                    Vec2::new(26.0, 26.0),
                );
                if ghost_button(ui, p, right, "▶", "vb-next")
                    && idx + 1 < self.browser.loaders.len()
                {
                    self.browser.loader_idx = idx + 1;
                }
            }
        }

        p.text(
            Pos2::new(bar.left() + 16.0, bar.center().y),
            Align2::LEFT_CENTER,
            &info,
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        // 安装
        let can_install = !picked.is_empty()
            && (vanilla || !self.browser.loaders.is_empty())
            && self.dl.is_none();
        let install = Rect::from_min_size(
            Pos2::new(bar.right() - 130.0, bar.center().y - 17.0),
            Vec2::new(114.0, 34.0),
        );
        let resp = ui.interact(install, egui::Id::new("vb-install"), Sense::click());
        let fill = if !can_install {
            theme::white(0.06)
        } else if resp.hovered() {
            theme::ACCENT
        } else {
            theme::fade(theme::ACCENT, 0.9)
        };
        p.rect_filled(install, theme::md(), fill);
        p.text(
            install.center(),
            Align2::CENTER_CENTER,
            if self.dl.is_some() { "下载中…" } else { "安装" },
            FontId::proportional(13.0),
            if can_install { theme::TEXT } else { theme::TEXT_FAINT },
        );

        if resp.clicked() && can_install {
            let loader_version = if vanilla {
                None
            } else {
                let idx = self.browser.loader_idx.min(self.browser.loaders.len() - 1);
                Some(self.browser.loaders[idx].clone())
            };
            self.start_download(download::InstallRequest {
                mc: picked,
                loader: self.browser.tab,
                loader_version,
            });
            self.browser.open = false;
        }
    }

    fn stop_game(&mut self) {
        if let Some(game) = &mut self.game {
            game.stop();
        }
        self.game = None;
        self.status = "已结束游戏".to_owned();
    }

    fn poll_game(&mut self) {
        let Some(game) = &mut self.game else {
            return;
        };
        if game.running() {
            self.logs = game.logs();
            return;
        }
        let note = game.exit_note().unwrap_or_else(|| "游戏已退出".to_owned());
        self.logs = game.logs();
        self.game = None;
        self.status = note;
    }

    fn poll_background(&mut self) {
        if let Some(rx) = self.share_rx.take() {
            match rx.try_recv() {
                Ok(Ok(share)) => {
                    self.qr_cache = None;
                    self.status = format!("正在分享 {}（{}）", share.name, share.url());
                    self.share = Some(share);
                    self.share_prog = None;
                }
                Ok(Err(e)) => {
                    self.share_error = e;
                    self.share_prog = None;
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.share_rx = Some(rx),
                Err(_) => {
                    self.share_error = "打包线程意外退出".to_owned();
                    self.share_prog = None;
                }
            }
        }
        if let Some(rx) = self.recv_rx.take() {
            match rx.try_recv() {
                Ok(Ok(dir)) => {
                    self.versions = scan_versions(&self.game_dir);
                    self.status = format!("已接收实例：{dir}");
                    self.recv_url.clear();
                }
                Ok(Err(e)) => self.status = format!("接收失败：{e}"),
                Err(std::sync::mpsc::TryRecvError::Empty) => self.recv_rx = Some(rx),
                Err(_) => self.status = "接收线程意外退出".to_owned(),
            }
        }
        if let Some(rx) = self.p2p_rx.take() {
            match rx.try_recv() {
                Ok(Ok(guest)) => {
                    self.p2p_error.clear();
                    self.status = format!(
                        "已加入房间 · 本地代理 {}",
                        guest.proxy_port.unwrap_or(0)
                    );
                    self.p2p_guest = Some(guest);
                }
                Ok(Err(e)) => {
                    self.p2p_error = e;
                    self.status = "连接房间失败".to_owned();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.p2p_rx = Some(rx),
                Err(_) => self.p2p_error = "连接线程意外退出".to_owned(),
            }
        }
        if let Some(rx) = self.p2p_file_rx.take() {
            match rx.try_recv() {
                Ok(Ok(note)) => self.status = note,
                Ok(Err(e)) => self.p2p_error = e,
                Err(std::sync::mpsc::TryRecvError::Empty) => self.p2p_file_rx = Some(rx),
                Err(_) => self.p2p_error = "发送线程意外退出".to_owned(),
            }
        }

        if let Some(rx) = self.manifest_rx.take() {
            match rx.try_recv() {
                Ok(Ok(list)) => self.manifest = list,
                Ok(Err(e)) => self.manifest_error = e,
                Err(_) => self.manifest_rx = Some(rx),
            }
        }

        if let Some(rx) = self.login_rx.take() {
            match rx.try_recv() {
                Ok(Ok(session)) => {
                    self.login_error.clear();
                    if !session.game.name.is_empty() {
                        self.cfg.name = session.game.name.clone();
                        save_config(&self.cfg);
                    }
                    account::save(&session);
                    self.status = format!("已登录：{}", session.user.nickname);
                    self.session = Some(session);
                }
                Ok(Err(e)) => self.login_error = e,
                Err(std::sync::mpsc::TryRecvError::Empty) => self.login_rx = Some(rx),
                Err(_) => self.login_error = "登录线程意外退出，请重试".to_owned(),
            }
        }

        // 微软登录：用户码一出来就显示，之后一路报进度
        if let Some(rx) = self.ms_rx.take() {
            match rx.try_recv() {
                Ok(microsoft::Event::Code(code)) => {
                    self.ms_code = Some(code);
                    self.ms_stage = "等待你在浏览器里完成授权…".to_owned();
                    self.ms_rx = Some(rx);
                }
                Ok(microsoft::Event::Authorized) => {
                    self.ms_stage = "已授权，正在换取游戏凭据…".to_owned();
                    self.ms_rx = Some(rx);
                }
                Ok(microsoft::Event::Done(login)) => {
                    let session = account::session_from_microsoft(*login);
                    account::save(&session);
                    self.cfg.name = session.game.name.clone();
                    save_config(&self.cfg);
                    self.status = format!("已登录：{}", session.game.name);
                    self.session = Some(session);
                    self.ms_code = None;
                    self.ms_stage.clear();
                    self.login_error.clear();
                }
                Ok(microsoft::Event::Failed(e)) => {
                    self.login_error = e;
                    self.ms_code = None;
                    self.ms_stage.clear();
                }
                Err(std::sync::mpsc::TryRecvError::Empty) => self.ms_rx = Some(rx),
                Err(_) => {
                    self.ms_rx = None;
                    self.ms_code = None;
                    self.ms_stage.clear();
                }
            }
        }

        if let Some(rx) = self.dl_rx.take() {
            match rx.try_recv() {
                Ok(Ok(path)) => {
                    self.status = format!("已下载到 {path}");
                    self.dl_url.clear();
                }
                Ok(Err(e)) => self.status = format!("下载失败：{e}"),
                Err(std::sync::mpsc::TryRecvError::Empty) => self.dl_rx = Some(rx),
                Err(_) => self.status = "下载线程意外退出".to_owned(),
            }
        }

        if let Some(prog) = self.java_dl.clone() {
            if prog.is_finished() {
                let err = prog.error();
                self.java_dl = None;
                match err {
                    Some(e) => self.status = format!("Java 下载失败：{e}"),
                    None => {
                        self.recheck_java();
                        self.status = "Java 运行时已就绪".to_owned();
                    }
                }
            }
        }

        if let Some(prog) = self.dl.clone() {
            if prog.is_finished() {
                match prog.error() {
                    Some(e) => self.status = format!("下载失败：{e}"),
                    None => {
                        // 加载器版本的目录名是拼出来的，以实际装出来的为准
                        let installed = prog
                            .installed()
                            .unwrap_or_else(|| self.dl_version.clone());
                        self.versions = scan_versions(&self.game_dir);
                        if self.versions.iter().any(|v| *v == installed) {
                            self.version = installed.clone();
                            self.cfg.version = installed.clone();
                            save_config(&self.cfg);
                        }
                        self.status = format!("{installed} 已就绪");
                    }
                }
                self.dl = None;
            }
        }

        // 加载器版本列表：选中某个 MC 版本后异步拉
        if let Some(rx) = self.browser.loaders_rx.take() {
            match rx.try_recv() {
                Ok(Ok(list)) => {
                    self.browser.loaders = list;
                    self.browser.loader_idx = 0;
                }
                Ok(Err(e)) => self.browser.error = e,
                Err(_) => self.browser.loaders_rx = Some(rx),
            }
        }
    }

    /// 重新在系统里找一遍 Java。
    fn recheck_java(&mut self) {
        match java::detect(&self.root) {
            Some(p) => {
                self.java_note = java::describe(&p);
                self.java = p;
            }
            None => {
                self.java_note = "未找到".to_owned();
                self.java = PathBuf::from("java");
            }
        }
    }

    /// 后台下一个 JRE；下完由 poll_background 收尾。
    fn download_java(&mut self) {
        if self.java_dl.is_some() {
            return;
        }
        let prog = download::Progress::new();
        self.java_dl = Some(prog.clone());
        self.status = "正在下载 Java 运行时".to_owned();
        let root = self.root.clone();
        std::thread::spawn(move || {
            if let Err(e) = java::install(&root, 25, prog.clone()) {
                if let Ok(mut slot) = prog.error.lock() {
                    *slot = Some(format!("{e:#}"));
                }
            }
            prog.set_stage("完成");
            prog.finished.store(true, std::sync::atomic::Ordering::Relaxed);
        });
    }

    fn open_dir(&self) {
        let _ = std::process::Command::new("explorer")
            .arg(&self.game_dir)
            .spawn();
    }

    fn running(&mut self) -> bool {
        self.game.as_mut().map(|g| g.running()).unwrap_or(false)
    }

    // ------------------------------------------------------------ 截图

    fn maybe_screenshot(&mut self, ctx: &egui::Context) {
        let Some(path) = self.shot_path.clone() else {
            return;
        };
        if self.frames > 0 {
            return;
        }
        let wait: f64 = std::env::var("CCL_SHOT_WAIT")
            .ok()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1.6);
        let t = ctx.input(|i| i.time);
        if t < wait {
            // 等的时候也要保持出帧，否则界面静止下来时间戳就不再前进
            ctx.request_repaint();
            return;
        }
        self.frames = 1;
        let ctx2 = ctx.clone();
        ctx.send_viewport_cmd(egui::ViewportCommand::Screenshot(
            egui::ScreenshotCallback::new(move |img| {
                let size = img.size();
                let mut buf = Vec::with_capacity(size[0] * size[1] * 4);
                for px in img.pixels() {
                    buf.extend_from_slice(&px.to_array());
                }
                // GUI 子系统下 stderr 是无效句柄，println!/eprintln! 会 panic，
                // 所以这里只写文件，不往控制台打。
                if let Err(e) = image::save_buffer(
                    &path,
                    &buf,
                    size[0] as u32,
                    size[1] as u32,
                    image::ColorType::Rgba8,
                ) {
                    let _ = std::fs::write(
                        Path::new(&path).with_extension("error.txt"),
                        format!("截图失败：{e}"),
                    );
                }
                ctx2.send_viewport_cmd(egui::ViewportCommand::Close);
                ctx2.request_repaint();
            }),
        ));
        // 回调要下一帧才会被派发，这里必须主动要一帧，否则界面一静止就卡住不退出
        ctx.request_repaint();
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        if !self.titlebar_done {
            self.titlebar_done = true;
            dark_title_bar(frame);
        }
        self.time = ctx.input(|i| i.time);
        self.poll_game();
        self.poll_background();
        self.maybe_screenshot(&ctx);

        let full = ui.max_rect();
        let painter = ui.painter().clone();

        // 背景铺满整窗，随鼠标轻微位移
        let parallax = ctx
            .input(|i| i.pointer.latest_pos())
            .map(|p| {
                Vec2::new(
                    (p.x - full.center().x) / full.width() * 2.0,
                    (p.y - full.center().y) / full.height() * 2.0,
                )
            })
            .unwrap_or(Vec2::ZERO);
        glass::backdrop(&painter, full, self.backdrop.as_ref(), parallax, self.time);

        let rail = Rect::from_min_size(full.min, Vec2::new(RAIL_W, full.height()));
        self.rail(ui, &painter, rail);

        let main = Rect::from_min_max(Pos2::new(rail.right(), full.top()), full.max);
        match self.page {
            Page::Home => self.home(ui, &painter, main),
            Page::Versions => self.versions_page(ui, &painter, main),
            Page::Account => self.account_page(ui, &painter, main),
            Page::Transfer => self.transfer_page(ui, &painter, main),
            Page::P2p => self.p2p_page(ui, &painter, main),
            Page::Logs => self.logs_page(ui, &painter, main),
            Page::Settings => self.settings_page(ui, &painter, main),
        }

        // 版本浏览器盖在最上层
        if self.browser.open {
            self.version_browser(ui, &painter, full);
        }

        ctx.request_repaint_after(std::time::Duration::from_millis(16));
    }
}

impl App {
    // ------------------------------------------------------------ 导航

    fn rail(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        glass::hgrad(p, rect, theme::black(0.34), theme::black(0.10));
        p.line_segment(
            [rect.right_top(), rect.right_bottom()],
            Stroke::new(1.0, theme::white(0.055)),
        );

        let mark = Pos2::new(rect.center().x, rect.top() + 38.0);
        cube_icon(p, mark, 24.0, theme::ACCENT);
        p.text(
            Pos2::new(mark.x, mark.y + 26.0),
            Align2::CENTER_CENTER,
            "CCL",
            FontId::proportional(11.0),
            theme::TEXT_DIM,
        );

        let mut y = rect.top() + 100.0;
        let items = [
            (Icon::Play, "开始", Page::Home, "nav-home"),
            (Icon::Layers, "版本", Page::Versions, "nav-versions"),
            (Icon::User, "账号", Page::Account, "nav-account"),
            (Icon::Share, "传输", Page::Transfer, "nav-transfer"),
            (Icon::Link, "联机", Page::P2p, "nav-p2p"),
            (Icon::Lines, "日志", Page::Logs, "nav-logs"),
            (Icon::Sliders, "设置", Page::Settings, "nav-settings"),
        ];
        for (icon, label, page, id) in items {
            let item =
                Rect::from_min_size(Pos2::new(rect.center().x - 32.0, y), Vec2::new(64.0, 56.0));
            if nav_item(ui, p, item, icon, label, self.page == page, id) {
                self.page = page;
            }
            y += 64.0;
        }

        // 底部账号
        let avatar = Rect::from_center_size(
            Pos2::new(rect.center().x, rect.bottom() - 46.0),
            Vec2::splat(32.0),
        );
        let live = self.game.is_some();
        p.circle_filled(
            avatar.center(),
            16.0,
            theme::fade(if live { theme::ACCENT } else { theme::TEXT_DIM }, 0.18),
        );
        p.circle_stroke(
            avatar.center(),
            16.0,
            Stroke::new(
                1.0,
                theme::fade(if live { theme::ACCENT } else { theme::TEXT_DIM }, 0.45),
            ),
        );
        let initial = self
            .cfg
            .name
            .chars()
            .next()
            .map(|c| c.to_uppercase().to_string())
            .unwrap_or_else(|| "P".to_owned());
        p.text(
            avatar.center(),
            Align2::CENTER_CENTER,
            initial,
            FontId::proportional(13.0),
            theme::TEXT,
        );
        p.circle_filled(
            Pos2::new(avatar.right() - 2.0, avatar.bottom() - 3.0),
            3.5,
            if live { theme::ACCENT } else { theme::TEXT_FAINT },
        );
        p.text(
            Pos2::new(rect.center().x, rect.bottom() - 20.0),
            Align2::CENTER_CENTER,
            if live { "运行中" } else { "离线" },
            FontId::proportional(9.5),
            theme::TEXT_FAINT,
        );
    }

    // ------------------------------------------------------------ 首页

    fn home(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let avail = rect.width() - pad * 2.0;
        let col_w = (avail * 0.55).clamp(400.0, 540.0);
        let right_x = x + col_w + 30.0;
        let right_w = (rect.right() - pad - right_x).max(220.0);

        let block_h = 126.0 + 250.0 + 82.0;
        let top = rect.top() + ((rect.height() - block_h) * 0.5).max(34.0);

        let live = self.running();
        let elapsed = self.game.as_ref().map(|g| g.elapsed()).unwrap_or(0.0);

        chip(
            p,
            Rect::from_min_size(Pos2::new(x, top), Vec2::new(132.0, 26.0)),
            &format!("{} 正式版", self.version),
            theme::ACCENT,
        );

        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "CCL",
            FontId::proportional(38.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x + 76.0, top + 66.0),
            Align2::LEFT_BOTTOM,
            &self.version,
            FontId::proportional(15.0),
            theme::TEXT_FAINT,
        );
        p.text(
            Pos2::new(x, top + 90.0),
            Align2::LEFT_TOP,
            "官方客户端 · 离线登录 · 独立游戏目录",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );

        let card = Rect::from_min_size(Pos2::new(x, top + 126.0), Vec2::new(col_w, 250.0));
        let cursor = ui.ctx().pointer_latest_pos();
        glass::glass(p, card, theme::RADIUS_LG, cursor);
        glass::sheen(p, card);

        let inner = card.shrink(24.0);
        cube_icon(
            p,
            Pos2::new(inner.left() + 13.0, inner.top() + 21.0),
            22.0,
            theme::ACCENT,
        );
        p.text(
            Pos2::new(inner.left() + 42.0, inner.top() + 4.0),
            Align2::LEFT_TOP,
            &self.version,
            FontId::proportional(19.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(inner.left() + 42.0, inner.top() + 30.0),
            Align2::LEFT_TOP,
            "官方 jar · Java 25 · 离线模式",
            FontId::proportional(11.5),
            theme::TEXT_FAINT,
        );
        if live {
            chip(
                p,
                Rect::from_min_size(
                    Pos2::new(inner.right() - 76.0, inner.top() + 8.0),
                    Vec2::new(76.0, 24.0),
                ),
                "运行中",
                theme::WARN,
            );
        } else {
            chip(
                p,
                Rect::from_min_size(
                    Pos2::new(inner.right() - 68.0, inner.top() + 8.0),
                    Vec2::new(68.0, 24.0),
                ),
                "已安装",
                theme::ACCENT,
            );
        }

        glass::hairline(
            p,
            Pos2::new(inner.left(), inner.top() + 66.0),
            Pos2::new(inner.right(), inner.top() + 66.0),
        );
        p.text(
            Pos2::new(inner.left(), inner.top() + 80.0),
            Align2::LEFT_TOP,
            format!(
                "内存 {} MB   ·   视距随游戏内设置   ·   离线",
                self.cfg.memory_mb
            ),
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );

        // 次要入口：直接进服务器
        let srv = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 106.0),
            Vec2::new(inner.width(), 38.0),
        );
        let srv_resp = ui.interact(
            srv,
            egui::Id::new("home-server"),
            if live { Sense::hover() } else { Sense::click() },
        );
        if srv_resp.hovered() && !live {
            p.rect_filled(srv, theme::sm(), theme::white(0.05));
        }
        p.text(
            Pos2::new(srv.left() + 10.0, srv.center().y),
            Align2::LEFT_CENTER,
            "进入服务器",
            FontId::proportional(12.0),
            if live { theme::TEXT_FAINT } else { theme::TEXT_DIM },
        );
        p.text(
            Pos2::new(srv.right() - 10.0, srv.center().y),
            Align2::RIGHT_CENTER,
            &self.cfg.addr,
            FontId::proportional(11.0),
            theme::TEXT_FAINT,
        );
        if srv_resp.clicked() && !live {
            self.start_game(Some(self.cfg.addr.trim().to_owned()));
        }

        let btn = Rect::from_min_size(
            Pos2::new(inner.left(), inner.bottom() - 54.0),
            Vec2::new(inner.width(), 54.0),
        );
        if live {
            if solid_button(
                ui,
                p,
                btn,
                "结束游戏",
                theme::WARN,
                true,
                "stop-game",
                false,
            ) {
                self.stop_game();
            }
        } else if primary_button(ui, p, btn, "启动游戏", true, "launch") {
            self.start_game(None);
        }

        // 状态
        let status_y = card.bottom() + 16.0;
        let (color, text) = if live {
            (
                theme::ACCENT,
                format!("游戏运行中   {}", clock(elapsed)),
            )
        } else if self.status.contains("失败") || self.status.contains("异常") {
            (theme::WARN, self.status.clone())
        } else {
            (theme::TEXT_FAINT, self.status.clone())
        };
        p.circle_filled(Pos2::new(x + 4.0, status_y + 7.0), 3.0, color);
        p.text(
            Pos2::new(x + 15.0, status_y),
            Align2::LEFT_TOP,
            text,
            FontId::proportional(11.5),
            color,
        );

        let b1 = Rect::from_min_size(Pos2::new(x, card.bottom() + 46.0), Vec2::new(126.0, 36.0));
        if ghost_button(ui, p, b1, "版本管理", "home-versions") {
            self.page = Page::Versions;
        }
        let b2 = Rect::from_min_size(
            Pos2::new(b1.right() + 10.0, card.bottom() + 46.0),
            Vec2::new(126.0, 36.0),
        );
        if ghost_button(ui, p, b2, "打开目录", "home-open") {
            self.open_dir();
        }

        // 公告
        let news = Rect::from_min_size(
            Pos2::new(right_x, top + 126.0),
            Vec2::new(right_w, 176.0),
        );
        glass::glass(p, news, theme::RADIUS_LG, cursor);
        let ni = news.shrink(22.0);
        p.text(
            ni.left_top(),
            Align2::LEFT_TOP,
            "公告",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );
        let items = [
            ("启动器改用官方客户端", "12-05"),
            ("每个版本独立存档", "12-05"),
            ("支持一键进入服务器", "12-04"),
        ];
        let mut ny = ni.top() + 34.0;
        for (i, (title, date)) in items.iter().enumerate() {
            if i > 0 {
                glass::hairline(
                    p,
                    Pos2::new(ni.left(), ny - 9.0),
                    Pos2::new(ni.right(), ny - 9.0),
                );
            }
            p.text(
                Pos2::new(ni.left(), ny),
                Align2::LEFT_TOP,
                *title,
                FontId::proportional(12.5),
                theme::TEXT,
            );
            p.text(
                Pos2::new(ni.right(), ny + 1.0),
                Align2::RIGHT_TOP,
                *date,
                FontId::proportional(10.5),
                theme::TEXT_DIM,
            );
            ny += 42.0;
        }

        // 运行环境
        let env = Rect::from_min_size(
            Pos2::new(right_x, news.bottom() + 16.0),
            Vec2::new(right_w, 150.0),
        );
        glass::glass(p, env, theme::RADIUS_LG, cursor);
        let ei = env.shrink(22.0);
        p.text(
            ei.left_top(),
            Align2::LEFT_TOP,
            "运行环境",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );
        let rows = [
            ("运行时", "Java 25".to_owned()),
            ("内存", format!("{} MB", self.cfg.memory_mb)),
            ("客户端", "官方 26.3".to_owned()),
        ];
        let mut ey = ei.top() + 32.0;
        for (k, v) in rows {
            p.text(
                Pos2::new(ei.left(), ey),
                Align2::LEFT_TOP,
                k,
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );
            p.text(
                Pos2::new(ei.right(), ey),
                Align2::RIGHT_TOP,
                v,
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );
            ey += 26.0;
        }
    }

    // ------------------------------------------------------------ 版本

    fn versions_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let top = rect.top() + 38.0;

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "版本管理",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "启动器只负责启动，版本文件来自官方安装",
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        let list_top = top + 78.0;
        let list_w = (rect.width() - pad * 2.0 - 26.0).min(560.0).max(360.0);
        // 三个卡片的纵向空间是固定的，列表最多给三行，剩下的留给说明和下载
        let list_h = (self.versions.len() as f32 * 62.0 + 20.0).min(206.0);
        let list = Rect::from_min_size(Pos2::new(x, list_top), Vec2::new(list_w, list_h));
        let cursor = ui.ctx().pointer_latest_pos();
        glass::glass(p, list, theme::RADIUS_LG, cursor);

        let inner = list.shrink(10.0);
        for (i, name) in self.versions.clone().iter().enumerate() {
            let row = Rect::from_min_size(
                Pos2::new(inner.left(), inner.top() + i as f32 * 62.0),
                Vec2::new(inner.width(), 58.0),
            );
            if row.bottom() > inner.bottom() {
                break;
            }
            let selected = *name == self.version;
            let resp = ui.interact(row, egui::Id::new(("ver", i)), Sense::click());
            let fill = if selected {
                theme::white(0.06)
            } else if resp.hovered() {
                theme::white(0.035)
            } else {
                theme::white(0.015)
            };
            p.rect_filled(row, theme::md(), fill);
            if selected {
                p.rect_filled(
                    Rect::from_min_size(
                        Pos2::new(row.left() + 0.5, row.center().y - 14.0),
                        Vec2::new(2.0, 28.0),
                    ),
                    egui::CornerRadius::same(1),
                    theme::ACCENT,
                );
            }
            cube_icon(
                p,
                Pos2::new(row.left() + 34.0, row.center().y),
                20.0,
                if selected { theme::ACCENT } else { theme::TEXT_DIM },
            );
            p.text(
                Pos2::new(row.left() + 58.0, row.center().y - 10.0),
                Align2::LEFT_CENTER,
                name,
                FontId::proportional(15.0),
                theme::TEXT,
            );
            p.text(
                Pos2::new(row.left() + 58.0, row.center().y + 11.0),
                Align2::LEFT_CENTER,
                "官方客户端",
                FontId::proportional(11.0),
                theme::TEXT_DIM,
            );
            p.text(
                Pos2::new(row.right() - 18.0, row.center().y),
                Align2::RIGHT_CENTER,
                if selected { "已选择" } else { "选择" },
                FontId::proportional(11.5),
                if selected { theme::ACCENT } else { theme::TEXT_DIM },
            );
            if resp.clicked() {
                self.version = name.clone();
                self.cfg.version = name.clone();
                save_config(&self.cfg);
            }
        }

        // 说明卡至少要放得下三行文字 + 底部两个按钮，否则文字会被按钮压住
        let notes_h = (294.0 - list_h - 16.0).max(190.0);
        let notes = Rect::from_min_size(
            Pos2::new(x, list.bottom() + 16.0),
            Vec2::new(list_w, notes_h),
        );
        glass::glass(p, notes, theme::RADIUS_LG, cursor);
        let ni = notes.shrink(22.0);
        p.text(
            ni.left_top(),
            Align2::LEFT_TOP,
            "说明",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );
        let lines = [
            "启动器不修改游戏本体",
            "离线登录，每个版本的存档单独存放",
            "进服务器使用官方快速加入参数",
        ];
        let mut ly = ni.top() + 34.0;
        for line in lines {
            p.text(
                Pos2::new(ni.left(), ly),
                Align2::LEFT_TOP,
                format!("·  {line}"),
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );
            ly += 26.0;
        }

        let open = Rect::from_min_size(
            Pos2::new(ni.left(), ni.bottom() - 34.0),
            Vec2::new(104.0, 34.0),
        );
        if ghost_button(ui, p, open, "打开目录", "ver-open") {
            self.open_dir();
        }
        let rescan = Rect::from_min_size(
            Pos2::new(open.right() + 10.0, ni.bottom() - 34.0),
            Vec2::new(104.0, 34.0),
        );
        if ghost_button(ui, p, rescan, "重新扫描", "ver-rescan") {
            self.versions = scan_versions(&self.game_dir);
            if !self.versions.iter().any(|v| *v == self.version) {
                if let Some(first) = self.versions.first() {
                    self.version = first.clone();
                }
            }
        }

        // 添加版本
        let dl_top = notes.bottom() + 16.0;
        let dl_h = (rect.bottom() - 24.0 - dl_top).clamp(110.0, 172.0);
        let dl_card = Rect::from_min_size(Pos2::new(x, dl_top), Vec2::new(list_w, dl_h));
        glass::glass(p, dl_card, theme::RADIUS_LG, cursor);
        let dc = dl_card.shrink2(Vec2::new(20.0, 16.0));
        p.text(
            dc.left_top(),
            Align2::LEFT_TOP,
            "添加版本",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );

        if let Some(prog) = self.dl.clone() {
            let (done, total) = prog.counts();
            let ratio = if total > 0 {
                done as f32 / total as f32
            } else {
                0.0
            };
            p.text(
                Pos2::new(dc.right(), dc.top()),
                Align2::RIGHT_TOP,
                format!("{}  {:.0}%", prog.stage(), ratio * 100.0),
                FontId::proportional(10.5),
                theme::TEXT_FAINT,
            );
            let bar = Rect::from_min_size(
                Pos2::new(dc.left(), dc.top() + 20.0),
                Vec2::new(dc.width(), 3.0),
            );
            p.rect_filled(bar, egui::CornerRadius::same(2), theme::white(0.10));
            p.rect_filled(
                Rect::from_min_size(bar.min, Vec2::new(bar.width() * ratio, 3.0)),
                egui::CornerRadius::same(2),
                theme::fade(theme::ACCENT, 0.85),
            );
            p.text(
                Pos2::new(dc.left(), dc.top() + 34.0),
                Align2::LEFT_TOP,
                &self.dl_version,
                FontId::proportional(11.5),
                theme::TEXT,
            );
        } else {
            p.text(
                Pos2::new(dc.left(), dc.top() + 26.0),
                Align2::LEFT_TOP,
                "正式版、快照、远古版本，以及 Fabric / Quilt /",
                FontId::proportional(11.5),
                theme::TEXT_FAINT,
            );
            p.text(
                Pos2::new(dc.left(), dc.top() + 44.0),
                Align2::LEFT_TOP,
                "Forge / NeoForge / LabyMod 五种加载器。",
                FontId::proportional(11.5),
                theme::TEXT_FAINT,
            );
            let open = Rect::from_min_size(
                Pos2::new(dc.left(), dc.bottom() - 40.0),
                Vec2::new(dc.width(), 40.0),
            );
            if ghost_button(ui, p, open, "打开版本库", "open-browser") {
                self.browser.open = true;
                self.browser.error.clear();
            }
        }

        // 详情
        let left_total = list_h + 16.0 + notes_h;
        let detail = Rect::from_min_size(
            Pos2::new(list.right() + 26.0, list_top),
            Vec2::new(rect.right() - pad - list.right() - 26.0, left_total),
        );
        glass::glass(p, detail, theme::RADIUS_LG, cursor);
        let di = detail.shrink(24.0);
        p.text(
            di.left_top(),
            Align2::LEFT_TOP,
            "版本详情",
            FontId::proportional(12.5),
            theme::TEXT_DIM,
        );
        p.text(
            Pos2::new(di.left(), di.top() + 26.0),
            Align2::LEFT_TOP,
            &self.version,
            FontId::proportional(20.0),
            theme::TEXT,
        );
        glass::hairline(
            p,
            Pos2::new(di.left(), di.top() + 62.0),
            Pos2::new(di.right(), di.top() + 62.0),
        );
        let info = [
            ("来源", "官方安装"),
            ("Java", "25"),
            ("登录", "离线"),
            ("存档", "instances/<版本>"),
        ];
        let mut iy = di.top() + 76.0;
        for (k, v) in info {
            p.text(
                Pos2::new(di.left(), iy),
                Align2::LEFT_TOP,
                k,
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );
            p.text(
                Pos2::new(di.right(), iy),
                Align2::RIGHT_TOP,
                v,
                FontId::proportional(11.5),
                theme::TEXT,
            );
            iy += 30.0;
        }

        let btn = Rect::from_min_size(
            Pos2::new(di.left(), di.bottom() - 48.0),
            Vec2::new(di.width(), 48.0),
        );
        if primary_button(ui, p, btn, "启动游戏", true, "launch-ver") {
            self.start_game(None);
        }
    }

    // ------------------------------------------------------------ 账号

    fn account_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let top = rect.top() + 38.0;

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "账号",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "登录后游戏内直接是正版身份，不再只显示离线名字",
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        // ── tab ────────────────────────────────────────────────────────
        let tab_y = top + 74.0;
        let tabs = [
            (AccountTab::Ccl, "CCL 账号", "acc-tab-ccl"),
            (AccountTab::Microsoft, "微软账号", "acc-tab-ms"),
        ];
        let mut tx = x;
        for (tab, label, id) in tabs {
            let w = if label.len() > 5 { 104.0 } else { 88.0 };
            let r = Rect::from_min_size(Pos2::new(tx, tab_y), Vec2::new(w, 34.0));
            let resp = ui.interact(r, egui::Id::new(id), Sense::click());
            let active = self.account_tab == tab;
            p.rect_filled(
                r,
                theme::RADIUS_SM,
                if active {
                    theme::fade(theme::ACCENT, 0.20)
                } else if resp.hovered() {
                    theme::white(0.07)
                } else {
                    theme::white(0.04)
                },
            );
            if active {
                p.rect_stroke(
                    r,
                    theme::RADIUS_SM,
                    Stroke::new(1.0, theme::fade(theme::ACCENT, 0.55)),
                    StrokeKind::Inside,
                );
            }
            p.text(
                r.center(),
                Align2::CENTER_CENTER,
                label,
                FontId::proportional(12.5),
                if active { theme::TEXT } else { theme::TEXT_DIM },
            );
            if resp.clicked() {
                self.account_tab = tab;
                self.login_error.clear();
            }
            tx = r.right() + 8.0;
        }

        let cursor = ui.ctx().pointer_latest_pos();
        let card = Rect::from_min_size(Pos2::new(x, tab_y + 48.0), Vec2::new(470.0, 332.0));
        glass::glass(p, card, theme::RADIUS_LG, cursor);
        let inner = card.shrink(28.0);

        // 当前 tab 对应的账号已登录时才显示资料卡；
        // 用微软账号登录后切到 CCL tab，应该看到的是登录表单而不是同一张卡
        let tab_session = self
            .session
            .clone()
            .filter(|s| (s.kind == account::Kind::Ccl) == (self.account_tab == AccountTab::Ccl));
        if let Some(session) = tab_session {
            let microsoft = session.kind == account::Kind::Microsoft;
            let avatar = Pos2::new(inner.left() + 26.0, inner.top() + 26.0);
            p.circle_filled(avatar, 22.0, theme::fade(theme::ACCENT, 0.18));
            p.circle_stroke(avatar, 22.0, Stroke::new(1.0, theme::fade(theme::ACCENT, 0.45)));
            let initial = session
                .game
                .name
                .chars()
                .next()
                .or_else(|| session.user.nickname.chars().next())
                .map(|c| c.to_uppercase().to_string())
                .unwrap_or_else(|| "C".to_owned());
            p.text(
                avatar,
                Align2::CENTER_CENTER,
                initial,
                FontId::proportional(17.0),
                theme::TEXT,
            );

            let title = if session.game.name.is_empty() {
                session.user.nickname.clone()
            } else {
                session.game.name.clone()
            };
            p.text(
                Pos2::new(avatar.x + 36.0, avatar.y - 16.0),
                Align2::LEFT_CENTER,
                &title,
                FontId::proportional(17.0),
                theme::TEXT,
            );
            p.text(
                Pos2::new(avatar.x + 36.0, avatar.y + 6.0),
                Align2::LEFT_CENTER,
                if microsoft {
                    "微软账号".to_owned()
                } else {
                    format!("@{}", session.user.username)
                },
                FontId::proportional(11.5),
                theme::TEXT_FAINT,
            );

            glass::hairline(
                p,
                Pos2::new(inner.left(), inner.top() + 76.0),
                Pos2::new(inner.right(), inner.top() + 76.0),
            );

            let rows = [
                ("认证方式", if microsoft { "微软 Xbox Live" } else { "CCL 登录服" }.to_owned()),
                (
                    "游戏内名字",
                    if session.game.name.is_empty() {
                        "—".to_owned()
                    } else {
                        session.game.name.clone()
                    },
                ),
                (
                    "UUID",
                    if session.game.uuid.is_empty() {
                        "—".to_owned()
                    } else {
                        session.game.uuid.clone()
                    },
                ),
                (
                    "状态",
                    if session.game.is_live() {
                        "已就绪，可直接进游戏".to_owned()
                    } else {
                        "缺游戏凭据，请重新登录".to_owned()
                    },
                ),
            ];
            let mut ry = inner.top() + 94.0;
            for (k, v) in rows {
                p.text(
                    Pos2::new(inner.left(), ry),
                    Align2::LEFT_TOP,
                    k,
                    FontId::proportional(11.5),
                    theme::TEXT_DIM,
                );
                p.text(
                    Pos2::new(inner.right(), ry),
                    Align2::RIGHT_TOP,
                    v,
                    FontId::proportional(11.5),
                    theme::TEXT,
                );
                ry += 28.0;
            }

            let logout = Rect::from_min_size(
                Pos2::new(inner.left(), inner.bottom() - 38.0),
                Vec2::new(104.0, 38.0),
            );
            if ghost_button(ui, p, logout, "退出登录", "acc-logout") {
                account::clear();
                self.session = None;
                self.status = "已退出账号".to_owned();
            }
            let web = Rect::from_min_size(
                Pos2::new(logout.right() + 10.0, inner.bottom() - 38.0),
                Vec2::new(124.0, 38.0),
            );
            let web_label = if microsoft { "账号管理" } else { "个人主页" };
            if ghost_button(ui, p, web, web_label, "acc-web") {
                let url = if microsoft {
                    "https://www.xbox.com/play"
                } else {
                    "https://zh.ccl.caiwenjun.top"
                };
                let _ = std::process::Command::new("explorer").arg(url).spawn();
            }
            return;
        }

        match self.account_tab {
            AccountTab::Ccl => self.ccl_login_form(ui, p, inner),
            AccountTab::Microsoft => self.microsoft_login_form(ui, p, inner),
        }
    }

    /// CCL 账号：网页端凭据 + 游戏内 yggdrasil 凭据一次拿齐。
    fn ccl_login_form(&mut self, ui: &mut egui::Ui, p: &egui::Painter, inner: Rect) {
        p.text(
            inner.left_top(),
            Align2::LEFT_TOP,
            "登录 CCL 账号",
            FontId::proportional(15.0),
            theme::TEXT,
        );

        let mut y = inner.top() + 30.0;
        y = labeled_input(
            ui,
            p,
            inner.left(),
            y,
            inner.width(),
            "用户名或邮箱",
            &mut self.login_name,
            "acc-name",
            false,
        );
        y = labeled_input(
            ui,
            p,
            inner.left(),
            y,
            inner.width(),
            "密码",
            &mut self.login_pass,
            "acc-pass",
            true,
        );

        // 动态码很窄，和登录按钮并排放，省一行高度
        p.text(
            Pos2::new(inner.left(), y),
            Align2::LEFT_TOP,
            "动态码（开了两步验证才填）",
            FontId::proportional(11.5),
            theme::TEXT_FAINT,
        );
        let code_rect =
            Rect::from_min_size(Pos2::new(inner.left(), y + 18.0), Vec2::new(120.0, 38.0));
        input_box(ui, p, code_rect, &mut self.login_code, "acc-code", false);

        let btn = Rect::from_min_size(
            Pos2::new(code_rect.right() + 10.0, y + 18.0),
            Vec2::new(inner.right() - code_rect.right() - 10.0, 38.0),
        );
        let busy = self.login_rx.is_some();
        let ready =
            !busy && !self.login_name.trim().is_empty() && !self.login_pass.is_empty();
        if primary_button(
            ui,
            p,
            btn,
            if busy { "登录中…" } else { "登录" },
            ready,
            "acc-login",
        ) {
            self.login_error.clear();
            self.login_rx = Some(account::login_ccl_async(
                self.login_name.trim().to_owned(),
                self.login_pass.clone(),
                self.login_code.trim().to_owned(),
            ));
        }

        let mut note_y = code_rect.bottom() + 14.0;
        if !self.login_error.is_empty() {
            p.text(
                Pos2::new(inner.left(), note_y),
                Align2::LEFT_TOP,
                &self.login_error,
                FontId::proportional(11.5),
                theme::WARN,
            );
            note_y += 20.0;
        }
        p.text(
            Pos2::new(inner.left(), note_y),
            Align2::LEFT_TOP,
            "没有账号？在 zh.ccl.caiwenjun.top 注册",
            FontId::proportional(11.0),
            theme::TEXT_FAINT,
        );
    }

    /// 微软账号：device code，用户去浏览器输码，这边轮询。
    fn microsoft_login_form(&mut self, ui: &mut egui::Ui, p: &egui::Painter, inner: Rect) {
        p.text(
            inner.left_top(),
            Align2::LEFT_TOP,
            "登录微软账号",
            FontId::proportional(15.0),
            theme::TEXT,
        );

        let Some(code) = self.ms_code.clone() else {
            let mut y = inner.top() + 34.0;
            for line in [
                "用正版 Microsoft 账号登录，进游戏就是正版身份，",
                "支持正版服务器和皮肤。启动器不会保存你的密码。",
            ] {
                p.text(
                    Pos2::new(inner.left(), y),
                    Align2::LEFT_TOP,
                    line,
                    FontId::proportional(11.5),
                    theme::TEXT_DIM,
                );
                y += 20.0;
            }

            let btn = Rect::from_min_size(
                Pos2::new(inner.left(), y + 14.0),
                Vec2::new(inner.width(), 44.0),
            );
            let busy = self.ms_rx.is_some();
            if primary_button(
                ui,
                p,
                btn,
                if busy { "正在申请登录码…" } else { "使用微软账号登录" },
                !busy,
                "acc-ms-start",
            ) {
                self.login_error.clear();
                self.ms_stage = "正在申请登录码…".to_owned();
                self.ms_cancel = Arc::new(AtomicBool::new(false));
                self.ms_rx = Some(account::login_microsoft_async(self.ms_cancel.clone()));
            }

            let mut note_y = btn.bottom() + 14.0;
            if !self.login_error.is_empty() {
                p.text(
                    Pos2::new(inner.left(), note_y),
                    Align2::LEFT_TOP,
                    &self.login_error,
                    FontId::proportional(11.5),
                    theme::WARN,
                );
                note_y += 20.0;
            }
            if !self.ms_stage.is_empty() && self.ms_rx.is_some() {
                p.text(
                    Pos2::new(inner.left(), note_y),
                    Align2::LEFT_TOP,
                    &self.ms_stage,
                    FontId::proportional(11.5),
                    theme::TEXT_DIM,
                );
            }
            p.text(
                Pos2::new(inner.left(), inner.bottom() - 18.0),
                Align2::LEFT_TOP,
                "需要一个已购买 Minecraft 的微软账号",
                FontId::proportional(11.0),
                theme::TEXT_FAINT,
            );
            return;
        };

        p.text(
            Pos2::new(inner.left(), inner.top() + 26.0),
            Align2::LEFT_TOP,
            "在浏览器打开下面的网址，输入这个代码：",
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );

        // 代码块：等宽 + 字距，读起来不容易错位
        let box_rect = Rect::from_min_size(
            Pos2::new(inner.left(), inner.top() + 52.0),
            Vec2::new(inner.width(), 62.0),
        );
        glass::well(p, box_rect, theme::RADIUS_SM, false);
        p.text(
            box_rect.center(),
            Align2::CENTER_CENTER,
            code.user_code
                .chars()
                .map(|c| c.to_string())
                .collect::<Vec<_>>()
                .join(" "),
            FontId::monospace(24.0),
            theme::TEXT,
        );

        p.text(
            Pos2::new(inner.left(), box_rect.bottom() + 12.0),
            Align2::LEFT_TOP,
            format!("网址：{}", code.verification_uri),
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );

        let row_y = box_rect.bottom() + 38.0;
        let copy = Rect::from_min_size(Pos2::new(inner.left(), row_y), Vec2::new(104.0, 38.0));
        if ghost_button(ui, p, copy, "复制代码", "acc-ms-copy") {
            ui.ctx().copy_text(code.user_code.clone());
            self.status = "登录码已复制".to_owned();
        }
        let open = Rect::from_min_size(
            Pos2::new(copy.right() + 10.0, row_y),
            Vec2::new(124.0, 38.0),
        );
        if ghost_button(ui, p, open, "打开页面", "acc-ms-open") {
            microsoft::open_browser(&code.verification_uri);
        }
        let cancel = Rect::from_min_size(
            Pos2::new(open.right() + 10.0, row_y),
            Vec2::new(96.0, 38.0),
        );
        if ghost_button(ui, p, cancel, "取消", "acc-ms-cancel") {
            account::cancel(&self.ms_cancel);
            self.ms_rx = None;
            self.ms_code = None;
            self.ms_stage.clear();
            self.status = "已取消微软登录".to_owned();
        }

        let mut note_y = row_y + 50.0;
        let note = if self.ms_stage.is_empty() {
            "等待你在浏览器里完成授权…"
        } else {
            &self.ms_stage
        };
        p.text(
            Pos2::new(inner.left(), note_y),
            Align2::LEFT_TOP,
            note,
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );
        note_y += 20.0;
        if !self.login_error.is_empty() {
            p.text(
                Pos2::new(inner.left(), note_y),
                Align2::LEFT_TOP,
                &self.login_error,
                FontId::proportional(11.5),
                theme::WARN,
            );
        }
    }
    // ------------------------------------------------------------ 局域网传输

    fn transfer_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let avail = rect.width() - pad * 2.0;
        let top = rect.top() + 38.0;

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "局域网传输",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "同一 Wi-Fi 下扫码即可取走存档和 mods，不用数据线、不用网盘",
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        let card_top = top + 78.0;
        let card_h = (rect.bottom() - 44.0 - card_top).clamp(360.0, 470.0);
        let left_w = (avail * 0.56).clamp(400.0, 560.0);
        let right_x = x + left_w + 24.0;
        let right_w = (rect.right() - pad - right_x).max(240.0);
        let cursor = ui.ctx().pointer_latest_pos();

        // ---------------- 左卡：分享
        let left = Rect::from_min_size(Pos2::new(x, card_top), Vec2::new(left_w, card_h));
        glass::glass(p, left, theme::RADIUS_LG, cursor);
        glass::sheen(p, left);
        let li = left.shrink(24.0);

        p.text(
            Pos2::new(li.left(), li.top()),
            Align2::LEFT_TOP,
            "分享实例",
            FontId::proportional(15.5),
            theme::TEXT,
        );

        // 先把分享状态取出来，避免后面借用冲突
        let share_info = self
            .share
            .as_ref()
            .map(|s| (s.url(), s.name.clone(), s.size, s.downloads.clone(), s.uploads.clone()));

        if let Some((url, name, size, hits, ups)) = share_info {
            p.text(
                Pos2::new(li.left(), li.top() + 26.0),
                Align2::LEFT_TOP,
                format!("{} · {}", name, human_size(size)),
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );

            // 二维码：白底 + 深色模块，扫码器只认对比度
            let qr_side = (li.width() - 60.0).min(li.height() - 190.0).clamp(120.0, 190.0);
            if self.qr_cache.as_ref().map(|c| c.0.as_str()) != Some(url.as_str()) {
                self.qr_cache = lanshare::qr_matrix(&url).map(|(w, m)| (url.clone(), w, m));
            }
            let qr_box = Rect::from_center_size(
                Pos2::new(li.center().x, li.top() + 62.0 + qr_side * 0.5),
                Vec2::splat(qr_side),
            );
            p.rect_filled(
                qr_box.expand(10.0),
                egui::CornerRadius::same(10),
                Color32::WHITE,
            );
            if let Some((_, width, matrix)) = &self.qr_cache {
                if *width > 0 {
                    let margin = 2usize;
                    let cells = (*width + margin * 2) as f32;
                    let step = qr_side / cells;
                    for y in 0..*width {
                        for xx in 0..*width {
                            if !matrix[y * width + xx] {
                                continue;
                            }
                            let px = qr_box.left() + (xx + margin) as f32 * step;
                            let py = qr_box.top() + (y + margin) as f32 * step;
                            p.rect_filled(
                                Rect::from_min_size(Pos2::new(px, py), Vec2::splat(step + 0.4)),
                                0.0,
                                theme::black(0.92),
                            );
                        }
                    }
                }
            }

            let url_y = qr_box.bottom() + 26.0;
            p.text(
                Pos2::new(li.center().x, url_y),
                Align2::CENTER_CENTER,
                &url,
                FontId::proportional(12.5),
                theme::ACCENT,
            );
            p.text(
                Pos2::new(li.center().x, url_y + 22.0),
                Align2::CENTER_CENTER,
                format!(
                    "手机连同一 Wi-Fi 扫码 · 下载 {} 次 / 回传 {} 次",
                    hits.load(Ordering::Relaxed),
                    ups.load(Ordering::Relaxed)
                ),
                FontId::proportional(11.0),
                theme::TEXT_FAINT,
            );

            let btn_y = li.bottom() - 18.0;
            let copy = Rect::from_min_size(
                Pos2::new(li.center().x - 152.0, btn_y - 18.0),
                Vec2::new(140.0, 36.0),
            );
            let stop = Rect::from_min_size(
                Pos2::new(li.center().x + 12.0, btn_y - 18.0),
                Vec2::new(140.0, 36.0),
            );
            if ghost_button(ui, p, copy, "复制链接", "share-copy") {
                ui.ctx().copy_text(url.clone());
                self.status = "链接已复制".to_owned();
            }
            if ghost_button(ui, p, stop, "停止分享", "share-stop") {
                self.share = None;
                self.qr_cache = None;
                self.status = "已停止分享".to_owned();
            }
        } else {
            let busy = self.share_prog.is_some();
            let sub = if busy {
                "正在打包…".to_owned()
            } else {
                "选一个实例，打包后在局域网发布".to_owned()
            };
            p.text(
                Pos2::new(li.left(), li.top() + 26.0),
                Align2::LEFT_TOP,
                sub,
                FontId::proportional(11.5),
                theme::TEXT_DIM,
            );

            let instances = scan_instances(&self.game_dir);
            let list_top = li.top() + 58.0;
            let row_h = 40.0;
            let max_rows = ((li.bottom() - 78.0 - list_top) / row_h).floor().max(1.0) as usize;

            if instances.is_empty() {
                p.text(
                    Pos2::new(li.left(), list_top + 6.0),
                    Align2::LEFT_TOP,
                    "还没有实例目录。先启动一次游戏，存档会生成在",
                    FontId::proportional(12.0),
                    theme::TEXT_FAINT,
                );
                p.text(
                    Pos2::new(li.left(), list_top + 26.0),
                    Align2::LEFT_TOP,
                    "game/instances/<版本>/ 下面。",
                    FontId::proportional(12.0),
                    theme::TEXT_FAINT,
                );
            }

            for (i, name) in instances.iter().take(max_rows).enumerate() {
                let row = Rect::from_min_size(
                    Pos2::new(li.left(), list_top + i as f32 * row_h),
                    Vec2::new(li.width(), row_h - 6.0),
                );
                let picked = self.share_target == *name;
                let resp = ui.interact(
                    row,
                    egui::Id::new(("share-row", name)),
                    Sense::click(),
                );
                if picked {
                    p.rect_filled(row, theme::md(), theme::fade(theme::ACCENT, 0.14));
                    p.rect_stroke(
                        row,
                        theme::md(),
                        Stroke::new(1.0, theme::fade(theme::ACCENT, 0.45)),
                        StrokeKind::Inside,
                    );
                } else if resp.hovered() {
                    p.rect_filled(row, theme::md(), theme::white(0.04));
                }
                p.text(
                    Pos2::new(row.left() + 14.0, row.center().y),
                    Align2::LEFT_CENTER,
                    name,
                    FontId::proportional(13.0),
                    if picked { theme::TEXT } else { theme::TEXT_DIM },
                );
                let dir = self.game_dir.join("instances").join(name);
                let note = match dir_size(&dir) {
                    Some(0) | None => "空".to_owned(),
                    Some(n) => human_size(n),
                };
                p.text(
                    Pos2::new(row.right() - 14.0, row.center().y),
                    Align2::RIGHT_CENTER,
                    note,
                    FontId::proportional(11.0),
                    theme::TEXT_FAINT,
                );
                if resp.clicked() {
                    self.share_target = name.clone();
                }
            }

            // 打包进度
            if let Some(prog) = &self.share_prog {
                let bar = Rect::from_min_size(
                    Pos2::new(li.left(), li.bottom() - 66.0),
                    Vec2::new(li.width(), 6.0),
                );
                p.rect_filled(bar, egui::CornerRadius::same(3), theme::white(0.08));
                p.rect_filled(
                    Rect::from_min_size(
                        bar.min,
                        Vec2::new(bar.width() * prog.ratio().clamp(0.0, 1.0), bar.height()),
                    ),
                    egui::CornerRadius::same(3),
                    theme::ACCENT,
                );
                p.text(
                    Pos2::new(li.left(), li.bottom() - 52.0),
                    Align2::LEFT_TOP,
                    format!(
                        "{}/{} 个文件 · {}",
                        prog.done.load(Ordering::Relaxed),
                        prog.total.load(Ordering::Relaxed),
                        human_size(prog.bytes.load(Ordering::Relaxed))
                    ),
                    FontId::proportional(11.0),
                    theme::TEXT_FAINT,
                );
            }

            let start = Rect::from_min_size(
                Pos2::new(li.right() - 130.0, li.bottom() - 40.0),
                Vec2::new(130.0, 38.0),
            );
            let can = !busy && !self.share_target.is_empty();
            if primary_button(ui, p, start, "开始分享", can, "share-start") && can {
                self.start_share();
            }
            if !self.share_error.is_empty() {
                p.text(
                    Pos2::new(li.left(), li.bottom() - 24.0),
                    Align2::LEFT_CENTER,
                    trim_note(&self.share_error, 46),
                    FontId::proportional(11.0),
                    theme::WARN,
                );
            }
        }

        // ---------------- 右卡：接收
        let right = Rect::from_min_size(Pos2::new(right_x, card_top), Vec2::new(right_w, card_h));
        glass::glass(p, right, theme::RADIUS_LG, cursor);
        glass::sheen(p, right);
        let ri = right.shrink(24.0);

        p.text(
            Pos2::new(ri.left(), ri.top()),
            Align2::LEFT_TOP,
            "接收实例",
            FontId::proportional(15.5),
            theme::TEXT,
        );
        p.text(
            Pos2::new(ri.left(), ri.top() + 26.0),
            Align2::LEFT_TOP,
            "贴另一台启动器给出的链接，下完自动解到 instances/",
            FontId::proportional(11.5),
            theme::TEXT_DIM,
        );

        let busy = self.recv_rx.is_some();
        let box_rect = Rect::from_min_size(
            Pos2::new(ri.left(), ri.top() + 62.0),
            Vec2::new(ri.width(), 38.0),
        );
        inline_input(ui, p, box_rect, &mut self.recv_url, "recv-url");
        if self.recv_url.is_empty() {
            p.text(
                Pos2::new(box_rect.left() + 14.0, box_rect.center().y),
                Align2::LEFT_CENTER,
                "http://192.168.1.10:8000/",
                FontId::proportional(12.0),
                theme::TEXT_FAINT,
            );
        }

        let btn = Rect::from_min_size(
            Pos2::new(ri.left(), box_rect.bottom() + 12.0),
            Vec2::new(ri.width(), 38.0),
        );
        let can = !busy && !self.recv_url.trim().is_empty();
        if primary_button(ui, p, btn, if busy { "接收中…" } else { "开始接收" }, can, "recv-go") && can {
            self.start_receive();
        }

        let info_y = btn.bottom() + 26.0;
        p.text(
            Pos2::new(ri.left(), info_y),
            Align2::LEFT_TOP,
            "本机地址",
            FontId::proportional(11.0),
            theme::TEXT_FAINT,
        );
        p.text(
            Pos2::new(ri.left(), info_y + 18.0),
            Align2::LEFT_TOP,
            lanshare::local_ip(),
            FontId::proportional(15.0),
            theme::TEXT,
        );

        let tips = [
            "1. 两台设备连同一个 Wi-Fi / 热点",
            "2. 手机扫码：点按钮下实例，或选 zip 回传",
            "3. 回传的 zip 自动解到 instances/",
            "4. 启动器之间传，复制链接贴到下方",
            "5. 传完点「停止分享」，临时包自动删",
        ];
        let mut ty = info_y + 56.0;
        for t in tips {
            p.text(
                Pos2::new(ri.left(), ty),
                Align2::LEFT_TOP,
                t,
                FontId::proportional(11.0),
                theme::TEXT_FAINT,
            );
            ty += 20.0;
        }
    }

    /// 打包 + 起服务，全程在后台线程。
    fn start_share(&mut self) {
        let name = self.share_target.clone();
        if name.is_empty() {
            return;
        }
        let dir = self.game_dir.join("instances").join(&name);
        if !dir.is_dir() {
            self.share_error = "实例目录不存在".to_owned();
            return;
        }
        self.share_error.clear();
        let prog = Arc::new(lanshare::PackProgress::default());
        self.share_prog = Some(prog.clone());

        let (tx, rx) = std::sync::mpsc::channel();
        let task_name = name.clone();
        let game_dir = self.game_dir.clone();
        std::thread::spawn(move || {
            let r = lanshare::pack(&dir, &task_name, &prog)
                .and_then(|zip| lanshare::serve(zip, task_name, game_dir))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
        });
        self.share_rx = Some(rx);
        self.status = format!("正在打包 {name}");
    }

    fn start_receive(&mut self) {
        let url = self.recv_url.trim().to_owned();
        if url.is_empty() {
            return;
        }
        let game_dir = self.game_dir.clone();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = lanshare::receive(&url, &game_dir)
                .map(|p| p.display().to_string())
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
        });
        self.recv_rx = Some(rx);
        self.status = "正在接收实例".to_owned();
    }
    // ------------------------------------------------------------ P2P 联机

    fn p2p_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let avail = rect.width() - pad * 2.0;
        let top = rect.top() + 38.0;
        let cursor = ui.ctx().pointer_latest_pos();

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "P2P 联机",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "房间码连线 · 局域网世界映射到本机 · 顺手把 mod 和存档传过去",
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        let card_top = top + 78.0;
        let card_h = (rect.bottom() - 44.0 - card_top).clamp(360.0, 470.0);
        let left_w = (avail * 0.52).clamp(390.0, 540.0);
        let right_x = x + left_w + 24.0;
        let right_w = (rect.right() - pad - right_x).max(240.0);

        // 左卡：创建房间
        let left = Rect::from_min_size(Pos2::new(x, card_top), Vec2::new(left_w, card_h));
        glass::glass(p, left, theme::RADIUS_LG, cursor);
        glass::sheen(p, left);
        let li = left.shrink(24.0);
        p.text(Pos2::new(li.left(), li.top()), Align2::LEFT_TOP, "创建房间（房主）", FontId::proportional(15.5), theme::TEXT);
        p.text(
            Pos2::new(li.left(), li.top() + 26.0),
            Align2::LEFT_TOP,
            "游戏内对局域网开放后，填下面端口",
            FontId::proportional(11.5), theme::TEXT_DIM,
        );

        let field = |y: f32, w: f32| Rect::from_min_size(Pos2::new(li.left(), y), Vec2::new(w, 36.0));
        let motd_r = field(li.top() + 70.0, li.width() * 0.62);
        let port_r = field(li.top() + 70.0, li.width() * 0.34).translate(Vec2::new(li.width() * 0.66, 0.0));
        inline_input(ui, p, motd_r, &mut self.p2p_motd, "p2p-motd");
        inline_input(ui, p, port_r, &mut self.p2p_port, "p2p-port");
        p.text(Pos2::new(motd_r.left(), motd_r.top() - 12.0), Align2::LEFT_BOTTOM, "世界名", FontId::proportional(10.5), theme::TEXT_FAINT);
        p.text(Pos2::new(port_r.left(), port_r.top() - 12.0), Align2::LEFT_BOTTOM, "LAN 端口", FontId::proportional(10.5), theme::TEXT_FAINT);

        let start = Rect::from_min_size(Pos2::new(li.left(), motd_r.bottom() + 12.0), Vec2::new(li.width(), 38.0));
        let hosting = self.p2p_host.is_some();
        if primary_button(ui, p, start, if hosting { "房间已开放" } else { "开放房间" }, !hosting, "p2p-host") && !hosting {
            self.start_p2p_host();
        }

        let code_y = start.bottom() + 24.0;
        if let Some(host) = &self.p2p_host {
            let room = host.room();
            let code = room.code();
            p.text(Pos2::new(li.left(), code_y), Align2::LEFT_TOP, "把这个房间码发给朋友", FontId::proportional(11.5), theme::TEXT_DIM);
            let box_r = Rect::from_min_size(Pos2::new(li.left(), code_y + 22.0), Vec2::new(li.width() - 108.0, 38.0));
            glass::well(p, box_r, theme::RADIUS_SM, false);
            p.text(Pos2::new(box_r.left() + 12.0, box_r.center().y), Align2::LEFT_CENTER, &code, FontId::proportional(13.0), theme::ACCENT);
            let copy = Rect::from_min_size(Pos2::new(box_r.right() + 8.0, box_r.top()), Vec2::new(100.0, 38.0));
            if ghost_button(ui, p, copy, "复制", "p2p-copy") {
                ui.ctx().copy_text(code);
                self.status = "房间码已复制".to_owned();
            }
            p.text(
                Pos2::new(li.left(), box_r.bottom() + 14.0),
                Align2::LEFT_TOP,
                "跨网时主机需要在路由器上转发这个房间端口",
                FontId::proportional(11.0), theme::TEXT_FAINT,
            );
            let stop = Rect::from_min_size(Pos2::new(li.left(), li.bottom() - 38.0), Vec2::new(li.width(), 36.0));
            if ghost_button(ui, p, stop, "关闭房间", "p2p-stop") {
                self.p2p_host = None;
                self.status = "房间已关闭".to_owned();
            }
        } else {
            p.text(
                Pos2::new(li.left(), code_y),
                Align2::LEFT_TOP,
                "开放房间后，朋友用房间码加入；\n他那边会自动出现一个「局域网世界」。",
                FontId::proportional(11.5), theme::TEXT_FAINT,
            );
        }

        // 右卡：加入 + 传文件
        let right = Rect::from_min_size(Pos2::new(right_x, card_top), Vec2::new(right_w, card_h));
        glass::glass(p, right, theme::RADIUS_LG, cursor);
        glass::sheen(p, right);
        let ri = right.shrink(24.0);
        p.text(Pos2::new(ri.left(), ri.top()), Align2::LEFT_TOP, "加入房间（客人）", FontId::proportional(15.5), theme::TEXT);
        p.text(Pos2::new(ri.left(), ri.top() + 26.0), Align2::LEFT_TOP, "贴房主给的房间码", FontId::proportional(11.5), theme::TEXT_DIM);

        let room_r = Rect::from_min_size(Pos2::new(ri.left(), ri.top() + 62.0), Vec2::new(ri.width(), 38.0));
        inline_input(ui, p, room_r, &mut self.p2p_room, "p2p-room");
        if self.p2p_room.is_empty() {
            p.text(Pos2::new(room_r.left() + 12.0, room_r.center().y), Align2::LEFT_CENTER, "192.168.1.9:12345#0421", FontId::proportional(12.0), theme::TEXT_FAINT);
        }

        let joining = self.p2p_rx.is_some();
        let joined = self.p2p_guest.is_some();
        let join_r = Rect::from_min_size(Pos2::new(ri.left(), room_r.bottom() + 12.0), Vec2::new(ri.width(), 38.0));
        let can_join = !joining && !joined && !self.p2p_room.trim().is_empty();
        if primary_button(ui, p, join_r, if joining { "连接中…" } else if joined { "已连接" } else { "加入房间" }, can_join, "p2p-join") && can_join {
            self.start_p2p_join();
        }

        let info_y = join_r.bottom() + 22.0;
        if let Some(guest) = &self.p2p_guest {
            if let Some(lan) = &guest.lan {
                p.text(Pos2::new(ri.left(), info_y), Align2::LEFT_TOP, "本地代理", FontId::proportional(11.0), theme::TEXT_FAINT);
                p.text(
                    Pos2::new(ri.left(), info_y + 18.0),
                    Align2::LEFT_TOP,
                    format!("{} → {}", guest.proxy_port.unwrap_or(0), lan.port),
                    FontId::proportional(14.0), theme::ACCENT,
                );
            }
            p.text(Pos2::new(ri.left(), info_y + 44.0), Align2::LEFT_TOP, "世界名", FontId::proportional(11.0), theme::TEXT_FAINT);
            p.text(
                Pos2::new(ri.left(), info_y + 62.0),
                Align2::LEFT_TOP,
                trim_note(&guest.lan.as_ref().map(|l| l.motd.clone()).unwrap_or_default(), 28),
                FontId::proportional(13.0), theme::TEXT,
            );
            p.text(
                Pos2::new(ri.left(), info_y + 88.0),
                Align2::LEFT_TOP,
                "打开 Minecraft → 多人游戏，世界会出现在局域网列表里",
                FontId::proportional(11.0), theme::TEXT_FAINT,
            );

            let file_y = ri.bottom() - 132.0;
            let send_r = Rect::from_min_size(Pos2::new(ri.left(), file_y), Vec2::new(ri.width(), 36.0));
            inline_input(ui, p, send_r, &mut self.p2p_send, "p2p-send");
            if self.p2p_send.is_empty() {
                p.text(Pos2::new(send_r.left() + 12.0, send_r.center().y), Align2::LEFT_CENTER, "本地文件路径（mod / 存档 zip）", FontId::proportional(11.5), theme::TEXT_FAINT);
            }
            let go_r = Rect::from_min_size(Pos2::new(ri.left(), send_r.bottom() + 8.0), Vec2::new(ri.width(), 36.0));
            let busy = self.p2p_file_rx.is_some();
            let can_send = !busy && !self.p2p_send.trim().is_empty();
            if primary_button(ui, p, go_r, if busy { "发送中…" } else { "发送文件" }, can_send, "p2p-send-go") && can_send {
                self.start_p2p_send();
            }
            if let Some(prog) = &self.p2p_progress {
                let done = prog.load(Ordering::Relaxed);
                let bar = Rect::from_min_size(Pos2::new(ri.left(), go_r.bottom() + 12.0), Vec2::new(ri.width(), 5.0));
                p.rect_filled(bar, egui::CornerRadius::same(2), theme::white(0.08));
                let total = std::fs::metadata(self.p2p_send.trim()).map(|m| m.len()).unwrap_or(0);
                let ratio = if total > 0 { (done as f32 / total as f32).clamp(0.0, 1.0) } else { 0.0 };
                p.rect_filled(Rect::from_min_size(bar.min, Vec2::new(bar.width() * ratio, bar.height())), egui::CornerRadius::same(2), theme::ACCENT);
                p.text(Pos2::new(ri.left(), bar.bottom() + 6.0), Align2::LEFT_TOP, human_size(done), FontId::proportional(10.5), theme::TEXT_FAINT);
            }
            let leave = Rect::from_min_size(Pos2::new(ri.left(), ri.bottom() - 34.0), Vec2::new(ri.width(), 32.0));
            if ghost_button(ui, p, leave, "离开房间", "p2p-leave") {
                self.p2p_guest = None;
                self.p2p_progress = None;
                self.status = "已离开房间".to_owned();
            }
        } else {
            let tips = [
                "1. 房主先进游戏开 LAN 世界",
                "2. 填写端口，点「开放房间」",
                "3. 复制房间码发给朋友",
                "4. 朋友贴进来点「加入房间」",
                "5. 连上后还能互传文件",
            ];
            let mut ty = info_y;
            for t in tips {
                p.text(Pos2::new(ri.left(), ty), Align2::LEFT_TOP, t, FontId::proportional(11.0), theme::TEXT_FAINT);
                ty += 20.0;
            }
        }

        if !self.p2p_error.is_empty() {
            p.text(Pos2::new(x, left.bottom() + 12.0), Align2::LEFT_TOP, trim_note(&self.p2p_error, 90), FontId::proportional(11.5), theme::WARN);
        }
    }

    fn start_p2p_host(&mut self) {
        let port = self.p2p_port.trim().parse::<u16>().unwrap_or(25565);
        let motd = if self.p2p_motd.trim().is_empty() { "CCL LAN".to_owned() } else { self.p2p_motd.trim().to_owned() };
        let inbox = self.game_dir.join("instances").join("_联机接收");
        let game_dir = self.game_dir.clone();
        match p2p::Host::open(port, &motd, inbox, game_dir) {
            Ok(host) => {
                let code = host.room().code();
                self.status = format!("房间已开放：{code}");
                self.p2p_error.clear();
                self.p2p_host = Some(host);
            }
            Err(e) => self.p2p_error = format!("{e:#}"),
        }
    }

    fn start_p2p_join(&mut self) {
        let code = self.p2p_room.trim().to_owned();
        let (tx, rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            let r = p2p::Room::parse(&code)
                .and_then(|room| p2p::Guest::join(&room))
                .map_err(|e| format!("{e:#}"));
            let _ = tx.send(r);
        });
        self.p2p_rx = Some(rx);
        self.p2p_error.clear();
        self.status = "正在连接房间".to_owned();
    }

    fn start_p2p_send(&mut self) {
        let Some(guest) = self.p2p_guest.as_mut() else { return };
        let path = PathBuf::from(self.p2p_send.trim());
        let progress = Arc::new(AtomicU64::new(0));
        let (tx, rx) = std::sync::mpsc::channel();
        match guest.send_file(&path, Some(progress.clone())) {
            Ok(()) => {
                let note = format!("已发送 {}", path.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default());
                let _ = tx.send(Ok(note.clone()));
                self.status = note;
            }
            Err(e) => {
                let _ = tx.send(Err(format!("{e:#}")));
            }
        }
        self.p2p_file_rx = Some(rx);
        self.p2p_progress = Some(progress);
    }

    // ------------------------------------------------------------ 日志

    fn logs_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let top = rect.top() + 38.0;

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "日志",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        let live = self.running();
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            if live {
                "游戏运行中，日志实时刷新"
            } else if self.logs.is_empty() {
                "还没有启动过游戏"
            } else {
                "上一次运行的输出"
            },
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        let card = Rect::from_min_size(
            Pos2::new(x, top + 78.0),
            Vec2::new(
                (rect.width() - pad * 2.0).min(880.0),
                rect.bottom() - 40.0 - (top + 78.0),
            ),
        );
        glass::glass(p, card, theme::RADIUS_LG, None);
        let inner = card.shrink(20.0);

        // 只显示能放下的最后若干行
        let line_h = 17.0;
        let fit = (inner.height() / line_h).floor().max(1.0) as usize;
        let start = self.logs.len().saturating_sub(fit);
        let mut y = inner.top() + 2.0;
        for line in &self.logs[start..] {
            p.text(
                Pos2::new(inner.left(), y),
                Align2::LEFT_TOP,
                line,
                FontId::monospace(11.5),
                theme::TEXT_DIM,
            );
            y += line_h;
        }

        let clear = Rect::from_min_size(
            Pos2::new(inner.right() - 72.0, inner.top() - 6.0),
            Vec2::new(72.0, 30.0),
        );
        if ghost_button(ui, p, clear, "清空", "log-clear") {
            self.logs.clear();
        }
    }

    // ------------------------------------------------------------ 设置

    fn settings_page(&mut self, ui: &mut egui::Ui, p: &egui::Painter, rect: Rect) {
        let pad = 44.0;
        let x = rect.left() + pad;
        let top = rect.top() + 38.0;

        p.text(
            Pos2::new(x, top),
            Align2::LEFT_TOP,
            "设置",
            FontId::proportional(26.0),
            theme::TEXT,
        );
        p.text(
            Pos2::new(x, top + 40.0),
            Align2::LEFT_TOP,
            "改动会立即保存到本机",
            FontId::proportional(12.0),
            theme::TEXT_DIM,
        );

        let rows = 6;
        let card_w = (rect.width() - pad * 2.0).min(760.0);
        let card = Rect::from_min_size(
            Pos2::new(x, top + 78.0),
            Vec2::new(card_w, rows as f32 * 58.0 + 24.0),
        );
        let cursor = ui.ctx().pointer_latest_pos();
        glass::glass(p, card, theme::RADIUS_LG, cursor);

        let inner = card.shrink2(Vec2::new(24.0, 12.0));
        let ctrl_r = inner.right();
        let mut changed = false;

        for i in 0..rows {
            let row = Rect::from_min_size(
                Pos2::new(inner.left(), inner.top() + i as f32 * 58.0),
                Vec2::new(inner.width(), 58.0),
            );
            if i > 0 {
                glass::hairline(
                    p,
                    Pos2::new(row.left(), row.top()),
                    Pos2::new(row.right(), row.top()),
                );
            }
            let cy = row.center().y;
            match i {
                0 => {
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "玩家名",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );
                    let box_rect = Rect::from_min_size(
                        Pos2::new(ctrl_r - 240.0, cy - 18.0),
                        Vec2::new(240.0, 36.0),
                    );
                    if inline_input(ui, p, box_rect, &mut self.cfg.name, "set-name") {
                        changed = true;
                    }
                }
                1 => {
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "服务器地址",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );
                    let box_rect = Rect::from_min_size(
                        Pos2::new(ctrl_r - 240.0, cy - 18.0),
                        Vec2::new(240.0, 36.0),
                    );
                    if inline_input(ui, p, box_rect, &mut self.cfg.addr, "set-addr") {
                        changed = true;
                    }
                }
                2 => {
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "分配内存",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );
                    p.text(
                        Pos2::new(ctrl_r, cy),
                        Align2::RIGHT_CENTER,
                        format!("{} MB", self.cfg.memory_mb),
                        FontId::proportional(11.5),
                        theme::TEXT_DIM,
                    );
                    let track = Rect::from_min_size(
                        Pos2::new(ctrl_r - 70.0 - 180.0, cy - 10.0),
                        Vec2::new(180.0, 20.0),
                    );
                    let mut v = self.cfg.memory_mb as f32;
                    if slider(ui, p, track, "set-mem", &mut v, 1024.0, 8192.0) {
                        self.cfg.memory_mb = ((v / 512.0).round() * 512.0) as u32;
                        changed = true;
                    }
                }
                3 => {
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "游戏目录",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );
                    let open = Rect::from_min_size(
                        Pos2::new(ctrl_r - 72.0, cy - 16.0),
                        Vec2::new(72.0, 32.0),
                    );
                    p.text(
                        Pos2::new(open.left() - 14.0, cy),
                        Align2::RIGHT_CENTER,
                        short_path(&self.game_dir),
                        FontId::proportional(11.5),
                        theme::TEXT_DIM,
                    );
                    if ghost_button(ui, p, open, "打开", "set-open") {
                        self.open_dir();
                    }
                }
                4 => {
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "Java 运行时",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );

                    let has_java = self.java.is_file();
                    let busy = self.java_dl.is_some();
                    let btn = Rect::from_min_size(
                        Pos2::new(ctrl_r - 96.0, cy - 16.0),
                        Vec2::new(96.0, 32.0),
                    );

                    // 按钮左边放一行状态：版本摘要 / 未找到 / 下载进度
                    let note = if busy {
                        self.java_dl
                            .as_ref()
                            .map(|d| d.stage())
                            .filter(|s| !s.is_empty())
                            .unwrap_or_else(|| "准备中".to_owned())
                    } else if has_java {
                        trim_note(&self.java_note, 30)
                    } else {
                        "未找到，点右侧下载".to_owned()
                    };
                    p.text(
                        Pos2::new(btn.left() - 14.0, cy),
                        Align2::RIGHT_CENTER,
                        note,
                        FontId::proportional(11.5),
                        theme::TEXT_DIM,
                    );

                    if busy {
                        p.text(
                            Pos2::new(btn.center().x, cy),
                            Align2::CENTER_CENTER,
                            "下载中",
                            FontId::proportional(11.5),
                            theme::TEXT_DIM,
                        );
                    } else if ghost_button(
                        ui,
                        p,
                        btn,
                        if has_java { "重新检测" } else { "下载 Java" },
                        "set-java",
                    ) {
                        if has_java {
                            self.recheck_java();
                        } else {
                            self.download_java();
                        }
                    }
                }
                _ => {
                    // 通用下载：贴个链接就走 aria2，存到 downloads/
                    p.text(
                        Pos2::new(row.left(), cy),
                        Align2::LEFT_CENTER,
                        "下载链接",
                        FontId::proportional(13.0),
                        theme::TEXT,
                    );
                    let busy = self.dl_rx.is_some();
                    let btn = Rect::from_min_size(
                        Pos2::new(ctrl_r - 72.0, cy - 16.0),
                        Vec2::new(72.0, 32.0),
                    );
                    let box_rect = Rect::from_min_size(
                        Pos2::new(btn.left() - 250.0, cy - 18.0),
                        Vec2::new(240.0, 36.0),
                    );
                    inline_input(ui, p, box_rect, &mut self.dl_url, "set-dlurl");
                    if ghost_button(
                        ui,
                        p,
                        btn,
                        if busy { "下载中" } else { "下载" },
                        "set-dl",
                    ) && !busy
                        && !self.dl_url.trim().is_empty()
                    {
                        self.start_file_download();
                    }
                }
            }
        }

        p.text(
            Pos2::new(x, card.bottom() + 18.0),
            Align2::LEFT_TOP,
            "配置文件：%APPDATA%\\CCL\\launcher.cfg",
            FontId::proportional(11.0),
            theme::TEXT_FAINT,
        );

        if changed {
            save_config(&self.cfg);
        }
    }
}

// ---------------------------------------------------------------- 小部件

#[derive(Clone, Copy, PartialEq)]
enum Icon {
    Play,
    Layers,
    User,
    Share,
    Link,
    Lines,
    Sliders,
}

fn nav_item(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    icon: Icon,
    label: &str,
    active: bool,
    id: &str,
) -> bool {
    let resp = ui.interact(rect, egui::Id::new(id), Sense::click());
    if active {
        p.rect_filled(rect, theme::md(), theme::white(0.065));
        p.rect_stroke(
            rect,
            theme::md(),
            Stroke::new(1.0, theme::white(0.09)),
            StrokeKind::Inside,
        );
        p.rect_filled(
            Rect::from_min_size(
                Pos2::new(rect.left() - 0.5, rect.center().y - 11.0),
                Vec2::new(2.0, 22.0),
            ),
            egui::CornerRadius::same(1),
            theme::ACCENT,
        );
    } else if resp.hovered() {
        p.rect_filled(rect, theme::md(), theme::white(0.035));
    }

    let color = if active {
        theme::ACCENT
    } else if resp.hovered() {
        theme::TEXT
    } else {
        theme::TEXT_DIM
    };
    let c = Pos2::new(rect.center().x, rect.top() + 21.0);
    match icon {
        Icon::Play => icon_play(p, c, 16.0, color),
        Icon::Layers => icon_layers(p, c, 16.0, color),
        Icon::User => icon_user(p, c, 16.0, color),
        Icon::Share => icon_share(p, c, 16.0, color),
        Icon::Link => icon_link(p, c, 16.0, color),
        Icon::Lines => icon_lines(p, c, 16.0, color),
        Icon::Sliders => icon_sliders(p, c, 16.0, color),
    }
    p.text(
        Pos2::new(rect.center().x, rect.bottom() - 13.0),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(10.5),
        color,
    );
    resp.clicked()
}

fn icon_play(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let h = s * 0.5;
    let pts = vec![
        Pos2::new(c.x - s * 0.30, c.y - h),
        Pos2::new(c.x + s * 0.44, c.y),
        Pos2::new(c.x - s * 0.30, c.y + h),
    ];
    p.add(egui::Shape::convex_polygon(pts, color, Stroke::NONE));
}

fn icon_layers(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.1, color);
    for i in 0..3 {
        let y = c.y - s * 0.30 + i as f32 * s * 0.30;
        let pts = vec![
            Pos2::new(c.x, y - s * 0.17),
            Pos2::new(c.x + s * 0.54, y),
            Pos2::new(c.x, y + s * 0.17),
            Pos2::new(c.x - s * 0.54, y),
        ];
        p.add(egui::Shape::closed_line(pts, stroke));
    }
}

fn icon_user(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.1, color);
    p.circle_stroke(c + Vec2::new(0.0, -s * 0.22), s * 0.22, stroke);
    let r = s * 0.46;
    let mut pts = Vec::new();
    for i in 0..=12 {
        let a = std::f32::consts::PI + i as f32 / 12.0 * std::f32::consts::PI;
        pts.push(c + Vec2::new(a.cos() * r, s * 0.30 + a.sin() * r * 0.62));
    }
    p.add(egui::Shape::line(pts, stroke));
}

fn icon_lines(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.1, color);
    for i in 0..4 {
        let y = c.y - s * 0.36 + i as f32 * s * 0.24;
        p.line_segment(
            [
                Pos2::new(c.x - s * 0.52, y),
                Pos2::new(c.x + s * 0.52, y),
            ],
            stroke,
        );
    }
}

fn icon_sliders(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.1, color);
    let knobs = [-0.20f32, 0.16, -0.04];
    for i in 0..3 {
        let y = c.y - s * 0.28 + i as f32 * s * 0.28;
        p.line_segment(
            [
                Pos2::new(c.x - s * 0.52, y),
                Pos2::new(c.x + s * 0.52, y),
            ],
            stroke,
        );
        p.circle_filled(Pos2::new(c.x + knobs[i] * s, y), 2.0, color);
    }
}

fn chip(p: &egui::Painter, rect: Rect, text: &str, color: Color32) {
    p.rect_filled(rect, egui::CornerRadius::same(13), theme::fade(color, 0.10));
    p.rect_stroke(
        rect,
        egui::CornerRadius::same(13),
        Stroke::new(1.0, theme::fade(color, 0.26)),
        StrokeKind::Inside,
    );
    p.circle_filled(
        Pos2::new(rect.left() + 12.0, rect.center().y),
        2.5,
        theme::fade(color, 0.9),
    );
    p.text(
        Pos2::new(rect.left() + 21.0, rect.center().y),
        Align2::LEFT_CENTER,
        text,
        FontId::proportional(11.0),
        theme::fade(color, 0.95),
    );
}

fn primary_button(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    enabled: bool,
    id: &str,
) -> bool {
    solid_button(
        ui,
        p,
        rect,
        label,
        theme::ACCENT,
        enabled,
        id,
        true,
    )
}

fn solid_button(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    label: &str,
    color: Color32,
    enabled: bool,
    id: &str,
    with_glyph: bool,
) -> bool {
    let resp = ui.interact(
        rect,
        egui::Id::new(id),
        if enabled {
            Sense::click()
        } else {
            Sense::hover()
        },
    );
    let hover = resp.hovered() && enabled;
    if enabled {
        glass::glow(
            p,
            rect.center(),
            rect.width() * 0.55,
            color,
            if hover { 0.16 } else { 0.10 },
        );
    }
    let fill = if !enabled {
        theme::white(0.05)
    } else if hover {
        theme::fade(color, 0.30)
    } else {
        theme::fade(color, 0.20)
    };
    p.rect_filled(rect, theme::md(), fill);
    glass::vgrad(p, rect.shrink(1.0), theme::white(0.045), theme::white(0.0));
    p.rect_stroke(
        rect,
        theme::md(),
        Stroke::new(1.0, theme::fade(color, if hover { 0.65 } else { 0.40 })),
        StrokeKind::Inside,
    );

    let text_color = if enabled {
        theme::TEXT
    } else {
        theme::TEXT_FAINT
    };
    p.text(
        Pos2::new(rect.center().x + if with_glyph { 10.0 } else { 0.0 }, rect.center().y),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(15.0),
        text_color,
    );
    if with_glyph {
        let c = Pos2::new(rect.center().x - 36.0, rect.center().y);
        p.add(egui::Shape::convex_polygon(
            vec![
                Pos2::new(c.x - 5.0, c.y - 7.0),
                Pos2::new(c.x + 8.0, c.y),
                Pos2::new(c.x - 5.0, c.y + 7.0),
            ],
            if enabled {
                theme::fade(color, 0.9)
            } else {
                theme::TEXT_FAINT
            },
            Stroke::NONE,
        ));
    }

    resp.clicked() && enabled
}

fn ghost_button(ui: &mut egui::Ui, p: &egui::Painter, rect: Rect, label: &str, id: &str) -> bool {
    let resp = ui.interact(rect, egui::Id::new(id), Sense::click());
    p.rect_filled(
        rect,
        theme::md(),
        theme::white(if resp.hovered() { 0.09 } else { 0.05 }),
    );
    p.rect_stroke(
        rect,
        theme::md(),
        Stroke::new(
            1.0,
            theme::white(if resp.hovered() { 0.16 } else { 0.09 }),
        ),
        StrokeKind::Inside,
    );
    p.text(
        rect.center(),
        Align2::CENTER_CENTER,
        label,
        FontId::proportional(12.5),
        theme::TEXT_DIM,
    );
    resp.clicked()
}

fn inline_input(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    value: &mut String,
    id: &str,
) -> bool {
    input_box(ui, p, rect, value, id, false)
}

fn input_box(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    value: &mut String,
    id: &str,
    password: bool,
) -> bool {
    let focused = ui.memory(|m| m.has_focus(egui::Id::new(id)));
    glass::well(p, rect, theme::RADIUS_SM, focused);

    let text_rect = rect.shrink2(Vec2::new(11.0, 8.0));
    let mut child = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(text_rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    );
    let before = value.clone();
    child.add(
        egui::TextEdit::singleline(value)
            .id(egui::Id::new(id))
            .frame(egui::Frame::NONE)
            .desired_width(f32::INFINITY)
            .font(FontId::proportional(13.0))
            .password(password)
            .text_color(theme::TEXT)
            .margin(Vec2::ZERO),
    );
    *value != before
}

/// 带标签的输入框，返回下一个控件的 y。
#[allow(clippy::too_many_arguments)]
fn labeled_input(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    left: f32,
    y: f32,
    width: f32,
    label: &str,
    value: &mut String,
    id: &str,
    password: bool,
) -> f32 {
    p.text(
        Pos2::new(left, y),
        Align2::LEFT_TOP,
        label,
        FontId::proportional(11.5),
        theme::TEXT_FAINT,
    );
    let rect = Rect::from_min_size(Pos2::new(left, y + 18.0), Vec2::new(width, 38.0));
    input_box(ui, p, rect, value, id, password);
    rect.bottom() + 16.0
}

fn slider(
    ui: &mut egui::Ui,
    p: &egui::Painter,
    rect: Rect,
    id: &str,
    value: &mut f32,
    min: f32,
    max: f32,
) -> bool {
    let resp = ui.interact(rect, egui::Id::new(id), Sense::drag());
    let mut changed = false;
    if resp.dragged() || resp.clicked() {
        if let Some(pos) = ui.ctx().pointer_interact_pos() {
            let t = ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            *value = min + t * (max - min);
            changed = true;
        }
    }
    let t = ((*value - min) / (max - min)).clamp(0.0, 1.0);
    let y = rect.center().y;
    let left = Pos2::new(rect.left(), y);
    p.line_segment(
        [left, Pos2::new(rect.right(), y)],
        Stroke::new(3.0, theme::white(0.10)),
    );
    p.line_segment(
        [left, Pos2::new(rect.left() + rect.width() * t, y)],
        Stroke::new(3.0, theme::fade(theme::ACCENT, 0.8)),
    );
    let kx = rect.left() + rect.width() * t;
    let hot = resp.hovered() || resp.dragged();
    p.circle_filled(Pos2::new(kx, y), 7.5, theme::black(0.35));
    p.circle_filled(
        Pos2::new(kx, y),
        if hot { 6.0 } else { 5.2 },
        theme::TEXT,
    );
    changed
}

fn cube_icon(p: &egui::Painter, center: Pos2, size: f32, color: Color32) {
    let r = size * 0.5;
    let pts = [
        center + Vec2::new(0.0, -r),
        center + Vec2::new(r * 0.87, -r * 0.5),
        center + Vec2::new(r * 0.87, r * 0.5),
        center + Vec2::new(0.0, r),
        center + Vec2::new(-r * 0.87, r * 0.5),
        center + Vec2::new(-r * 0.87, -r * 0.5),
    ];
    let stroke = Stroke::new(1.1, color);
    for i in 0..6 {
        p.line_segment([pts[i], pts[(i + 1) % 6]], stroke);
    }
    p.line_segment([center, pts[0]], stroke);
    p.line_segment([center, pts[1]], stroke);
    p.line_segment([center, pts[5]], stroke);
}

// ---------------------------------------------------------------- 配置与路径

fn clock(seconds: f32) -> String {
    let s = seconds.max(0.0) as u32;
    format!("{:02}:{:02}", s / 60, s % 60)
}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    Some(PathBuf::from(base).join("CCL").join("launcher.cfg"))
}

fn load_config() -> Config {
    let mut c = Config::default();
    let Some(path) = config_path() else {
        return c;
    };
    let Ok(text) = std::fs::read_to_string(path) else {
        return c;
    };
    for line in text.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let v = v.trim();
        match k.trim() {
            "name" if !v.is_empty() => c.name = v.to_owned(),
            "addr" if !v.is_empty() => c.addr = v.to_owned(),
            "memory" => c.memory_mb = v.parse().unwrap_or(c.memory_mb).clamp(512, 16384),
            "version" if !v.is_empty() => c.version = v.to_owned(),
            _ => {}
        }
    }
    c
}

fn save_config(c: &Config) {
    let Some(path) = config_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let text = format!(
        "name={}\naddr={}\nmemory={}\nversion={}\n",
        c.name, c.addr, c.memory_mb, c.version
    );
    let _ = std::fs::write(path, text);
}

/// 工程根目录：从 exe 往上找带 `game` 的那一层。
fn project_root() -> PathBuf {
    let mut cur = std::env::current_exe()
        .ok()
        .and_then(|p| p.parent().map(Path::to_path_buf))
        .unwrap_or_default();
    for _ in 0..4 {
        if cur.join("game").is_dir() {
            return cur;
        }
        if !cur.pop() {
            break;
        }
    }
    PathBuf::from(".")
}

fn scan_versions(dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(dir.join("versions")) {
        for entry in rd.flatten() {
            let path = entry.path();
            if !path.is_dir() {
                continue;
            }
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            if path.join(format!("{name}.json")).is_file() {
                out.push(name);
            }
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    if out.is_empty() {
        out.push("26.3".to_owned());
    }
    out
}

/// 一行文字太长就截断加省略号，按字符算而不是字节。
fn scan_instances(game_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    if let Ok(rd) = std::fs::read_dir(game_dir.join("instances")) {
        for entry in rd.flatten() {
            if entry.path().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    out.push(name.to_owned());
                }
            }
        }
    }
    out.sort_by(|a, b| b.cmp(a));
    out
}

/// 目录总大小。实例目录可能有几万个文件，递归累加就够界面显示。
fn dir_size(dir: &Path) -> Option<u64> {
    let mut total = 0u64;
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        let Ok(rd) = std::fs::read_dir(&d) else { continue };
        for entry in rd.flatten() {
            let Ok(meta) = entry.metadata() else { continue };
            if meta.is_dir() {
                stack.push(entry.path());
            } else {
                total += meta.len();
            }
        }
    }
    Some(total)
}

fn human_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    let b = bytes as f64;
    if b < KB {
        return format!("{bytes} B");
    }
    if b < KB * KB {
        return format!("{:.0} KB", b / KB);
    }
    if b < KB * KB * KB {
        return format!("{:.1} MB", b / KB / KB);
    }
    format!("{:.2} GB", b / KB / KB / KB)
}

fn icon_link(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.2, color);
    let h = s * 0.34;
    // 两个斜放的圆角环，互相扣住 —— 联机
    p.line_segment(
        [
            Pos2::new(c.x - h * 0.8, c.y + h * 0.8),
            Pos2::new(c.x + h * 0.55, c.y - h * 0.55),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x - h * 0.55, c.y + h * 0.55),
            Pos2::new(c.x + h * 0.8, c.y - h * 0.8),
        ],
        stroke,
    );
    for (ox, oy) in [(-h * 0.9, h * 0.9), (h * 0.9, -h * 0.9)] {
        p.rect_stroke(
            Rect::from_center_size(
                Pos2::new(c.x + ox, c.y + oy),
                Vec2::splat(s * 0.42),
            ),
            egui::CornerRadius::same(4),
            stroke,
            StrokeKind::Outside,
        );
    }
}

fn icon_share(p: &egui::Painter, c: Pos2, s: f32, color: Color32) {
    let stroke = Stroke::new(1.1, color);
    let h = s * 0.5;
    // 一支向上的箭头 + 底托，取「传出去」的意思
    p.line_segment(
        [Pos2::new(c.x, c.y - h * 0.9), Pos2::new(c.x, c.y + h * 0.15)],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x - h * 0.42, c.y - h * 0.48),
            Pos2::new(c.x, c.y - h * 0.9),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x + h * 0.42, c.y - h * 0.48),
            Pos2::new(c.x, c.y - h * 0.9),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x - h * 0.62, c.y + h * 0.42),
            Pos2::new(c.x - h * 0.62, c.y + h * 0.78),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x + h * 0.62, c.y + h * 0.42),
            Pos2::new(c.x + h * 0.62, c.y + h * 0.78),
        ],
        stroke,
    );
    p.line_segment(
        [
            Pos2::new(c.x - h * 0.62, c.y + h * 0.78),
            Pos2::new(c.x + h * 0.62, c.y + h * 0.78),
        ],
        stroke,
    );
}

fn trim_note(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let head: String = s.chars().take(max.saturating_sub(1)).collect();
    format!("{head}…")
}

fn short_path(p: &Path) -> String {    let parts: Vec<String> = p
        .components()
        .rev()
        .take(3)
        .map(|c| c.as_os_str().to_string_lossy().to_string())
        .collect();
    let joined = parts.into_iter().rev().collect::<Vec<_>>().join("\\");
    format!("…\\{joined}")
}

fn load_backdrop(ctx: &egui::Context) -> Option<egui::TextureHandle> {
    let bytes = include_bytes!("../assets/backdrop.jpg");
    let img = image::load_from_memory(bytes).ok()?.to_rgba8();
    let size = [img.width() as usize, img.height() as usize];
    let pixels = img.into_raw();
    let color = egui::ColorImage::from_rgba_unmultiplied(size, &pixels);
    Some(ctx.load_texture("backdrop", color, egui::TextureOptions::LINEAR))
}

/// 把标题栏刷成深色。Windows 10 1809+ 支持，老系统上调用失败也无所谓。
#[cfg(windows)]
fn dark_title_bar(frame: &eframe::Frame) {
    use raw_window_handle::{HasWindowHandle, RawWindowHandle};
    use windows_sys::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWA_USE_IMMERSIVE_DARK_MODE};

    let Ok(handle) = frame.window_handle() else {
        return;
    };
    let RawWindowHandle::Win32(win) = handle.as_raw() else {
        return;
    };
    let hwnd = win.hwnd.get() as *mut core::ffi::c_void;
    let on: i32 = 1;
    unsafe {
        DwmSetWindowAttribute(
            hwnd,
            DWMWA_USE_IMMERSIVE_DARK_MODE as u32,
            &on as *const i32 as *const core::ffi::c_void,
            std::mem::size_of::<i32>() as u32,
        );
    }
}

#[cfg(not(windows))]
fn dark_title_bar(_frame: &eframe::Frame) {}

impl Drop for App {
    fn drop(&mut self) {
        // 别在后台留一个 aria2c
        aria2::shutdown();
    }
}
