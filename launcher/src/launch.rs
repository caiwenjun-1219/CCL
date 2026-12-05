//! 启动官方 Minecraft 客户端。
//!
//! 自己不做游戏：读版本 JSON，按 Mojang 的规则拼出 java 命令行，
//! 然后 spawn 官方 jar。日志从 stdout/stderr 收回来给界面看。

use std::collections::VecDeque;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use anyhow::{Context, Result};
use serde_json::Value;

pub struct LaunchSpec {
    pub game_dir: PathBuf,
    pub java: PathBuf,
    pub version: String,
    pub username: String,
    pub memory_mb: u32,
    /// 给了就带 --quickPlayMultiplayer 直接进服
    pub server: Option<String>,
}

pub struct Game {
    child: Child,
    pub started: Instant,
    logs: Arc<Mutex<VecDeque<String>>>,
}

impl Game {
    pub fn running(&mut self) -> bool {
        matches!(self.child.try_wait(), Ok(None))
    }

    pub fn stop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }

    /// 已经退出的话返回一句描述。
    pub fn exit_note(&mut self) -> Option<String> {
        match self.child.try_wait() {
            Ok(Some(st)) if st.success() => Some("游戏已正常退出".to_owned()),
            Ok(Some(st)) => Some(format!("游戏异常退出（{st}）")),
            _ => None,
        }
    }

    pub fn logs(&self) -> Vec<String> {
        self.logs
            .lock()
            .map(|l| l.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn elapsed(&self) -> f32 {
        self.started.elapsed().as_secs_f32()
    }
}

pub fn launch(spec: &LaunchSpec) -> Result<Game> {
    let mut cmd = build(spec)?;
    cmd.stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .stdin(Stdio::null());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        // CREATE_NO_WINDOW：不弹黑框，但 stdout 仍然能收
        cmd.creation_flags(0x0800_0000);
    }

    let mut child = cmd
        .spawn()
        .with_context(|| format!("启动 Java 失败：{}", spec.java.display()))?;

    let logs = Arc::new(Mutex::new(VecDeque::new()));
    if let Some(out) = child.stdout.take() {
        pump(out, logs.clone());
    }
    if let Some(err) = child.stderr.take() {
        pump(err, logs.clone());
    }

    Ok(Game {
        child,
        started: Instant::now(),
        logs,
    })
}

fn pump<R: std::io::Read + Send + 'static>(reader: R, logs: Arc<Mutex<VecDeque<String>>>) {
    std::thread::spawn(move || {
        for line in BufReader::new(reader).lines().map_while(|l| l.ok()) {
            if let Ok(mut buf) = logs.lock() {
                buf.push_back(line);
                while buf.len() > 500 {
                    buf.pop_front();
                }
            }
        }
    });
}

/// 每个版本一个独立目录：存档、选项、日志、mods 都分开，
/// 这样 26.3 和 26.2 的存档不会互相串。
pub fn instance_dir(game_dir: &Path, version: &str) -> PathBuf {
    game_dir.join("instances").join(version)
}

/// 建好实例目录；第一次建时把根目录里的旧存档搬过来，免得看起来像丢了。
fn ensure_instance(game_dir: &Path, version: &str) -> PathBuf {
    let dir = instance_dir(game_dir, version);
    let fresh = !dir.is_dir();
    let _ = std::fs::create_dir_all(&dir);
    if fresh {
        let old = game_dir.join("saves");
        if old.is_dir() && !dir.join("saves").exists() {
            let _ = copy_dir(&old, &dir.join("saves"));
        }
        for name in ["options.txt", "servers.dat", "usercache.json"] {
            let src = game_dir.join(name);
            if src.is_file() {
                let _ = std::fs::copy(&src, dir.join(name));
            }
        }
    }
    dir
}

fn copy_dir(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)?.flatten() {
        let src = entry.path();
        let dst = to.join(entry.file_name());
        if src.is_dir() {
            copy_dir(&src, &dst)?;
        } else {
            std::fs::copy(&src, &dst)?;
        }
    }
    Ok(())
}

fn build(spec: &LaunchSpec) -> Result<Command> {
    let vdir = spec.game_dir.join("versions").join(&spec.version);
    let instance = ensure_instance(&spec.game_dir, &spec.version);
    let json_path = vdir.join(format!("{}.json", spec.version));
    let text = std::fs::read_to_string(&json_path)
        .with_context(|| format!("读不到版本描述 {}", json_path.display()))?;
    let v: Value = serde_json::from_str(&text).context("版本描述不是合法 JSON")?;

    let main_class = v["mainClass"]
        .as_str()
        .unwrap_or("net.minecraft.client.main.Main")
        .to_owned();
    let asset_index = v["assetIndex"]["id"].as_str().unwrap_or("legacy").to_owned();
    let assets = spec.game_dir.join("assets");

    // classpath：客户端 jar + 所有适用的库
    let mut cp: Vec<String> = vec![vdir
        .join(format!("{}.jar", spec.version))
        .display()
        .to_string()];
    if let Some(libs) = v["libraries"].as_array() {
        for lib in libs {
            if !rules_allow(lib.get("rules")) {
                continue;
            }
            let Some(path) = lib
                .pointer("/downloads/artifact/path")
                .and_then(Value::as_str)
            else {
                continue;
            };
            cp.push(
                spec.game_dir
                    .join("libraries")
                    .join(path)
                    .display()
                    .to_string(),
            );
        }
    }

    let uuid = uuid::Uuid::new_v3(
        &uuid::Uuid::NAMESPACE_OID,
        format!("OfflinePlayer:{}", spec.username).as_bytes(),
    );

    let mut args: Vec<String> = vec![
        format!("-Xmx{}M", spec.memory_mb.clamp(512, 16384)),
        "-Xms512M".to_owned(),
    ];

    let ctx = Ctx {
        spec,
        vdir: &vdir,
        instance: &instance,
        cp: &cp,
        assets: &assets,
        asset_index: &asset_index,
        uuid,
    };

    for entry in v["arguments"]["jvm"].as_array().cloned().unwrap_or_default() {
        for s in arg_values(&entry) {
            args.push(ctx.subst(&s));
        }
    }

    args.push(main_class);

    for entry in v["arguments"]["game"].as_array().cloned().unwrap_or_default() {
        for s in arg_values(&entry) {
            args.push(ctx.subst(&s));
        }
    }

    if let Some(server) = &spec.server {
        args.push(format!("--quickPlayMultiplayer={server}"));
    }

    let mut cmd = Command::new(&spec.java);
    cmd.args(&args).current_dir(&instance);
    Ok(cmd)
}

struct Ctx<'a> {
    spec: &'a LaunchSpec,
    vdir: &'a PathBuf,
    instance: &'a PathBuf,
    cp: &'a [String],
    assets: &'a PathBuf,
    asset_index: &'a str,
    uuid: uuid::Uuid,
}

impl Ctx<'_> {
    fn subst(&self, s: &str) -> String {
        if !s.contains("${") {
            return s.to_owned();
        }
        let natives = self.vdir.join("natives").display().to_string();
        s.replace("${natives_directory}", &natives)
            .replace("${launcher_name}", "CCL")
            .replace("${launcher_version}", env!("CARGO_PKG_VERSION"))
            .replace("${classpath}", &self.cp.join(";"))
            .replace("${auth_player_name}", &self.spec.username)
            .replace("${version_name}", &self.spec.version)
            .replace("${game_directory}", &self.instance.display().to_string())
            .replace("${assets_root}", &self.assets.display().to_string())
            .replace("${assets_index_name}", self.asset_index)
            .replace("${auth_uuid}", &self.uuid.to_string())
            .replace("${auth_access_token}", "0")
            .replace("${clientid}", "")
            .replace("${auth_xuid}", "")
            .replace("${version_type}", "release")
            .replace("${user_type}", "legacy")
    }
}

/// 一条参数可能是字符串，也可能是带 rules 的对象。
fn arg_values(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Object(_) => {
            if !rules_allow(v.get("rules")) {
                return Vec::new();
            }
            match v.get("value") {
                Some(Value::String(s)) => vec![s.clone()],
                Some(Value::Array(a)) => a
                    .iter()
                    .filter_map(|x| x.as_str().map(str::to_owned))
                    .collect(),
                _ => Vec::new(),
            }
        }
        _ => Vec::new(),
    }
}

/// Mojang 的规则表：没写 rules 就是全平台可用。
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
            if name != "windows" {
                return false;
            }
        }
        if let Some(arch) = os.get("arch").and_then(Value::as_str) {
            // 只跑 64 位；json 里 x86 指的是 32 位
            if arch != "x86_64" {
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
