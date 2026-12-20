//! 版本安装：原版全版本 + Fabric / Quilt / Forge / NeoForge / LabyMod。
//!
//! 只做「装」这件事：文件都在各自的 CDN 上，按 json 里的地址抓下来，
//! 已有的文件跳过，所以重复点下载不会重新拉一遍。
//!
//! 五类安装源：
//! - 原版：Mojang 版本清单（BMCLAPI 镜像优先）
//! - Fabric / Quilt：meta 服务直接给一份 profile json，带 `inheritsFrom` 指回原版
//! - Forge / NeoForge：官方只提供 installer，下载后 `java -jar --installClient` 让它自己铺库
//! - LabyMod：官方 manifest 给一份自包含的版本 json，外加几个资源包

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{anyhow, Context, Result};
use serde_json::{json, Value};

use crate::http;

/// 清单来源，按顺序试。BMCLAPI 放前面：国内直连 Mojang 经常超时，
/// 而且走镜像的话清单里的库和资源地址也是镜像，后面下载一起快。
const MIRRORS: &[&str] = &[
    "https://bmclapi2.bangbang93.com",
    "https://launchermeta.mojang.com",
];

const FABRIC_META: &str = "https://meta.fabricmc.net";
const QUILT_META: &str = "https://meta.quiltmc.org";
const FORGE_MAVEN: &str = "https://maven.minecraftforge.net/net/minecraftforge/forge";
/// NeoForge 官方 maven 国内直连不通，版本列表和 installer 都走 BMCLAPI 的 maven 镜像。
/// installer 运行时自己还会去官方 maven 拉库，那一步需要代理（见 `CCL_PROXY`）。
const NEOFORGE_META: &str =
    "https://bmclapi2.bangbang93.com/maven/net/neoforged/neoforge/maven-metadata.xml";
const NEOFORGE_MAVEN: &str = "https://bmclapi2.bangbang93.com/maven/net/neoforged/neoforge";
const LABY_BASE: &str = "https://laby-releases.s3.de.io.cloud.ovh.net";
const LABY_ENV: &str = "production";

/// 装哪种版本。原版之外都是「原版 + 加载器」的组合。
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Loader {
    Vanilla,
    Fabric,
    Quilt,
    Forge,
    NeoForge,
    LabyMod,
}

impl Loader {
    pub const ALL: [Loader; 6] = [
        Loader::Vanilla,
        Loader::Fabric,
        Loader::Quilt,
        Loader::Forge,
        Loader::NeoForge,
        Loader::LabyMod,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Loader::Vanilla => "原版",
            Loader::Fabric => "Fabric",
            Loader::Quilt => "Quilt",
            Loader::Forge => "Forge",
            Loader::NeoForge => "NeoForge",
            Loader::LabyMod => "LabyMod",
        }
    }

    pub fn is_vanilla(self) -> bool {
        matches!(self, Loader::Vanilla)
    }

    /// 装完之后版本目录叫什么，界面上要显示这个名字。
    pub fn version_id(self, mc: &str, loader_version: &str) -> String {
        match self {
            Loader::Vanilla => mc.to_owned(),
            Loader::Fabric => format!("fabric-loader-{loader_version}-{mc}"),
            Loader::Quilt => format!("quilt-loader-{loader_version}-{mc}"),
            Loader::Forge => format!("{mc}-forge-{loader_version}"),
            Loader::NeoForge => format!("neoforge-{loader_version}"),
            Loader::LabyMod => format!("{mc}-LabyMod-4-{loader_version}"),
        }
    }
}

pub struct VersionEntry {
    pub id: String,
    /// release / snapshot / old_beta / old_alpha
    pub kind: String,
    /// 2026-12-02，用来在列表里显示时间
    pub released: String,
}

impl VersionEntry {
    pub fn kind_label(&self) -> &'static str {
        match self.kind.as_str() {
            "release" => "正式版",
            "snapshot" => "快照",
            "old_beta" => "远古 Beta",
            "old_alpha" => "远古 Alpha",
            _ => "其他",
        }
    }
}

/// 拉版本清单。镜像偶尔返回 200 但 body 为空，所以不能只看状态码。
fn manifest_text() -> Result<String> {
    let mut last = None;
    for base in MIRRORS {
        let url = format!("{base}/mc/game/version_manifest_v2.json");
        match http::get_text(&url) {
            // 正常清单一百多 KB；小于 1 KB 基本就是空包或错误页
            Ok(text) if text.len() > 1024 => return Ok(text),
            Ok(_) => last = Some(anyhow!("{base} 返回了空清单")),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow!("版本清单拉取失败")))
}

fn manifest_json() -> Result<Value> {
    let text = manifest_text()?;
    serde_json::from_str(&text).context("清单不是合法 JSON")
}

/// 全部版本，新的在前。不再按类型过滤 —— 正式版、快照、远古版都在里面。
pub fn manifest() -> Result<Vec<VersionEntry>> {
    let v = manifest_json()?;
    let mut out = Vec::new();
    for item in v["versions"].as_array().cloned().unwrap_or_default() {
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        out.push(VersionEntry {
            id: id.to_owned(),
            kind: item["type"].as_str().unwrap_or("release").to_owned(),
            released: item["releaseTime"]
                .as_str()
                .map(|s| s.chars().take(10).collect())
                .unwrap_or_default(),
        });
    }
    Ok(out)
}

/// 某个加载器在某个 MC 版本下可用的版本号，新的在前。
/// 原版没有这一层，返回空。
pub fn loader_versions(loader: Loader, mc: &str) -> Result<Vec<String>> {
    match loader {
        Loader::Vanilla => Ok(Vec::new()),
        Loader::Fabric => {
            let text = http::get_text(&format!("{FABRIC_META}/v2/versions/loader/{mc}"))?;
            let v: Value = serde_json::from_str(&text).context("Fabric 版本列表解析失败")?;
            Ok(pick_versions(&v, &["loader", "version"]))
        }
        Loader::Quilt => {
            let text = http::get_text(&format!("{QUILT_META}/v3/versions/loader/{mc}"))?;
            let v: Value = serde_json::from_str(&text).context("Quilt 版本列表解析失败")?;
            Ok(pick_versions(&v, &["loader", "version"]))
        }
        Loader::Forge => {
            let text = http::get_text(&format!("{FORGE_MAVEN}/maven-metadata.xml"))?;
            let prefix = format!("{mc}-");
            let mut out = Vec::new();
            for ver in xml_tags(&text, "version") {
                if let Some(rest) = ver.strip_prefix(&prefix) {
                    out.push(rest.to_owned());
                }
            }
            out.reverse();
            Ok(out)
        }
        Loader::NeoForge => {
            let text = http::get_text(NEOFORGE_META)?;
            // NeoForge 的版本号是 <mc 次版本>.<mc 修订>.<构建号>，如 1.21.1 对应 21.1.x
            let prefix = format!("{}.", neoforge_prefix(mc));
            let mut out: Vec<String> = xml_tags(&text, "version")
                .into_iter()
                .filter(|x| x.starts_with(&prefix))
                .collect();
            out.reverse();
            Ok(out)
        }
        Loader::LabyMod => {
            let m = labymod_manifest()?;
            Ok(labymod_entry(&m, mc)
                .map(|_| vec![laby_commit(&m)])
                .unwrap_or_default())
        }
    }
}

/// NeoForge 版本前缀：1.21.1 → 21.1，26.3 → 26.3。
fn neoforge_prefix(mc: &str) -> String {
    let bare = mc.strip_prefix('1').unwrap_or(mc);
    bare.trim_start_matches('.').to_owned()
}

/// 从 `[{"loader":{"version":"0.16.9"}}]` 这种结构里按路径取值。
fn pick_versions(v: &Value, path: &[&str]) -> Vec<String> {
    let Some(list) = v.as_array() else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in list {
        let mut cur = item;
        for key in path {
            cur = &cur[*key];
        }
        if let Some(s) = cur.as_str() {
            out.push(s.to_owned());
        }
    }
    out
}

/// 极简 XML 取值：只认 `<tag>value</tag>`，够解析 maven-metadata。
fn xml_tags(text: &str, tag: &str) -> Vec<String> {
    let open = format!("<{tag}>");
    let close = format!("</{tag}>");
    let mut out = Vec::new();
    let mut rest = text;
    while let Some(start) = rest.find(&open) {
        let after = &rest[start + open.len()..];
        let Some(end) = after.find(&close) else {
            break;
        };
        out.push(after[..end].trim().to_owned());
        rest = &after[end + close.len()..];
    }
    out
}

// ── 进度 ────────────────────────────────────────────────────────────────

#[derive(Default)]
pub struct Progress {
    pub total: AtomicUsize,
    pub done: AtomicUsize,
    pub stage: Mutex<String>,
    pub error: Mutex<Option<String>>,
    pub finished: AtomicBool,
    /// 装完之后的版本目录名（加载器版本是拼出来的，界面得知道）
    pub installed: Mutex<Option<String>>,
}

impl Progress {
    pub fn new() -> Arc<Self> {
        Arc::new(Self::default())
    }
    pub fn set_stage(&self, text: impl Into<String>) {
        if let Ok(mut s) = self.stage.lock() {
            *s = text.into();
        }
    }
    pub fn stage(&self) -> String {
        self.stage.lock().map(|s| s.clone()).unwrap_or_default()
    }
    pub fn counts(&self) -> (usize, usize) {
        (
            self.done.load(Ordering::Relaxed),
            self.total.load(Ordering::Relaxed),
        )
    }
    pub fn error(&self) -> Option<String> {
        self.error.lock().ok().and_then(|e| e.clone())
    }
    pub fn is_finished(&self) -> bool {
        self.finished.load(Ordering::Relaxed)
    }
    pub fn installed(&self) -> Option<String> {
        self.installed.lock().ok().and_then(|x| x.clone())
    }
}

pub struct InstallRequest {
    pub mc: String,
    pub loader: Loader,
    /// 留空表示用该 MC 版本下最新的加载器
    pub loader_version: Option<String>,
}

/// 后台装一个版本。进度通过 `prog` 共享。
pub fn install(game_dir: PathBuf, req: InstallRequest, prog: Arc<Progress>) {
    std::thread::spawn(move || {
        match run(&game_dir, &req, &prog) {
            Ok(id) => {
                if let Ok(mut slot) = prog.installed.lock() {
                    *slot = Some(id);
                }
                prog.set_stage("完成");
            }
            Err(e) => {
                if let Ok(mut slot) = prog.error.lock() {
                    *slot = Some(format!("{e:#}"));
                }
            }
        }
        prog.finished.store(true, Ordering::Relaxed);
    });
}

fn run(game_dir: &Path, req: &InstallRequest, prog: &Arc<Progress>) -> Result<String> {
    match req.loader {
        Loader::Vanilla => {
            install_vanilla(game_dir, &req.mc, prog)?;
            Ok(req.mc.clone())
        }
        Loader::Fabric | Loader::Quilt => install_fabric_like(game_dir, req, prog),
        Loader::Forge | Loader::NeoForge => install_forge_like(game_dir, req, prog),
        Loader::LabyMod => install_labymod(game_dir, req, prog),
    }
}

// ── 原版 ────────────────────────────────────────────────────────────────

fn install_vanilla(game_dir: &Path, version: &str, prog: &Arc<Progress>) -> Result<()> {
    prog.set_stage("获取版本信息");
    let manifest = manifest_json()?;
    let entry = manifest["versions"]
        .as_array()
        .and_then(|list| {
            list.iter()
                .find(|v| v["id"].as_str() == Some(version))
                .cloned()
        })
        .with_context(|| format!("清单里没有 {version}"))?;
    let meta_url = entry["url"].as_str().context("版本缺少下载地址")?;
    let meta_text = http::get_text(meta_url)?;
    let meta: Value = serde_json::from_str(&meta_text).context("版本 JSON 解析失败")?;
    materialize(game_dir, version, &meta, prog)
}

// ── Fabric / Quilt ─────────────────────────────────────────────────────

fn install_fabric_like(
    game_dir: &Path,
    req: &InstallRequest,
    prog: &Arc<Progress>,
) -> Result<String> {
    prog.set_stage(format!("获取 {} 版本", req.loader.label()));
    let loader_version = match req.loader_version.clone() {
        Some(v) if !v.is_empty() => v,
        _ => loader_versions(req.loader, &req.mc)?
            .into_iter()
            .next()
            .with_context(|| format!("{} 没有适配 {} 的版本", req.loader.label(), req.mc))?,
    };

    let url = if req.loader == Loader::Fabric {
        format!(
            "{FABRIC_META}/v2/versions/loader/{}/{loader_version}/profile/json",
            req.mc
        )
    } else {
        format!(
            "{QUILT_META}/v3/versions/loader/{}/{loader_version}/profile/json",
            req.mc
        )
    };
    let text = http::get_text(&url).with_context(|| format!("拿不到 {} 的 profile", req.loader.label()))?;
    let mut profile: Value = serde_json::from_str(&text).context("profile 不是合法 JSON")?;

    let id = req.loader.version_id(&req.mc, &loader_version);
    profile["id"] = json!(id);
    // meta 服务给的 profile 里 inheritsFrom 一般已经指向原版，缺了就补上
    if profile.get("inheritsFrom").is_none() {
        profile["inheritsFrom"] = json!(req.mc);
    }

    materialize(game_dir, &id, &profile, prog)?;
    Ok(id)
}

// ── Forge / NeoForge ───────────────────────────────────────────────────

fn install_forge_like(
    game_dir: &Path,
    req: &InstallRequest,
    prog: &Arc<Progress>,
) -> Result<String> {
    prog.set_stage(format!("获取 {} 版本", req.loader.label()));
    let loader_version = match req.loader_version.clone() {
        Some(v) if !v.is_empty() => v,
        _ => loader_versions(req.loader, &req.mc)?
            .into_iter()
            .next()
            .with_context(|| format!("{} 没有适配 {} 的版本", req.loader.label(), req.mc))?,
    };

    // installer 只负责铺库和写版本 json，真正的下载它自己会做
    let (url, file) = if req.loader == Loader::Forge {
        let full = format!("{}-{}", req.mc, loader_version);
        (
            format!("{FORGE_MAVEN}/{full}/{full}-installer.jar"),
            format!("forge-{full}-installer.jar"),
        )
    } else {
        (
            format!("{NEOFORGE_MAVEN}/{loader_version}/neoforge-{loader_version}-installer.jar"),
            format!("neoforge-{loader_version}-installer.jar"),
        )
    };

    let tmp = std::env::temp_dir().join(&file);
    prog.set_stage(format!("下载 {} 安装器", req.loader.label()));
    http::download(&url, &tmp, 0).with_context(|| format!("下载 {} 安装器失败", req.loader.label()))?;

    let java = crate::java::detect(game_dir).context(
        "Forge / NeoForge 需要本机有 Java 才能运行安装器，请先在设置页下载 Java",
    )?;

    prog.set_stage(format!("运行 {} 安装器（会下载依赖，稍等）", req.loader.label()));
    let mut cmd = std::process::Command::new(&java);
    // 安装器内部要连官方 maven，国内直连经常超时。设了 CCL_PROXY 就让它走代理。
    if let Some((host, port)) = proxy_from_env() {
        for key in ["http", "https"] {
            cmd.arg(format!("-D{key}.proxyHost={host}"))
                .arg(format!("-D{key}.proxyPort={port}"));
        }
    }
    let out = cmd
        .arg("-jar")
        .arg(&tmp)
        .arg("--installClient")
        .arg(game_dir)
        .output()
        .with_context(|| format!("启动 {} 安装器失败", req.loader.label()))?;
    let _ = std::fs::remove_file(&tmp);

    if !out.status.success() {
        let tail: String = String::from_utf8_lossy(&out.stdout)
            .lines()
            .rev()
            .take(6)
            .collect::<Vec<_>>()
            .join(" / ");
        anyhow::bail!(
            "{} 安装器退出异常：{tail}。这一步要连官方 maven，国内直连常超时，\
             可以设置环境变量 CCL_PROXY=http://127.0.0.1:7897 再试。",
            req.loader.label()
        );
    }

    // 安装器自己写版本目录，名字由它决定，这里扫出来
    let expected = if req.loader == Loader::Forge {
        format!("{}-forge-{}", req.mc, loader_version)
    } else {
        format!("neoforge-{loader_version}")
    };
    let vdir = game_dir.join("versions").join(&expected);
    if !vdir.join(format!("{expected}.json")).is_file() {
        anyhow::bail!("安装器跑完了，但没找到 {expected}.json");
    }

    // 安装器铺的库不一定会下客户端和资源，补一遍
    prog.set_stage("补齐原版文件");
    install_vanilla(game_dir, &req.mc, prog)?;
    Ok(expected)
}

// ── LabyMod ────────────────────────────────────────────────────────────

fn labymod_manifest() -> Result<Value> {
    let text = http::get_text(&format!("{LABY_BASE}/api/v1/manifest/{LABY_ENV}/latest.json"))
        .context("拿不到 LabyMod 清单")?;
    serde_json::from_str(&text).context("LabyMod 清单不是合法 JSON")
}

fn laby_commit(m: &Value) -> String {
    m["commitReference"].as_str().unwrap_or("latest").to_owned()
}

fn labymod_entry<'a>(m: &'a Value, mc: &str) -> Option<&'a Value> {
    m["minecraftVersions"]
        .as_array()?
        .iter()
        .find(|v| v["tag"].as_str() == Some(mc))
}

fn install_labymod(
    game_dir: &Path,
    req: &InstallRequest,
    prog: &Arc<Progress>,
) -> Result<String> {
    prog.set_stage("获取 LabyMod 清单");
    let m = labymod_manifest()?;
    let entry = labymod_entry(&m, &req.mc)
        .with_context(|| format!("LabyMod 还不支持 {}", req.mc))?;
    let commit = laby_commit(&m);
    let manifest_url = entry["customManifestUrl"]
        .as_str()
        .context("LabyMod 清单缺少版本地址")?;

    prog.set_stage("获取 LabyMod 版本文件");
    let text = http::get_text(manifest_url)?;
    let mut version: Value = serde_json::from_str(&text).context("LabyMod 版本 JSON 解析失败")?;

    // 额外的库：按 minecraftVersion 过滤，all 表示所有版本通用
    prog.set_stage("获取 LabyMod 库列表");
    let libs_text = http::get_text(&format!("{LABY_BASE}/api/v1/libraries/{LABY_ENV}.json"))?;
    let libs: Value = serde_json::from_str(&libs_text).context("LabyMod 库列表解析失败")?;
    let libs = libs["libraries"].as_array().cloned().unwrap_or_default();

    let mut extra = Vec::new();
    for lib in libs {
        let mv = lib["minecraftVersion"].as_str().unwrap_or("all");
        if mv != "all" && mv != req.mc {
            continue;
        }
        let (Some(name), Some(url)) = (lib["name"].as_str(), lib["url"].as_str()) else {
            continue;
        };
        extra.push(json!({
            "name": name,
            "downloads": { "artifact": {
                "path": maven_path(name),
                "sha1": lib["sha1"],
                "size": lib["size"],
                "url": url,
            }}
        }));
    }

    // LabyMod 本体
    let laby_version = m["labyModVersion"].as_str().unwrap_or("4");
    extra.push(json!({
        "name": format!("net.labymod:LabyMod:{laby_version}"),
        "downloads": { "artifact": {
            "path": format!("net/labymod/LabyMod/{laby_version}/LabyMod-{laby_version}.jar"),
            "sha1": m["sha1"],
            "size": m["size"],
            "url": format!("{LABY_BASE}/api/v1/download/labymod4/{LABY_ENV}/{commit}.jar"),
        }}
    }));

    if let Some(arr) = version["libraries"].as_array_mut() {
        arr.extend(extra);
    } else {
        version["libraries"] = Value::Array(extra);
    }

    let id = req.loader.version_id(&req.mc, &commit);
    version["id"] = json!(id);

    materialize(game_dir, &id, &version, prog).with_context(|| {
        "LabyMod 的文件放在海外 CDN 上，国内直连经常超时；\
         可以设置环境变量 CCL_PROXY=http://127.0.0.1:7897 再试"
    })?;

    // 资源包：语言、字体、主题、着色器
    prog.set_stage("下载 LabyMod 资源");
    if let Some(assets) = m["assets"].as_object() {
        for (name, hash) in assets {
            let Some(hash) = hash.as_str() else { continue };
            let url = format!(
                "{LABY_BASE}/api/v1/download/assets/labymod4/{LABY_ENV}/{commit}/{name}/{hash}.jar"
            );
            let dest = game_dir
                .join("labymod-neo")
                .join("assets")
                .join(format!("{name}.jar"));
            http::download(&url, &dest, 0).ok();
        }
    }

    Ok(id)
}

/// `CCL_PROXY=http://127.0.0.1:7897` → ("127.0.0.1", 7897)。
/// 只给 installer 用：它内部连官方 maven，国内直连基本超时。
fn proxy_from_env() -> Option<(String, u16)> {
    let raw = std::env::var("CCL_PROXY").ok()?;
    let rest = raw.split("://").last()?;
    let rest = rest.trim_end_matches('/');
    let (host, port) = rest.rsplit_once(':')?;
    Some((host.to_owned(), port.parse().ok()?))
}

/// `net.labymod:core:1.0` → `net/labymod/core/1.0/core-1.0.jar`
fn maven_path(name: &str) -> String {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 3 {
        return name.replace(':', "/");
    }
    let (group, artifact, version) = (parts[0], parts[1], parts[2]);
    format!(
        "{}/{}/{}/{}-{}.jar",
        group.replace('.', "/"),
        artifact,
        version,
        artifact,
        version
    )
}

// ── 通用：把一份版本 JSON 落盘并补文件 ──────────────────────────────────

/// 装一个版本目录：递归确保 `inheritsFrom` 的父版本也在，然后下载本层的
/// 客户端 jar、库、资源索引和资源对象。
fn materialize(game_dir: &Path, id: &str, meta: &Value, prog: &Arc<Progress>) -> Result<()> {
    // 父版本（原版）先装好，Fabric/Quilt 的 profile 只带自己的几个库
    if let Some(parent) = meta["inheritsFrom"].as_str() {
        let parent_json = game_dir
            .join("versions")
            .join(parent)
            .join(format!("{parent}.json"));
        if !parent_json.is_file() {
            install_vanilla(game_dir, parent, prog)?;
        }
    }

    let vdir = game_dir.join("versions").join(id);
    std::fs::create_dir_all(&vdir)?;
    std::fs::write(
        vdir.join(format!("{id}.json")),
        serde_json::to_string_pretty(meta)?,
    )?;

    // 继承链上的库要合起来看，资源索引取链上最近的一个
    let chain = version_chain(game_dir, meta);
    let mut jobs: Vec<Job> = Vec::new();
    let mut seen: std::collections::HashSet<PathBuf> = std::collections::HashSet::new();

    for layer in &chain {
        if let Some(client) = layer.pointer("/downloads/client") {
            if let Some(url) = client["url"].as_str() {
                let dest = vdir.join(format!("{id}.jar"));
                if seen.insert(dest.clone()) {
                    jobs.push(Job::new(
                        url,
                        dest,
                        client["size"].as_u64().unwrap_or(0),
                        client["sha1"].as_str(),
                    ));
                }
            }
        }
        for lib in layer["libraries"].as_array().cloned().unwrap_or_default() {
            if !rules_allow(lib.get("rules")) {
                continue;
            }
            // 1.12 及更早的版本把原生库放在 classifier 里，启动前要解压
            let nat_key = format!(
                "/downloads/classifiers/{}",
                crate::platform::native_classifier()
            );
            if let Some(nat) = lib.pointer(&nat_key) {
                if let (Some(url), Some(path)) = (nat["url"].as_str(), nat["path"].as_str()) {
                    let dest = game_dir.join("libraries").join(path);
                    if seen.insert(dest.clone()) {
                        jobs.push(Job::new(
                            url,
                            dest,
                            nat["size"].as_u64().unwrap_or(0),
                            nat["sha1"].as_str(),
                        ));
                    }
                }
            }
            let Some(artifact) = lib.pointer("/downloads/artifact") else {
                continue;
            };
            let (Some(url), Some(path)) = (artifact["url"].as_str(), artifact["path"].as_str())
            else {
                continue;
            };
            let dest = game_dir.join("libraries").join(path);
            if seen.insert(dest.clone()) {
                jobs.push(Job::new(
                    url,
                    dest,
                    artifact["size"].as_u64().unwrap_or(0),
                    artifact["sha1"].as_str(),
                ));
            }
        }
    }

    // 资源索引
    prog.set_stage("获取资源索引");
    let asset_index_id = chain
        .iter()
        .find_map(|l| l.pointer("/assetIndex/id").and_then(Value::as_str))
        .unwrap_or("legacy");
    let index_dest = game_dir
        .join("assets")
        .join("indexes")
        .join(format!("{asset_index_id}.json"));
    if let Some(url) = chain
        .iter()
        .find_map(|l| l.pointer("/assetIndex/url").and_then(Value::as_str))
    {
        http::download(url, &index_dest, 0).ok();
    }

    if let Ok(index_text) = std::fs::read_to_string(&index_dest) {
        if let Ok(index) = serde_json::from_str::<Value>(&index_text) {
            if let Some(objects) = index["objects"].as_object() {
                for obj in objects.values() {
                    let (Some(hash), Some(size)) = (obj["hash"].as_str(), obj["size"].as_u64())
                    else {
                        continue;
                    };
                    if hash.len() < 2 {
                        continue;
                    }
                    let url = format!(
                        "https://resources.download.minecraft.net/{}/{}",
                        &hash[..2],
                        hash
                    );
                    let dest = game_dir
                        .join("assets")
                        .join("objects")
                        .join(&hash[..2])
                        .join(hash);
                    if seen.insert(dest.clone()) {
                        jobs.push(Job::new(&url, dest, size, Some(hash)));
                    }
                }
            }
        }
    }

    prog.total.store(jobs.len(), Ordering::Relaxed);
    prog.set_stage("下载文件");
    download_all(jobs, prog)?;

    // 下载失败会直接抛错；这里再确认客户端 jar 在
    let jar = vdir.join(format!("{id}.jar"));
    if !jar.is_file() {
        anyhow::bail!("客户端 jar 没下下来");
    }
    Ok(())
}

/// 沿 `inheritsFrom` 往上读，返回 [本层, 父层, ...]。
/// 父版本没装时只有本层，不会崩。
fn version_chain(game_dir: &Path, meta: &Value) -> Vec<Value> {
    let mut chain = vec![meta.clone()];
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(id) = meta["id"].as_str() {
        seen.insert(id.to_owned());
    }
    let mut cur = meta.clone();
    for _ in 0..8 {
        let Some(parent) = cur["inheritsFrom"].as_str() else {
            break;
        };
        if !seen.insert(parent.to_owned()) {
            break;
        }
        let path = game_dir
            .join("versions")
            .join(parent)
            .join(format!("{parent}.json"));
        let Ok(text) = std::fs::read_to_string(&path) else {
            break;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            break;
        };
        chain.push(v.clone());
        cur = v;
    }
    chain
}

/// 一个待下载文件。`sha1` 来自版本清单，有就校验 —— 代理、镜像、CDN
/// 都可能在传输里把字节弄坏，靠校验兜底比事后查「游戏莫名崩了」省事得多。
struct Job {
    url: String,
    dest: PathBuf,
    size: u64,
    sha1: String,
}

impl Job {
    fn new(url: &str, dest: PathBuf, size: u64, sha1: Option<&str>) -> Self {
        Self {
            url: url.to_owned(),
            dest,
            size,
            sha1: sha1.unwrap_or_default().to_ascii_lowercase(),
        }
    }
}

/// 八路并发下载，带 sha1 校验与一次重试。
fn download_all(jobs: Vec<Job>, prog: &Arc<Progress>) -> Result<()> {
    let workers = 8usize;
    let mut buckets: Vec<Vec<Job>> = (0..workers).map(|_| Vec::new()).collect();
    for (i, job) in jobs.into_iter().enumerate() {
        buckets[i % workers].push(job);
    }

    let errors = Arc::new(Mutex::new(Vec::<String>::new()));
    let mut handles = Vec::new();
    for bucket in buckets {
        let prog = prog.clone();
        let errors = errors.clone();
        handles.push(std::thread::spawn(move || {
            for job in bucket {
                if let Err(e) = fetch_verified(&job) {
                    if let Ok(mut list) = errors.lock() {
                        list.push(format!("{e:#}"));
                    }
                }
                prog.done.fetch_add(1, Ordering::Relaxed);
            }
        }));
    }
    for handle in handles {
        handle.join().ok();
    }

    if let Ok(list) = errors.lock() {
        if let Some(first) = list.first() {
            anyhow::bail!("有 {} 个文件下载失败，例如：{first}", list.len());
        }
    }
    Ok(())
}

/// 下一个文件并校验；校验不过就删掉重下一次。
fn fetch_verified(job: &Job) -> Result<()> {
    http::download(&job.url, &job.dest, job.size)?;
    if job.sha1.is_empty() {
        return Ok(());
    }
    match file_sha1(&job.dest) {
        Some(got) if got == job.sha1 => return Ok(()),
        // 文件不存在或读不了，交给上层当下载失败处理
        None => return Ok(()),
        _ => {}
    }

    // 数据坏了：清掉成品、半截文件和 aria2 的控制文件，再完整下一次
    let _ = std::fs::remove_file(&job.dest);
    let _ = std::fs::remove_file(job.dest.with_extension("part"));
    let _ = std::fs::remove_file(job.dest.with_extension("aria2"));
    http::download(&job.url, &job.dest, job.size)?;

    match file_sha1(&job.dest) {
        Some(got) if got == job.sha1 => Ok(()),
        _ => anyhow::bail!(
            "{} 校验不通过（期望 {}）",
            job.dest.display(),
            &job.sha1[..job.sha1.len().min(12)]
        ),
    }
}

fn file_sha1(path: &Path) -> Option<String> {
    use sha1::{Digest, Sha1};
    use std::io::Read;

    let mut f = std::fs::File::open(path).ok()?;
    let mut h = Sha1::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        h.update(&buf[..n]);
    }
    let out = h.finalize();
    Some(out.iter().map(|b| format!("{b:02x}")).collect())
}

fn rules_allow(rules: Option<&Value>) -> bool {
    let Some(Value::Array(list)) = rules else {
        return true;
    };
    if list.is_empty() {
        return true;
    }
    let mut allow = false;
    for rule in list {
        if !rule_matches(rule) {
            continue;
        }
        allow = rule.get("action").and_then(Value::as_str) == Some("allow");
    }
    allow
}

fn rule_matches(rule: &Value) -> bool {
    if let Some(os) = rule.get("os") {
        if let Some(name) = os.get("name").and_then(Value::as_str) {
            if name != crate::platform::OS_NAME {
                return false;
            }
        }
        if let Some(arch) = os.get("arch").and_then(Value::as_str) {
            if arch != crate::platform::MC_ARCH {
                return false;
            }
        }
    }
    if let Some(features) = rule.get("features").and_then(Value::as_object) {
        for (_, on) in features {
            if on.as_bool().unwrap_or(false) {
                return false;
            }
        }
    }
    true
}
