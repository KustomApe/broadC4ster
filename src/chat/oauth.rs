//! Signing in to post comments: Twitch (device code), YouTube and Kick (browser + PKCE through a
//! loopback redirect). Tokens live in the keychain under `oauth.<platform>.token`.

use crate::config::Platform;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

pub const TWITCH_SCOPES: &str = "user:write:chat";
pub const YOUTUBE_SCOPE: &str = "https://www.googleapis.com/auth/youtube.force-ssl";
pub const KICK_SCOPES: &str = "chat:write user:read channel:read";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Token {
    pub access_token: String,
    pub refresh_token: String,
    /// Unix seconds; 0 when unknown.
    pub expires_at: u64,
    /// Account name shown in the app.
    pub login: String,
    pub user_id: String,
}

impl Token {
    fn expired(&self) -> bool {
        self.expires_at != 0 && now() + 60 >= self.expires_at
    }
}

fn now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0)
}

fn account(p: Platform) -> String {
    format!("oauth.{}.token", p.key())
}

pub fn load(p: Platform) -> Option<Token> {
    crate::keychain::get(&account(p)).and_then(|s| serde_json::from_str(&s).ok())
}

pub fn store(p: Platform, t: Option<&Token>) {
    let text = t.and_then(|t| serde_json::to_string(t).ok()).unwrap_or_default();
    crate::keychain::set(&account(p), &text);
}

// MARK: PKCE

unsafe extern "C" {
    fn CC_SHA256(data: *const u8, len: u32, md: *mut u8) -> *mut u8;
}

fn sha256(data: &[u8]) -> [u8; 32] {
    let mut out = [0u8; 32];
    // SAFETY: CommonCrypto reads `len` bytes of `data` and writes 32 bytes to `out`.
    unsafe { CC_SHA256(data.as_ptr(), data.len() as u32, out.as_mut_ptr()) };
    out
}

pub fn base64url(data: &[u8]) -> String {
    const A: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
    let mut s = String::with_capacity(data.len() * 4 / 3 + 2);
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16 | (*c.get(1).unwrap_or(&0) as u32) << 8 | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..=c.len() {
            s.push(A[(n >> (18 - 6 * i) & 63) as usize] as char);
        }
    }
    s
}

fn random_text(bytes: usize) -> String {
    let mut buf = vec![0u8; bytes];
    if security_framework::random::SecRandom::default().copy_bytes(&mut buf).is_err() {
        buf.iter_mut().for_each(|b| *b = fastrand::u8(..));
    }
    base64url(&buf)
}

/// (verifier, S256 challenge)
pub fn pkce() -> (String, String) {
    let verifier = random_text(48);
    let challenge = base64url(&sha256(verifier.as_bytes()));
    (verifier, challenge)
}

fn open_browser(url: &str) {
    let _ = std::process::Command::new("/usr/bin/open").arg(url).spawn();
}

fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        match b[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < b.len() => {
                match std::str::from_utf8(&b[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok()) {
                    Some(v) => {
                        out.push(v);
                        i += 2;
                    }
                    None => out.push(b'%'),
                }
            }
            c => out.push(c),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Query parameters of the first line of an HTTP request ("GET /path?a=1&b=2 HTTP/1.1").
pub fn request_query(request: &str) -> Vec<(String, String)> {
    let target = request.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
    let query = target.split_once('?').map(|(_, q)| q).unwrap_or("");
    query
        .split('&')
        .filter(|p| !p.is_empty())
        .map(|p| {
            let (k, v) = p.split_once('=').unwrap_or((p, ""));
            (percent_decode(k), percent_decode(v))
        })
        .collect()
}

/// Waits for the browser to come back to the loopback address with `?code=…&state=…`.
async fn wait_for_code(listener: TcpListener, state: &str) -> Result<String, String> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(300);
    loop {
        let (mut sock, _) = tokio::time::timeout_at(deadline, listener.accept())
            .await
            .map_err(|_| "ログインが 5 分以内に完了しませんでした".to_string())?
            .map_err(|e| e.to_string())?;
        let mut buf = vec![0u8; 8192];
        let n = tokio::time::timeout(Duration::from_secs(5), sock.read(&mut buf)).await.ok().and_then(|r| r.ok()).unwrap_or(0);
        let req = String::from_utf8_lossy(&buf[..n]).into_owned();
        let q = request_query(&req);
        let get = |k: &str| q.iter().find(|(a, _)| a == k).map(|(_, v)| v.clone());
        if get("code").is_none() && get("error").is_none() {
            // favicon and the like
            let _ = sock.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n").await;
            continue;
        }
        let ok = get("code").is_some() && get("state").as_deref() == Some(state);
        let body = if ok {
            "<html><head><meta charset=utf-8></head><body style='font-family:sans-serif;padding:40px'><h2>broadC4ster にログインしました</h2><p>このタブを閉じてアプリに戻ってください。</p></body></html>"
        } else {
            "<html><head><meta charset=utf-8></head><body style='font-family:sans-serif;padding:40px'><h2>ログインできませんでした</h2><p>アプリに戻ってもう一度お試しください。</p></body></html>"
        };
        let resp = format!("HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
        let _ = sock.write_all(resp.as_bytes()).await;
        if let Some(e) = get("error") {
            return Err(format!("ログインが拒否されました: {e}"));
        }
        if !ok {
            return Err("ログインの応答が一致しません（state の不一致）".into());
        }
        return Ok(get("code").unwrap_or_default());
    }
}

fn http() -> reqwest::Client {
    reqwest::Client::builder().timeout(Duration::from_secs(20)).build().unwrap_or_default()
}

async fn json_of(resp: reqwest::Response) -> Result<Value, String> {
    let status = resp.status();
    let v: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = v["error_description"]
            .as_str()
            .or(v["message"].as_str())
            .or(v["error"]["message"].as_str())
            .or(v["error"].as_str())
            .unwrap_or("");
        return Err(format!("HTTP {}: {msg}", status.as_u16()));
    }
    Ok(v)
}

fn token_from(v: &Value, old_refresh: &str) -> Token {
    Token {
        access_token: v["access_token"].as_str().unwrap_or("").to_string(),
        refresh_token: v["refresh_token"].as_str().unwrap_or(old_refresh).to_string(),
        expires_at: v["expires_in"].as_u64().map(|s| now() + s).unwrap_or(0),
        ..Default::default()
    }
}

// MARK: Twitch (device code flow; a public client needs no secret)

pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub async fn twitch_device_start(client_id: &str) -> Result<DeviceCode, String> {
    let v = json_of(
        http()
            .post("https://id.twitch.tv/oauth2/device")
            .form(&[("client_id", client_id), ("scopes", TWITCH_SCOPES)])
            .send()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await?;
    Ok(DeviceCode {
        device_code: v["device_code"].as_str().unwrap_or("").into(),
        user_code: v["user_code"].as_str().unwrap_or("").into(),
        verification_uri: v["verification_uri"].as_str().unwrap_or("https://www.twitch.tv/activate").into(),
        interval: v["interval"].as_u64().unwrap_or(5).max(1),
        expires_in: v["expires_in"].as_u64().unwrap_or(1800),
    })
}

pub async fn twitch_device_finish(client_id: &str, d: &DeviceCode) -> Result<Token, String> {
    open_browser(&d.verification_uri);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(d.expires_in);
    loop {
        tokio::time::sleep(Duration::from_secs(d.interval)).await;
        if tokio::time::Instant::now() >= deadline {
            return Err("コードの有効期限が切れました".into());
        }
        let resp = http()
            .post("https://id.twitch.tv/oauth2/token")
            .form(&[
                ("client_id", client_id),
                ("scopes", TWITCH_SCOPES),
                ("device_code", d.device_code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let status = resp.status();
        let v: Value = resp.json().await.unwrap_or(Value::Null);
        if status.is_success() {
            let mut t = token_from(&v, "");
            twitch_identify(&mut t).await?;
            return Ok(t);
        }
        match v["message"].as_str().unwrap_or("") {
            "authorization_pending" | "slow_down" => continue,
            m => return Err(format!("Twitch: {m}")),
        }
    }
}

async fn twitch_identify(t: &mut Token) -> Result<(), String> {
    let v = json_of(
        http()
            .get("https://id.twitch.tv/oauth2/validate")
            .header("Authorization", format!("OAuth {}", t.access_token))
            .send()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await?;
    t.login = v["login"].as_str().unwrap_or("").into();
    t.user_id = v["user_id"].as_str().unwrap_or("").into();
    Ok(())
}

// MARK: browser sign-in with PKCE (YouTube, Kick)

pub async fn youtube_login(client_id: &str, client_secret: &str) -> Result<Token, String> {
    let listener = TcpListener::bind("127.0.0.1:0").await.map_err(|e| e.to_string())?;
    let port = listener.local_addr().map_err(|e| e.to_string())?.port();
    let redirect = format!("http://127.0.0.1:{port}");
    let (verifier, challenge) = pkce();
    let state = random_text(16);
    let url = reqwest::Url::parse_with_params(
        "https://accounts.google.com/o/oauth2/v2/auth",
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", YOUTUBE_SCOPE),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("access_type", "offline"),
            ("prompt", "consent"),
            ("state", state.as_str()),
        ],
    )
    .map_err(|e| e.to_string())?;
    open_browser(url.as_str());
    let code = wait_for_code(listener, &state).await?;
    let mut form = vec![
        ("code", code.as_str()),
        ("client_id", client_id),
        ("redirect_uri", redirect.as_str()),
        ("grant_type", "authorization_code"),
        ("code_verifier", verifier.as_str()),
    ];
    if !client_secret.is_empty() {
        form.push(("client_secret", client_secret));
    }
    let v = json_of(http().post("https://oauth2.googleapis.com/token").form(&form).send().await.map_err(|e| e.to_string())?).await?;
    let mut t = token_from(&v, "");
    let me = json_of(
        http()
            .get("https://www.googleapis.com/youtube/v3/channels")
            .query(&[("part", "snippet"), ("mine", "true")])
            .bearer_auth(&t.access_token)
            .send()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await;
    crate::chat::youtube::quota::add(1);
    if let Ok(me) = me {
        t.login = me["items"][0]["snippet"]["title"].as_str().unwrap_or("").into();
        t.user_id = me["items"][0]["id"].as_str().unwrap_or("").into();
    }
    Ok(t)
}

pub async fn kick_login(client_id: &str, client_secret: &str, port: u16) -> Result<Token, String> {
    let listener = TcpListener::bind(("127.0.0.1", port))
        .await
        .map_err(|e| format!("ポート {port} を開けません（ほかのアプリが使用中かもしれません）: {e}"))?;
    let redirect = format!("http://localhost:{port}/callback");
    let (verifier, challenge) = pkce();
    let state = random_text(16);
    let url = reqwest::Url::parse_with_params(
        "https://id.kick.com/oauth/authorize",
        &[
            ("client_id", client_id),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", KICK_SCOPES),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
            ("state", state.as_str()),
        ],
    )
    .map_err(|e| e.to_string())?;
    open_browser(url.as_str());
    let code = wait_for_code(listener, &state).await?;
    let v = json_of(
        http()
            .post("https://id.kick.com/oauth/token")
            .form(&[
                ("grant_type", "authorization_code"),
                ("client_id", client_id),
                ("client_secret", client_secret),
                ("redirect_uri", redirect.as_str()),
                ("code_verifier", verifier.as_str()),
                ("code", code.as_str()),
            ])
            .send()
            .await
            .map_err(|e| e.to_string())?,
    )
    .await?;
    let mut t = token_from(&v, "");
    if let Ok(me) = json_of(http().get("https://api.kick.com/public/v1/users").bearer_auth(&t.access_token).send().await.map_err(|e| e.to_string())?).await {
        t.login = me["data"][0]["name"].as_str().unwrap_or("").into();
        t.user_id = me["data"][0]["user_id"].as_i64().map(|i| i.to_string()).unwrap_or_default();
    }
    Ok(t)
}

// MARK: refresh

/// Client credentials for refreshing and posting.
#[derive(Clone, Default)]
pub struct Clients {
    pub twitch_id: String,
    pub youtube_id: String,
    pub youtube_secret: String,
    pub kick_id: String,
    pub kick_secret: String,
}

/// Returns a usable token, refreshing (and saving) it when it has expired.
pub async fn fresh(p: Platform, t: &Token, c: &Clients) -> Result<Token, String> {
    if !t.expired() {
        return Ok(t.clone());
    }
    if t.refresh_token.is_empty() {
        return Err("ログインの有効期限が切れました。もう一度ログインしてください".into());
    }
    let (url, form): (&str, Vec<(&str, &str)>) = match p {
        Platform::Twitch => (
            "https://id.twitch.tv/oauth2/token",
            vec![("grant_type", "refresh_token"), ("refresh_token", &t.refresh_token), ("client_id", &c.twitch_id)],
        ),
        Platform::Youtube => {
            let mut f = vec![("grant_type", "refresh_token"), ("refresh_token", t.refresh_token.as_str()), ("client_id", c.youtube_id.as_str())];
            if !c.youtube_secret.is_empty() {
                f.push(("client_secret", &c.youtube_secret));
            }
            ("https://oauth2.googleapis.com/token", f)
        }
        Platform::Kick => (
            "https://id.kick.com/oauth/token",
            vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", &t.refresh_token),
                ("client_id", &c.kick_id),
                ("client_secret", &c.kick_secret),
            ],
        ),
    };
    let v = json_of(http().post(url).form(&form).send().await.map_err(|e| e.to_string())?)
        .await
        .map_err(|e| format!("ログインを更新できません（もう一度ログインしてください）: {e}"))?;
    let mut n = token_from(&v, &t.refresh_token);
    n.login = t.login.clone();
    n.user_id = t.user_id.clone();
    store(p, Some(&n));
    Ok(n)
}

// MARK: posting

/// Where to post: the channel names and the YouTube live chat in use.
#[derive(Clone, Default)]
pub struct Target {
    pub twitch_channel: String,
    pub kick_channel: String,
    pub youtube_chat_id: Option<String>,
}

pub async fn post(p: Platform, t: &Token, c: &Clients, target: &Target, text: &str) -> Result<(), String> {
    let client = http();
    match p {
        Platform::Twitch => {
            let channel = target.twitch_channel.trim().trim_start_matches('#').to_lowercase();
            if channel.is_empty() {
                return Err("Twitch のチャンネル名が設定されていません".into());
            }
            let users = json_of(
                client
                    .get("https://api.twitch.tv/helix/users")
                    .query(&[("login", channel.as_str())])
                    .bearer_auth(&t.access_token)
                    .header("Client-Id", &c.twitch_id)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?,
            )
            .await?;
            let broadcaster = users["data"][0]["id"].as_str().ok_or("Twitch のチャンネルが見つかりません")?;
            let v = json_of(
                client
                    .post("https://api.twitch.tv/helix/chat/messages")
                    .bearer_auth(&t.access_token)
                    .header("Client-Id", &c.twitch_id)
                    .json(&json!({"broadcaster_id": broadcaster, "sender_id": t.user_id, "message": text}))
                    .send()
                    .await
                    .map_err(|e| e.to_string())?,
            )
            .await?;
            if v["data"][0]["is_sent"].as_bool() == Some(false) {
                let reason = v["data"][0]["drop_reason"]["message"].as_str().unwrap_or("理由不明");
                return Err(format!("送信されませんでした: {reason}"));
            }
            Ok(())
        }
        Platform::Youtube => {
            let chat_id = target.youtube_chat_id.as_deref().ok_or("YouTube のライブチャットに接続していません（先にコメントを接続してください）")?;
            let body = json!({"snippet": {"liveChatId": chat_id, "type": "textMessageEvent", "textMessageDetails": {"messageText": text}}});
            let r = client
                .post("https://www.googleapis.com/youtube/v3/liveChatMessages")
                .query(&[("part", "snippet")])
                .bearer_auth(&t.access_token)
                .json(&body)
                .send()
                .await
                .map_err(|e| e.to_string())?;
            crate::chat::youtube::quota::add(50);
            json_of(r).await.map(|_| ())
        }
        Platform::Kick => {
            let slug = target.kick_channel.trim().to_lowercase();
            let mut body = json!({"content": text, "type": "user"});
            if !slug.is_empty() {
                let ch = json_of(
                    client
                        .get("https://api.kick.com/public/v1/channels")
                        .query(&[("slug", slug.as_str())])
                        .bearer_auth(&t.access_token)
                        .send()
                        .await
                        .map_err(|e| e.to_string())?,
                )
                .await?;
                let id = ch["data"][0]["broadcaster_user_id"].as_i64().ok_or("Kick のチャンネルが見つかりません")?;
                body["broadcaster_user_id"] = json!(id);
            } else {
                // Without a channel, Kick posts to the signed-in user's own channel only with type "bot".
                body["type"] = json!("bot");
            }
            let v = json_of(
                client
                    .post("https://api.kick.com/public/v1/chat")
                    .bearer_auth(&t.access_token)
                    .json(&body)
                    .send()
                    .await
                    .map_err(|e| e.to_string())?,
            )
            .await?;
            if v["data"]["is_sent"].as_bool() == Some(false) {
                return Err("送信されませんでした".into());
            }
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pkce_matches_rfc_7636_example() {
        // RFC 7636 appendix B.
        let verifier = "dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk";
        assert_eq!(base64url(&sha256(verifier.as_bytes())), "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM");
        let (v, c) = pkce();
        assert_eq!(v.len(), 64);
        assert_eq!(c.len(), 43);
    }

    #[test]
    fn parses_callback_query() {
        let q = request_query("GET /callback?code=a%2Fb+c&state=xyz HTTP/1.1\r\nHost: localhost\r\n\r\n");
        assert_eq!(q, vec![("code".into(), "a/b c".into()), ("state".into(), "xyz".into())]);
        assert!(request_query("GET /favicon.ico HTTP/1.1").is_empty());
    }

    #[test]
    fn base64url_lengths() {
        assert_eq!(base64url(b""), "");
        assert_eq!(base64url(b"f"), "Zg");
        assert_eq!(base64url(b"fo"), "Zm8");
        assert_eq!(base64url(b"foo"), "Zm9v");
        assert_eq!(base64url(&[0xfb, 0xff]), "-_8");
    }
}
