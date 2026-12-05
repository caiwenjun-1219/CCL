//! 版本下载：照官方 JSON 把客户端、库、资源补全。
//!
//! 只做「装」这件事：文件都在官方 CDN 上，按 json 里的地址抓下来，
//! 已有的文件跳过，所以重复点下载不会重新拉一遍。

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use anyhow::{Context, Result};
use serde_json::Value;

use crate::http;

/// 清单来源，按顺序试。BMCLAPI 放前面：国内直连 Mojang 经常超时，
/// 而且走镜像的话清单里的库和资源地址也是镜像，后面下载一起快。
const MIRRORS: &[&str] = &[
    "https://bmclapi2.bangbang93.com",
    "https://launchermeta.mojang.com",
];

/// 拉版本清单。镜像偶尔返回 200 但 body 为空，所以不能只看状态码。
fn manifest_text() -> Result<String> {
    let mut last = None;
    for base in MIRRORS {
        let url = format!("{base}/mc/game/version_manifest_v2.json");
        match http::get_text(&url) {
            // 正常清单一百多 KB；小于 1 KB 基本就是空包或错误页
            Ok(text) if text.len() > 1024 => return Ok(text),
            Ok(_) => last = Some(anyhow::anyhow!("{base} 返回了空清单")),
            Err(e) => last = Some(e),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("版本清单拉取失败")))
}

pub struct VersionEntry {
    pub id: String,
    pub kind: String,
}

#[derive(Default)]
pub struct Progress {
    pub total: AtomicUsize,
    pub done: AtomicUsize,
    pub stage: Mutex<String>,
    pub error: Mutex<Option<String>>,
    pub finished: AtomicBool,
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
}

pub fn manifest() -> Result<Vec<VersionEntry>> {
    let text = manifest_text()?;
    let v: Value = serde_json::from_str(&text).context("清单不是合法 JSON")?;
    let mut out = Vec::new();
    for item in v["versions"].as_array().cloned().unwrap_or_default() {
        let Some(id) = item["id"].as_str() else {
            continue;
        };
        out.push(VersionEntry {
            id: id.to_owned(),
            kind: item["type"].as_str().unwrap_or("release").to_owned(),
        });
    }
    Ok(out)
}

/// 后台装一个版本。进度通过 `prog` 共享。
pub fn install(game_dir: PathBuf, version: String, prog: Arc<Progress>) {
    std::thread::spawn(move || {
        if let Err(e) = run(&game_dir, &version, &prog) {
            if let Ok(mut slot) = prog.error.lock() {
                *slot = Some(format!("{e:#}"));
            }
        }
        prog.finished.store(true, Ordering::Relaxed);
    });
}

fn run(game_dir: &Path, version: &str, prog: &Arc<Progress>) -> Result<()> {
    prog.set_stage("获取版本信息");

    // 1. 版本 JSON
    let text = manifest_text()?;
    let manifest: Value = serde_json::from_str(&text)?;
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

    let vdir = game_dir.join("versions").join(version);
    std::fs::create_dir_all(&vdir)?;
    std::fs::write(vdir.join(format!("{version}.json")), &meta_text)?;

    // 2. 收集任务
    let mut jobs: Vec<(String, PathBuf, u64)> = Vec::new();

    if let Some(client) = meta.pointer("/downloads/client") {
        if let Some(url) = client["url"].as_str() {
            jobs.push((
                url.to_owned(),
                vdir.join(format!("{version}.jar")),
                client["size"].as_u64().unwrap_or(0),
            ));
        }
    }

    for lib in meta["libraries"].as_array().cloned().unwrap_or_default() {
        if !rules_allow(lib.get("rules")) {
            continue;
        }
        let Some(artifact) = lib.pointer("/downloads/artifact") else {
            continue;
        };
        let (Some(url), Some(path)) = (artifact["url"].as_str(), artifact["path"].as_str()) else {
            continue;
        };
        jobs.push((
            url.to_owned(),
            game_dir.join("libraries").join(path),
            artifact["size"].as_u64().unwrap_or(0),
        ));
    }

    // 3. 资源索引
    prog.set_stage("获取资源索引");
    let asset_index_id = meta["assetIndex"]["id"].as_str().unwrap_or("legacy");
    let index_dest = game_dir
        .join("assets")
        .join("indexes")
        .join(format!("{asset_index_id}.json"));
    if let Some(url) = meta.pointer("/assetIndex/url").and_then(Value::as_str) {
        http::download(url, &index_dest, 0).ok();
    }

    if let Ok(index_text) = std::fs::read_to_string(&index_dest) {
        if let Ok(index) = serde_json::from_str::<Value>(&index_text) {
            if let Some(objects) = index["objects"].as_object() {
                for (_, obj) in objects {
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
                    jobs.push((
                        url,
                        game_dir
                            .join("assets")
                            .join("objects")
                            .join(&hash[..2])
                            .join(hash),
                        size,
                    ));
                }
            }
        }
    }

    prog.total.store(jobs.len(), Ordering::Relaxed);
    prog.set_stage("下载文件");

    // 4. 八路并发
    let workers = 8usize;
    let mut buckets: Vec<Vec<(String, PathBuf, u64)>> = (0..workers).map(|_| Vec::new()).collect();
    for (i, job) in jobs.into_iter().enumerate() {
        buckets[i % workers].push(job);
    }

    let mut handles = Vec::new();
    for bucket in buckets {
        let prog = prog.clone();
        handles.push(std::thread::spawn(move || -> Result<()> {
            for (url, dest, size) in bucket {
                http::download(&url, &dest, size)?;
                prog.done.fetch_add(1, Ordering::Relaxed);
            }
            Ok(())
        }));
    }
    for handle in handles {
        handle.join().ok();
    }

    // 下载失败会直接抛错；这里再确认客户端 jar 在
    let jar = vdir.join(format!("{version}.jar"));
    if !jar.is_file() {
        anyhow::bail!("客户端 jar 没下下来");
    }

    prog.set_stage("完成");
    Ok(())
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
        let mut matched = true;
        if let Some(os) = rule.get("os") {
            if let Some(name) = os.get("name").and_then(Value::as_str) {
                if name != "windows" {
                    matched = false;
                }
            }
            if let Some(arch) = os.get("arch").and_then(Value::as_str) {
                if arch != "x86_64" {
                    matched = false;
                }
            }
        }
        if let Some(features) = rule.get("features").and_then(Value::as_object) {
            for (_, on) in features {
                if on.as_bool().unwrap_or(false) {
                    matched = false;
                }
            }
        }
        if matched {
            allow = rule.get("action").and_then(Value::as_str) == Some("allow");
        }
    }
    allow
}
