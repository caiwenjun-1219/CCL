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

/// 进游戏用的认证信息。空 access_token 就退回离线启动。
#[derive(Clone, Default)]
pub struct Auth {
    pub name: String,
    /// 不带横线的 32 位 hex
    pub uuid: String,
    pub access_token: String,
    /// msl = 微软正版；legacy = yggdrasil 自建服
    pub user_type: String,
    /// 形如 `<jar 路径>=<认证服地址>`，CCL 账号要挂 authlib-injector
    pub java_agent: Option<String>,
}

impl Auth {
    pub fn online(&self) -> bool {
        !self.access_token.is_empty() && !self.uuid.is_empty()
    }
}

pub struct LaunchSpec {
    pub game_dir: PathBuf,
    pub java: PathBuf,
    pub version: String,
    pub username: String,
    pub memory_mb: u32,
    pub auth: Auth,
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
    let chain = load_chain(&spec.game_dir, &spec.version)?;
    let meta = &chain[0];

    // 子层优先：加载器会覆盖 mainClass，原版在最底下兜底
    let main_class = chain
        .iter()
        .find_map(|v| v["mainClass"].as_str())
        .unwrap_or("net.minecraft.client.main.Main")
        .to_owned();
    let asset_index = chain
        .iter()
        .find_map(|v| v["assetIndex"]["id"].as_str())
        .unwrap_or("legacy")
        .to_owned();
    let assets = spec.game_dir.join("assets");

    // classpath：本层 jar + 继承链上每一层的 jar + 所有适用的库
    let mut cp: Vec<String> = Vec::new();
    for layer in &chain {
        let id = layer["id"].as_str().unwrap_or(&spec.version);
        let jar = spec
            .game_dir
            .join("versions")
            .join(id)
            .join(format!("{id}.jar"));
        if jar.is_file() {
            cp.push(jar.display().to_string());
        }
    }
    // 库按「父层在前、子层在后」排列：加载器要覆盖原版的同名库时顺序才对
    for layer in chain.iter().rev() {
        for lib in layer["libraries"].as_array().cloned().unwrap_or_default() {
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

    // 1.12 及更早的版本要求 natives 是解压好的 dll，现代版本直接从 classpath 读
    prepare_natives(&spec.game_dir, &chain, &vdir);

    // 认证：有 token 就用真凭据，没有就按离线算（UUID 由名字派生，和以前一致）
    let uuid = if spec.auth.online() {
        spec.auth.uuid.clone()
    } else {
        uuid::Uuid::new_v3(
            &uuid::Uuid::NAMESPACE_OID,
            format!("OfflinePlayer:{}", spec.username).as_bytes(),
        )
        .simple()
        .to_string()
    };
    let player_name = if spec.auth.online() && !spec.auth.name.is_empty() {
        spec.auth.name.clone()
    } else {
        spec.username.clone()
    };

    let mut args: Vec<String> = vec![
        format!("-Xmx{}M", spec.memory_mb.clamp(512, 16384)),
        "-Xms512M".to_owned(),
    ];

    // authlib-injector 必须是 JVM 参数，且要排在 mainClass 之前
    if let Some(agent) = &spec.auth.java_agent {
        args.push(format!("-javaagent:{agent}"));
    }

    let ctx = Ctx {
        spec,
        vdir: &vdir,
        instance: &instance,
        cp: &cp,
        assets: &assets,
        asset_index: &asset_index,
        uuid,
        player_name,
    };

    // JVM 参数：父层在前，子层在后
    for layer in chain.iter().rev() {
        for entry in layer["arguments"]["jvm"].as_array().cloned().unwrap_or_default() {
            for s in arg_values(&entry) {
                args.push(ctx.subst(&s));
            }
        }
    }

    args.push(main_class);

    // 游戏参数：1.13 之前是 `minecraftArguments` 一整条字符串
    let mut game_args: Vec<String> = Vec::new();
    for layer in chain.iter().rev() {
        if let Some(s) = layer["minecraftArguments"].as_str() {
            game_args.extend(s.split_whitespace().map(|x| ctx.subst(x)));
        }
        for entry in layer["arguments"]["game"].as_array().cloned().unwrap_or_default() {
            for s in arg_values(&entry) {
                game_args.push(ctx.subst(&s));
            }
        }
    }
    args.extend(game_args);

    if let Some(server) = &spec.server {
        args.push(format!("--quickPlayMultiplayer={server}"));
    }

    let mut cmd = Command::new(&spec.java);
    cmd.args(&args).current_dir(&instance);
    let _ = meta;

    // 排查认证参数用：把完整命令行转储出来，然后不真的启动
    if let Ok(path) = std::env::var("CCL_PRINT_CMD") {
        let mut out = cmd.get_program().to_string_lossy().to_string();
        for a in cmd.get_args() {
            out.push('\n');
            out.push_str(&a.to_string_lossy());
        }
        let _ = std::fs::write(&path, out);
        anyhow::bail!("已转储命令行到 {path}");
    }
    Ok(cmd)
}

/// 读版本 JSON 并沿 `inheritsFrom` 往上展开，返回 [本层, 父层, ...]。
fn load_chain(game_dir: &Path, version: &str) -> Result<Vec<Value>> {
    let path = game_dir
        .join("versions")
        .join(version)
        .join(format!("{version}.json"));
    let text = std::fs::read_to_string(&path)
        .with_context(|| format!("读不到版本描述 {}", path.display()))?;
    let root: Value = serde_json::from_str(&text).context("版本描述不是合法 JSON")?;
    let mut chain = vec![root.clone()];
    let mut seen = std::collections::HashSet::new();
    seen.insert(version.to_owned());
    let mut cur = root;
    for _ in 0..8 {
        let Some(parent) = cur["inheritsFrom"].as_str() else {
            break;
        };
        if !seen.insert(parent.to_owned()) {
            break;
        }
        let p = game_dir
            .join("versions")
            .join(parent)
            .join(format!("{parent}.json"));
        let Ok(text) = std::fs::read_to_string(&p) else {
            break;
        };
        let Ok(v) = serde_json::from_str::<Value>(&text) else {
            break;
        };
        chain.push(v.clone());
        cur = v;
    }
    Ok(chain)
}

/// 把 `downloads.classifiers["natives-windows"]` 的 jar 解压到 `natives/`。
/// 失败不影响启动：现代版本压根没这个字段。
fn prepare_natives(game_dir: &Path, chain: &[Value], vdir: &Path) {
    let natives = vdir.join("natives");
    let mut any = false;
    for layer in chain {
        for lib in layer["libraries"].as_array().cloned().unwrap_or_default() {
            if !rules_allow(lib.get("rules")) {
                continue;
            }
            let Some(nat) = lib
                .pointer(&format!("/downloads/classifiers/{}", crate::platform::native_classifier()))
            else {
                continue;
            };
            let Some(path) = nat["path"].as_str() else {
                continue;
            };
            let jar = game_dir.join("libraries").join(path);
            if !jar.is_file() {
                continue;
            }
            if unzip_into(&jar, &natives).is_ok() {
                any = true;
            }
        }
    }
    if any {
        let _ = std::fs::create_dir_all(&natives);
    }
}

fn unzip_into(jar: &Path, dest: &Path) -> Result<()> {
    let file = std::fs::File::open(jar)?;
    let mut zip = zip::ZipArchive::new(file)?;
    std::fs::create_dir_all(dest)?;
    for i in 0..zip.len() {
        let mut entry = zip.by_index(i)?;
        // 只要顶层文件，跳过 META-INF 和目录项
        if entry.is_dir() || entry.name().contains('/') {
            continue;
        }
        if entry.name().starts_with("META-INF") {
            continue;
        }
        let out = dest.join(entry.name());
        let mut buf = Vec::new();
        std::io::Read::read_to_end(&mut entry, &mut buf)?;
        std::fs::write(out, buf)?;
    }
    Ok(())
}

struct Ctx<'a> {
    spec: &'a LaunchSpec,
    vdir: &'a PathBuf,
    instance: &'a PathBuf,
    cp: &'a [String],
    assets: &'a PathBuf,
    asset_index: &'a str,
    uuid: String,
    player_name: String,
}

impl Ctx<'_> {
    fn subst(&self, s: &str) -> String {
        if !s.contains("${") {
            return s.to_owned();
        }
        let natives = self.vdir.join("natives").display().to_string();
        let lib_dir = self
            .spec
            .game_dir
            .join("libraries")
            .display()
            .to_string();
        let online = self.spec.auth.online();
        let token = if online {
            self.spec.auth.access_token.clone()
        } else {
            "0".to_owned()
        };
        let user_type = if online {
            if self.spec.auth.user_type.is_empty() {
                "legacy".to_owned()
            } else {
                self.spec.auth.user_type.clone()
            }
        } else {
            "legacy".to_owned()
        };
        s.replace("${natives_directory}", &natives)
            .replace("${library_directory}", &lib_dir)
            .replace("${classpath_separator}", crate::platform::CLASSPATH_SEP)
            .replace("${launcher_name}", "CCL")
            .replace("${launcher_version}", env!("CARGO_PKG_VERSION"))
            .replace("${classpath}", &self.cp.join(crate::platform::CLASSPATH_SEP))
            .replace("${auth_player_name}", &self.player_name)
            .replace("${version_name}", &self.spec.version)
            .replace("${game_directory}", &self.instance.display().to_string())
            .replace("${assets_root}", &self.assets.display().to_string())
            .replace("${game_assets}", &self.assets.display().to_string())
            .replace("${assets_index_name}", self.asset_index)
            .replace("${auth_uuid}", &self.uuid)
            .replace("${auth_access_token}", &token)
            .replace("${auth_session}", &format!("token:{token}:{}", self.uuid))
            .replace("${clientid}", "")
            .replace("${auth_xuid}", "")
            .replace("${user_properties}", "{}")
            .replace("${version_type}", "release")
            .replace("${user_type}", &user_type)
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
            if name != crate::platform::OS_NAME {
                return false;
            }
        }
        if let Some(arch) = os.get("arch").and_then(Value::as_str) {
            // 官方 JSON 里只有 x86 / x86_64，arm64 Mac 按 x86_64 走 Rosetta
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
