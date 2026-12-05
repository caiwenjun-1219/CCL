//! 账号：CCL 账号与微软账号。
//!
//! 两种账号都要能"真的登进游戏"，不只是取个昵称：
//! - CCL 账号走自家 yggdrasil，启动时挂 authlib-injector，游戏才认这个登录服；
//! - 微软账号走 device code 换 MC 凭据，`--userType msl` 直接由官方验证。
//!
//! 会话落在 `%APPDATA%\CCL\account.json`，微软那边存 refresh token，过期自动续。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::sync::Arc;

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::http;
use crate::microsoft;

const API: &str = "https://zh.ccl.caiwenjun.top/api/v1";
/// authlib-injector 要挂的这个地址，末尾不能带斜杠
pub const YGGDRASIL: &str = "https://zh.ccl.caiwenjun.top/api/yggdrasil";

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Kind {
    Ccl,
    Microsoft,
}

impl Kind {
    fn as_str(self) -> &'static str {
        match self {
            Kind::Ccl => "ccl",
            Kind::Microsoft => "microsoft",
        }
    }
    fn parse(s: &str) -> Kind {
        if s == "microsoft" {
            Kind::Microsoft
        } else {
            Kind::Ccl
        }
    }
}

/// 进游戏要用的凭据。
#[derive(Clone, Default, Debug)]
pub struct GameAuth {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    /// msl = 微软正版；legacy = yggdrasil 自建服
    pub user_type: String,
    /// CCL 账号才有：authlib-injector 要连的认证服
    pub yggdrasil: Option<String>,
}

impl GameAuth {
    pub fn is_live(&self) -> bool {
        !self.access_token.is_empty() && !self.uuid.is_empty()
    }
}

#[derive(Clone, Default)]
pub struct User {
    pub username: String,
    pub nickname: String,
    pub email: String,
    pub mc_name: Option<String>,
    pub skin_url: Option<String>,
}

#[derive(Clone)]
pub struct Session {
    pub kind: Kind,
    /// CCL：网页端 access_token；微软：refresh token
    pub token: String,
    pub game: GameAuth,
    pub user: User,
}

fn session_path() -> Option<PathBuf> {
    let base = std::env::var("APPDATA").ok()?;
    Some(PathBuf::from(base).join("CCL").join("account.json"))
}

pub fn load() -> Option<Session> {
    let path = session_path()?;
    let text = std::fs::read_to_string(path).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    let token = v["token"].as_str()?.to_owned();
    let game = &v["game"];
    Some(Session {
        kind: Kind::parse(v["kind"].as_str().unwrap_or("ccl")),
        token,
        game: GameAuth {
            name: game["name"].as_str().unwrap_or_default().to_owned(),
            uuid: game["uuid"].as_str().unwrap_or_default().to_owned(),
            access_token: game["access_token"].as_str().unwrap_or_default().to_owned(),
            user_type: game["user_type"].as_str().unwrap_or("legacy").to_owned(),
            yggdrasil: game["yggdrasil"].as_str().map(str::to_owned),
        },
        user: parse_user(&v["user"]),
    })
}

pub fn save(session: &Session) {
    let Some(path) = session_path() else {
        return;
    };
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let body = serde_json::json!({
        "kind": session.kind.as_str(),
        "token": session.token,
        "game": {
            "name": session.game.name,
            "uuid": session.game.uuid,
            "access_token": session.game.access_token,
            "user_type": session.game.user_type,
            "yggdrasil": session.game.yggdrasil,
        },
        "user": {
            "username": session.user.username,
            "nickname": session.user.nickname,
            "email": session.user.email,
            "mc_name": session.user.mc_name,
            "skin_url": session.user.skin_url,
        }
    });
    let _ = std::fs::write(path, body.to_string());
}

pub fn clear() {
    if let Some(path) = session_path() {
        let _ = std::fs::remove_file(path);
    }
}

fn friendly(code: &str) -> &'static str {
    match code {
        "invalid_credentials" => "账号或密码不对",
        "email_not_verified" => "邮箱还没验证，先去网页完成验证",
        "rate_limited" | "too_many_requests" => "尝试太频繁，过几分钟再试",
        "invalid_token" => "登录已过期，请重新登录",
        "account_locked" => "账号被锁定，请联系管理员",
        "invalid_two_factor_code" => "动态码不对",
        "challenge_expired" => "验证超时，重新登录一次",
        _ => "登录失败，请稍后重试",
    }
}

fn parse_user(v: &Value) -> User {
    User {
        username: v["username"].as_str().unwrap_or_default().to_owned(),
        nickname: v["nickname"].as_str().unwrap_or_default().to_owned(),
        email: v["email"].as_str().unwrap_or_default().to_owned(),
        mc_name: v["mc_name"].as_str().map(str::to_owned),
        skin_url: v["skin_url"].as_str().map(str::to_owned),
    }
}

fn undash(id: &str) -> String {
    id.chars().filter(|c| *c != '-').collect()
}

/// 网页端登录，返回 access_token 与用户资料。开了两步验证时先拿 challenge 再补码。
fn web_login(login: &str, password: &str, code: &str) -> Result<(String, User)> {
    let body = serde_json::json!({ "login": login, "password": password }).to_string();
    let (status, text) = http::post_json(&format!("{API}/auth/login"), &body)?;
    let mut v: Value = serde_json::from_str(&text).context("登录响应不是 JSON")?;

    if v["data"]["two_factor_required"].as_bool() == Some(true) {
        let challenge = v["data"]["challenge_token"]
            .as_str()
            .context("缺少 challenge_token")?
            .to_owned();
        if code.trim().is_empty() {
            bail!("该账号开了两步验证，请在下面填 6 位动态码");
        }
        let body =
            serde_json::json!({ "challenge_token": challenge, "code": code.trim() }).to_string();
        let (s2, t2) = http::post_json(&format!("{API}/auth/login/2fa"), &body)?;
        v = serde_json::from_str(&t2).context("两步验证响应不是 JSON")?;
        if s2 != 200 || v["ok"].as_bool() != Some(true) {
            let raw = v["error"]["code"].as_str().unwrap_or("unknown");
            bail!("{}", friendly(raw));
        }
    } else if status != 200 || v["ok"].as_bool() != Some(true) {
        let raw = v["error"]["code"]
            .as_str()
            .or_else(|| v["error"].as_str())
            .unwrap_or("unknown");
        bail!("{}", friendly(raw));
    }

    let data = &v["data"];
    let token = data["tokens"]["access_token"]
        .as_str()
        .context("响应里没有 access_token")?
        .to_owned();
    Ok((token, parse_user(&data["user"])))
}

/// 拿 yggdrasil 的 accessToken，游戏内认证就靠它。
fn yggdrasil_authenticate(username: &str, password: &str) -> Result<GameAuth> {
    // 两步验证的约定：动态码直接拼在密码后面
    let body = serde_json::json!({
        "username": username,
        "password": password,
        "clientToken": format!("ccl-launcher-{}", env!("CARGO_PKG_VERSION")),
        "requestUser": false,
    })
    .to_string();
    let (status, text) =
        http::post_json(&format!("{YGGDRASIL}/authserver/authenticate"), &body)?;
    let v: Value = serde_json::from_str(&text).context("认证响应不是 JSON")?;
    if status != 200 {
        let msg = v["errorMessage"].as_str().unwrap_or("认证失败");
        bail!("游戏内认证失败：{msg}");
    }
    let token = v["accessToken"].as_str().unwrap_or_default().to_owned();
    let profile = &v["selectedProfile"];
    let uuid = profile["id"].as_str().unwrap_or_default();
    let name = profile["name"].as_str().unwrap_or_default();
    if token.is_empty() || uuid.is_empty() {
        bail!("游戏内认证返回不完整");
    }
    Ok(GameAuth {
        name: name.to_owned(),
        uuid: undash(uuid),
        access_token: token,
        user_type: "legacy".to_owned(),
        yggdrasil: Some(YGGDRASIL.to_owned()),
    })
}

/// CCL 账号登录（同步，后台线程里跑）：网页端 + 游戏内两套凭据一次拿齐。
pub fn login_ccl(login: &str, password: &str, code: &str) -> Result<Session> {
    let (token, user) = web_login(login, password, code)?;
    // 网页端允许用邮箱登录，yggdrasil 那边认用户名；2FA 账号要把码拼回密码
    let pass = if code.trim().is_empty() {
        password.to_owned()
    } else {
        format!("{password}{}", code.trim())
    };
    let game = yggdrasil_authenticate(&user.username, &pass)
        .with_context(|| "账号登录成功，但游戏内认证没通过")?;
    Ok(Session {
        kind: Kind::Ccl,
        token,
        game,
        user,
    })
}

/// 后台跑 CCL 登录，UI 每帧试读一次。
pub fn login_ccl_async(
    login: String,
    password: String,
    code: String,
) -> Receiver<Result<Session, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = login_ccl(&login, &password, &code).map_err(|e| format!("{e:#}"));
        let _ = tx.send(result);
    });
    rx
}

/// 微软登录：后台线程，把用户码和进度一路报给界面。
pub fn login_microsoft_async(cancel: Arc<AtomicBool>) -> Receiver<microsoft::Event> {
    let (out_tx, out_rx) = mpsc::channel();
    std::thread::spawn(move || {
        microsoft::login(cancel, out_tx);
    });
    out_rx
}

/// 把微软登录结果落成会话。
pub fn session_from_microsoft(login: microsoft::Login) -> Session {
    Session {
        kind: Kind::Microsoft,
        token: login.refresh_token.clone(),
        game: GameAuth {
            name: login.name.clone(),
            uuid: undash(&login.uuid),
            access_token: login.access_token,
            user_type: "msl".to_owned(),
            yggdrasil: None,
        },
        user: User {
            username: login.name.clone(),
            nickname: login.name.clone(),
            email: String::new(),
            mc_name: Some(login.name),
            skin_url: None,
        },
    }
}

/// 微软 token 24 小时过期，启动前顺手续一下；续不动就返回 None 让用户重新登录。
pub fn refresh_microsoft(session: &Session) -> Option<Session> {
    if session.kind != Kind::Microsoft {
        return None;
    }
    let login = microsoft::refresh(&session.token).ok()?;
    let mut next = session_from_microsoft(login);
    next.user = session.user.clone();
    Some(next)
}

/// 取消正在进行的微软登录。
pub fn cancel(cancel: &Arc<AtomicBool>) {
    cancel.store(true, Ordering::Relaxed);
}

const AUTHLIB_LATEST: &str = "https://authlib-injector.yushi.moe/artifact/latest.json";
/// latest.json 拿不到时的兜底版本
const AUTHLIB_FALLBACK: &str = "https://authlib-injector.yushi.moe/artifact/56/authlib-injector-1.2.8.jar";

/// 备好 authlib-injector.jar。CCL 账号要挂它，游戏才会去自家登录服验 token。
pub fn ensure_authlib_injector(game_dir: &std::path::Path) -> Result<PathBuf> {
    let dest = game_dir.join("authlib-injector.jar");
    if let Ok(meta) = std::fs::metadata(&dest) {
        // 这个 jar 三百多 KB，小得离谱就当成半截文件重下
        if meta.len() > 50_000 {
            return Ok(dest);
        }
    }
    std::fs::create_dir_all(game_dir).ok();

    let url = http::get_text(AUTHLIB_LATEST)
        .ok()
        .and_then(|t| serde_json::from_str::<Value>(&t).ok())
        .and_then(|v| v["download_url"].as_str().map(str::to_owned))
        .unwrap_or_else(|| AUTHLIB_FALLBACK.to_owned());

    http::download(&url, &dest, 0).with_context(|| "下载 authlib-injector 失败")?;
    Ok(dest)
}
