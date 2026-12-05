//! CCL 账号：登录、保存会话、退出。
//!
//! 接口在 zh.ccl.caiwenjun.top，登录后拿 access_token；启动器只用它取资料，
//! 不碰游戏本体（离线启动仍然用自己的名字）。

use std::path::PathBuf;
use std::sync::mpsc::{self, Receiver};

use anyhow::{bail, Context, Result};
use serde_json::Value;

use crate::http;

const API: &str = "https://zh.ccl.caiwenjun.top/api/v1";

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
    pub token: String,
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
    Some(Session {
        token,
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
        "token": session.token,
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

/// 同步登录（在后台线程里调用）。
pub fn login(login: &str, password: &str) -> Result<Session> {
    let body = serde_json::json!({ "login": login, "password": password }).to_string();
    let (code, text) = http::post_json(&format!("{API}/auth/login"), &body)?;
    let v: Value = serde_json::from_str(&text).context("登录响应不是 JSON")?;

    if code != 200 || v["ok"].as_bool() != Some(true) {
        let raw = v["error"]["code"]
            .as_str()
            .or_else(|| v["error"].as_str())
            .unwrap_or("unknown");
        bail!("{}", friendly(raw));
    }

    let data = &v["data"];
    if data["two_factor_required"].as_bool() == Some(true) {
        bail!("该账号开了两步验证，请先在网页端登录");
    }
    let token = data["tokens"]["access_token"]
        .as_str()
        .context("响应里没有 access_token")?
        .to_owned();
    Ok(Session {
        token,
        user: parse_user(&data["user"]),
    })
}

/// 后台登录，返回一个 channel，UI 每帧试读一次。
pub fn login_async(login: String, password: String) -> Receiver<Result<Session, String>> {
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let result = self::login(&login, &password).map_err(|e| format!("{e:#}"));
        let _ = tx.send(result);
    });
    rx
}
