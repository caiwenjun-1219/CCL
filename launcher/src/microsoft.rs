//! 微软账号登录：device code 授权 → Xbox Live → XSTS → Minecraft。
//!
//! 用的是 PCL / HMCL 走的那条老 Live Connect 通道：
//! `login.live.com/oauth20_connect.srf` 拿 8 位用户码，用户去 microsoft.com/link 输入，
//! 启动器轮询 `oauth20_token.srf` 换 token。
//!
//! 注意：`login.microsoftonline.com/consumers/oauth2/v2.0/devicecode` 现在对这个
//! 公开 client_id 会返回 AADSTS700016（应用不在租户里），走不通；v1.0 端点也已经
//! 不认 `consumers` 这个租户名。老端点反而还能用。

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::Sender;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use anyhow::{anyhow, bail, Context, Result};
use serde_json::{json, Value};

use crate::http;

const CLIENT_ID: &str = "00000000402b5328";
const SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";
const DEVICE_CODE: &str = "https://login.live.com/oauth20_connect.srf";
const TOKEN: &str = "https://login.live.com/oauth20_token.srf";
const XBL: &str = "https://user.auth.xboxlive.com/user/authenticate";
const XSTS: &str = "https://xsts.auth.xboxlive.com/xsts/authorize";
const MC_LOGIN: &str = "https://api.minecraftservices.com/authentication/login_with_xbox";
const MC_PROFILE: &str = "https://api.minecraftservices.com/minecraft/profile";

/// 8 位用户码，界面上要显示出来让用户去输入。
#[derive(Clone, Debug)]
pub struct DeviceCode {
    pub user_code: String,
    pub device_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

/// 登录成功后的游戏凭据。
#[derive(Clone, Debug)]
pub struct Login {
    pub name: String,
    pub uuid: String,
    pub access_token: String,
    pub refresh_token: String,
    /// 微软 token 到期时间（unix 秒）；MC token 只有 24 小时，靠它提前续期。
    pub expires_at: u64,
}

/// 后台线程往界面报的进度。
pub enum Event {
    /// 拿到用户码了，赶紧显示
    Code(DeviceCode),
    /// 用户已授权，正在换 Xbox / Minecraft 凭据
    Authorized,
    Done(Box<Login>),
    Failed(String),
}

fn now() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

fn field(v: &Value, key: &str) -> String {
    v[key].as_str().unwrap_or_default().to_owned()
}

/// 第一步：申请 device code。
pub fn start() -> Result<DeviceCode> {
    let (code, text) = http::post_form(
        DEVICE_CODE,
        &[
            ("client_id", CLIENT_ID),
            ("scope", SCOPE),
            ("response_type", "device_code"),
        ],
    )?;
    let v: Value = serde_json::from_str(&text).context("授权响应不是 JSON")?;
    if code != 200 {
        bail!(
            "申请登录码失败：{}",
            v["error_description"].as_str().unwrap_or("未知错误")
        );
    }
    Ok(DeviceCode {
        user_code: field(&v, "user_code"),
        device_code: field(&v, "device_code"),
        verification_uri: {
            let u = field(&v, "verification_uri");
            if u.is_empty() {
                "https://www.microsoft.com/link".to_owned()
            } else {
                u
            }
        },
        interval: v["interval"].as_u64().unwrap_or(5),
        expires_in: v["expires_in"].as_u64().unwrap_or(900),
    })
}

/// 第二步：轮询，直到用户完成授权或超时/取消。
fn wait_token(code: &DeviceCode, cancel: &AtomicBool) -> Result<(String, String)> {
    let deadline = Instant::now() + Duration::from_secs(code.expires_in);
    let mut interval = code.interval.max(3);

    while Instant::now() < deadline {
        if cancel.load(Ordering::Relaxed) {
            bail!("已取消");
        }
        std::thread::sleep(Duration::from_secs(interval));

        let (status, text) = http::post_form(
            TOKEN,
            &[
                ("client_id", CLIENT_ID),
                ("device_code", &code.device_code),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ],
        )?;
        let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);

        if status == 200 {
            let access = field(&v, "access_token");
            let refresh = field(&v, "refresh_token");
            if access.is_empty() {
                bail!("授权成功但没拿到 token");
            }
            return Ok((access, refresh));
        }

        match v["error"].as_str().unwrap_or("") {
            // 用户还没输码，继续等
            "authorization_pending" => continue,
            "slow_down" => {
                interval += 2;
                continue;
            }
            "expired_token" => bail!("登录码已过期，重新试一次"),
            "authorization_declined" => bail!("授权被拒绝"),
            other => {
                let desc = v["error_description"].as_str().unwrap_or(other);
                bail!("授权失败：{desc}");
            }
        }
    }
    bail!("等待授权超时，重新试一次")
}

/// 微软 token 换 Xbox Live token，返回 (token, uhs)。
fn xbl(ms_token: &str) -> Result<(String, String)> {
    let body = json!({
        "Properties": {
            "AuthMethod": "RPS",
            "SiteName": "user.auth.xboxlive.com",
            "RpsTicket": format!("d={ms_token}")
        },
        "RelyingParty": "http://auth.xboxlive.com",
        "TokenType": "JWT"
    })
    .to_string();
    let (code, text) = http::post_json_h(XBL, &body, &[("x-xbl-contract-version", "1")])?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if code != 200 {
        bail!("Xbox Live 认证失败：{}", v["Message"].as_str().unwrap_or("未知错误"));
    }
    let token = field(&v, "Token");
    let uhs = v
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if token.is_empty() || uhs.is_empty() {
        bail!("Xbox Live 认证返回不完整");
    }
    Ok((token, uhs))
}

/// Xbox Live token 换 XSTS token。
fn xsts(xbl_token: &str) -> Result<(String, String)> {
    let body = json!({
        "Properties": {
            "SandboxId": "RETAIL",
            "UserTokens": [xbl_token]
        },
        "RelyingParty": "rp://api.minecraftservices.com/",
        "TokenType": "JWT"
    })
    .to_string();
    let (code, text) = http::post_json_h(XSTS, &body, &[("x-xbl-contract-version", "1")])?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if code != 200 {
        // XSTS 的报错带数字码，翻译成人话，否则用户只会看到一串数字
        let xerr = v.pointer("/XErr").and_then(Value::as_u64).unwrap_or(0);
        let msg = match xerr {
            2148916233 => "这个微软账号还没有 Xbox 档案，先去 xbox.com 登录一次创建",
            2148916235 => "该账号所在地区不支持 Xbox Live",
            2148916238 => "未成年账号需要家长先加入家庭组",
            2148916227 => "该账号已被 Xbox Live 封禁",
            _ => v["Message"].as_str().unwrap_or("Xbox 安全令牌申请失败"),
        };
        bail!("{msg}");
    }
    let token = field(&v, "Token");
    let uhs = v
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();
    if token.is_empty() {
        bail!("XSTS 返回不完整");
    }
    Ok((token, uhs))
}

/// XSTS token 换 Minecraft 凭据，再查一次角色资料。
fn minecraft(xsts_token: &str, uhs: &str, refresh_token: &str, expires_at: u64) -> Result<Login> {
    let body = json!({ "identityToken": format!("XBL3.0 x={uhs};{xsts_token}") }).to_string();
    let (code, text) = http::post_json(MC_LOGIN, &body)?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if code != 200 {
        bail!("Minecraft 登录失败：{}", v["errorMessage"].as_str().unwrap_or("未知错误"));
    }
    let token = field(&v, "access_token");
    if token.is_empty() {
        bail!("Minecraft 登录没拿到 access_token");
    }

    let (pcode, ptext) =
        http::get_json_h(MC_PROFILE, &[("Authorization", &format!("Bearer {token}"))])?;
    if pcode == 404 {
        bail!("这个微软账号没有购买 Minecraft（或还没创建角色）");
    }
    let p: Value = serde_json::from_str(&ptext).unwrap_or(Value::Null);
    if pcode != 200 {
        bail!("读取 Minecraft 角色失败：HTTP {pcode}");
    }
    let uuid = field(&p, "id");
    let name = field(&p, "name");
    if uuid.is_empty() || name.is_empty() {
        bail!("Minecraft 角色资料不完整");
    }

    Ok(Login {
        name,
        uuid,
        access_token: token,
        refresh_token: refresh_token.to_owned(),
        expires_at,
    })
}

/// 完整登录：申请码 → 等授权 → 换三层 token → 查角色。
pub fn login(cancel: Arc<AtomicBool>, tx: Sender<Event>) {
    let result = (|| -> Result<Login> {
        let code = start()?;
        let _ = tx.send(Event::Code(code.clone()));
        let (ms_token, refresh) = wait_token(&code, &cancel)?;
        let _ = tx.send(Event::Authorized);
        let (xbl_token, _) = xbl(&ms_token)?;
        let (xsts_token, uhs) = xsts(&xbl_token)?;
        minecraft(&xsts_token, &uhs, &refresh, now() + 24 * 3600)
    })();

    let _ = match result {
        Ok(login) => tx.send(Event::Done(Box::new(login))),
        Err(e) => tx.send(Event::Failed(format!("{e:#}"))),
    };
}

/// 用保存下来的 refresh token 续期，省得每次启动都要重新授权。
pub fn refresh(refresh_token: &str) -> Result<Login> {
    let (code, text) = http::post_form(
        TOKEN,
        &[
            ("client_id", CLIENT_ID),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
            ("scope", SCOPE),
        ],
    )?;
    let v: Value = serde_json::from_str(&text).unwrap_or(Value::Null);
    if code != 200 {
        bail!(
            "续期失败：{}",
            v["error_description"].as_str().unwrap_or("请重新登录")
        );
    }
    let ms_token = field(&v, "access_token");
    let new_refresh = {
        let r = field(&v, "refresh_token");
        if r.is_empty() {
            refresh_token.to_owned()
        } else {
            r
        }
    };
    if ms_token.is_empty() {
        bail!("续期没拿到 token");
    }
    let (xbl_token, _) = xbl(&ms_token)?;
    let (xsts_token, uhs) = xsts(&xbl_token)?;
    minecraft(&xsts_token, &uhs, &new_refresh, now() + 24 * 3600)
        .map_err(|e| anyhow!("{e:#}"))
}

/// 打开系统浏览器去输码。
pub fn open_browser(uri: &str) {
    let _ = std::process::Command::new("explorer").arg(uri).spawn();
}
