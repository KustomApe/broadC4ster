//! YouTube live chat via the Data API v3 with an API key.
//!
//! Prefers `liveChatMessages.streamList`, a server-streaming endpoint that pushes messages as
//! they arrive. The server closes each stream after ~10 seconds; we resume with
//! `nextPageToken`. Each (re)connection costs 5 quota units, the same as one `list` poll.

use super::{ChatMessage, ConnState, Reporter};
use crate::config::{AlertKind, Platform, YouTubeChatMode};
use futures_util::StreamExt;
use serde_json::Value;
use std::collections::{HashSet, VecDeque};
use std::sync::Mutex;
use std::time::{Duration, Instant};

/// Accepts a bare video ID or any watch / live / youtu.be / studio URL.
pub fn extract_video_id(input: &str) -> Option<String> {
    let s = input.trim();
    let id_re = regex::Regex::new(r"^[A-Za-z0-9_-]{11}$").ok()?;
    if id_re.is_match(s) {
        return Some(s.to_string());
    }
    let url = reqwest::Url::parse(s).ok()?;
    if let Some((_, v)) = url.query_pairs().find(|(k, _)| k == "v") {
        return Some(v.into_owned());
    }
    let parts: Vec<&str> = url.path().split('/').filter(|p| !p.is_empty()).collect();
    if url.host_str().is_some_and(|h| h.contains("youtu.be")) {
        return parts.first().map(|s| s.to_string());
    }
    for marker in ["live", "embed", "shorts", "video"] {
        if let Some(i) = parts.iter().position(|p| *p == marker) {
            if let Some(id) = parts.get(i + 1) {
                return Some(id.to_string());
            }
        }
    }
    None
}

// MARK: quota meter

/// Counts YouTube Data API quota units used today. The quota resets at midnight Pacific Time.
pub mod quota {
    use super::Mutex;
    use std::collections::BTreeMap;
    use std::path::PathBuf;

    static LOCK: Mutex<()> = Mutex::new(());

    fn path() -> PathBuf {
        crate::config::StudioConfig::path().with_file_name("youtube_quota.json")
    }

    fn today() -> String {
        chrono::Utc::now().with_timezone(&chrono_tz::America::Los_Angeles).format("%Y-%m-%d").to_string()
    }

    fn read() -> BTreeMap<String, i64> {
        std::fs::read(path()).ok().and_then(|d| serde_json::from_slice(&d).ok()).unwrap_or_default()
    }

    pub fn units_today() -> i64 {
        let _g = LOCK.lock();
        read().get(&today()).copied().unwrap_or(0)
    }

    pub fn add(units: i64) -> i64 {
        let _g = LOCK.lock();
        let key = today();
        let mut m = read();
        // Only today's count matters; drop older days.
        m.retain(|k, _| *k == key);
        let v = m.get(&key).copied().unwrap_or(0) + units;
        m.insert(key, v);
        let p = path();
        if let Some(dir) = p.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        if let Ok(data) = serde_json::to_vec(&m) {
            let _ = std::fs::write(p, data);
        }
        v
    }
}

// MARK: JSON object scanner

/// Extracts top-level JSON objects from a byte stream regardless of framing
/// (a streamed JSON array, newline-delimited JSON or server-sent events).
#[derive(Default)]
pub struct JsonObjectScanner {
    buffer: Vec<u8>,
    depth: usize,
    in_string: bool,
    escaped: bool,
}

impl JsonObjectScanner {
    pub fn feed(&mut self, b: u8) -> Option<Vec<u8>> {
        if self.depth == 0 {
            if b == b'{' {
                self.depth = 1;
                self.buffer.clear();
                self.buffer.push(b);
            }
            return None;
        }
        self.buffer.push(b);
        if self.in_string {
            if self.escaped {
                self.escaped = false;
            } else if b == b'\\' {
                self.escaped = true;
            } else if b == b'"' {
                self.in_string = false;
            }
            return None;
        }
        match b {
            b'"' => self.in_string = true,
            b'{' => self.depth += 1,
            b'}' => {
                self.depth -= 1;
                if self.depth == 0 {
                    return Some(std::mem::take(&mut self.buffer));
                }
            }
            _ => {}
        }
        None
    }
}

// MARK: errors

#[derive(Debug)]
enum Failure {
    Api { reason: String, message: String },
    ChatEnded,
    Other(String),
}

impl Failure {
    fn parse(status: u16, json: &Value) -> Failure {
        let err = &json["error"];
        let reason = err["errors"][0]["reason"]
            .as_str()
            .or_else(|| err["details"].as_array().and_then(|d| d.iter().find_map(|x| x["reason"].as_str())))
            .or_else(|| err["status"].as_str())
            .unwrap_or("")
            .to_string();
        let message = err["message"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {status}"));
        Failure::Api { reason, message }
    }

    fn reason(&self) -> &str {
        match self {
            Failure::Api { reason, .. } => reason,
            _ => "",
        }
    }

    /// The chat is over or unreachable: retrying would only burn quota.
    fn is_terminal(&self) -> bool {
        matches!(self, Failure::ChatEnded)
            || [
                "liveChatEnded",
                "liveChatDisabled",
                "liveChatNotFound",
                "forbidden",
                "quotaExceeded",
                "keyInvalid",
                "invalidCredentials",
                "chatEnded",
            ]
            .contains(&self.reason())
    }

    /// The chat itself answered (as opposed to the streaming endpoint being unusable).
    fn is_chat_level(&self) -> bool {
        self.is_terminal() || ["rateLimitExceeded", "pageTokenInvalid", "invalidPageToken"].contains(&self.reason())
    }

    fn is_page_token(&self) -> bool {
        ["pageTokenInvalid", "invalidPageToken"].contains(&self.reason())
    }

    fn describe(&self) -> String {
        match self {
            Failure::ChatEnded => "配信が終了しました".into(),
            Failure::Other(m) => m.clone(),
            Failure::Api { reason, message } => match reason.as_str() {
                "liveChatEnded" | "chatEnded" => "配信が終了しました".into(),
                "liveChatDisabled" => "この配信ではチャットが無効です".into(),
                "liveChatNotFound" => "ライブチャットが見つかりません".into(),
                "forbidden" => "このチャットは読み取れません（限定公開・メンバー限定など）".into(),
                "quotaExceeded" => "本日の API 割り当てを使い切りました（太平洋時間 0 時にリセット）".into(),
                "rateLimitExceeded" => "リクエストが速すぎます".into(),
                "keyInvalid" | "invalidCredentials" => "API キーが無効です".into(),
                _ => message.clone(),
            },
        }
    }
}

// MARK: client

struct Client {
    http: reqwest::Client,
    api_key: String,
    min_interval: f64,
    seen: HashSet<String>,
    seen_order: VecDeque<String>,
    r: Reporter,
}

const BASE: &str = "https://youtube.googleapis.com/youtube/v3/";

impl Client {
    /// The key goes in a header so it never appears in URLs (and therefore not in logs).
    fn request(&self, path: &str, params: &[(&str, &str)]) -> Result<reqwest::RequestBuilder, Failure> {
        let mut sorted = params.to_vec();
        sorted.sort_by_key(|p| p.0);
        let url = reqwest::Url::parse_with_params(&format!("{BASE}{path}"), sorted).map_err(|e| Failure::Other(e.to_string()))?;
        Ok(self.http.get(url).header("x-goog-api-key", &self.api_key).header("Accept", "application/json"))
    }

    async fn get(&self, path: &str, params: &[(&str, &str)], units: i64) -> Result<Value, Failure> {
        quota::add(units);
        let resp = self.request(path, params)?.send().await.map_err(|e| Failure::Other(e.to_string()))?;
        let status = resp.status().as_u16();
        let json: Value = resp.json().await.unwrap_or(Value::Null);
        if status != 200 {
            return Err(Failure::parse(status, &json));
        }
        Ok(json)
    }

    async fn fetch_chat_id(&self, video_id: &str) -> Result<String, Failure> {
        let v = self.get("videos", &[("part", "liveStreamingDetails"), ("id", video_id)], 1).await?;
        let details = &v["items"][0]["liveStreamingDetails"];
        if let Some(id) = details["activeLiveChatId"].as_str() {
            return Ok(id.to_string());
        }
        if !details["actualEndTime"].is_null() {
            return Err(Failure::ChatEnded);
        }
        Err(Failure::Other("ライブチャットが見つかりません（配信中か確認してください）".into()))
    }

    /// Reads streamList responses; reconnects with the latest page token whenever the server closes the stream.
    async fn stream_loop(&mut self, chat_id: &str) -> Result<(), Failure> {
        let mut page_token: Option<String> = None;
        let mut last_connect: Option<Instant> = None;
        loop {
            // Guard the quota in case the server ever closes streams immediately.
            if let Some(t) = last_connect {
                let wait = self.min_interval - t.elapsed().as_secs_f64();
                if wait > 0.0 {
                    tokio::time::sleep(Duration::from_secs_f64(wait)).await;
                }
            }
            last_connect = Some(Instant::now());

            let mut params = vec![("liveChatId", chat_id), ("part", "snippet,authorDetails")];
            if let Some(t) = &page_token {
                params.push(("pageToken", t.as_str()));
            }
            let req = self.request("liveChat/messages/stream", &params)?.timeout(Duration::from_secs(60));
            quota::add(5);
            let resp = req.send().await.map_err(|e| Failure::Other(e.to_string()))?;
            let status = resp.status().as_u16();
            let mut bytes = resp.bytes_stream();
            let mut scanner = JsonObjectScanner::default();

            if status != 200 {
                let mut body = Vec::new();
                while let Some(chunk) = bytes.next().await {
                    let Ok(chunk) = chunk else { break };
                    body.extend_from_slice(&chunk);
                    if body.len() > 65_536 {
                        break;
                    }
                }
                // Error bodies from this endpoint come wrapped in a JSON array: take the first object.
                let mut es = JsonObjectScanner::default();
                let json = body
                    .iter()
                    .find_map(|b| es.feed(*b))
                    .and_then(|o| serde_json::from_slice::<Value>(&o).ok())
                    .unwrap_or(Value::Null);
                let e = Failure::parse(status, &json);
                if e.is_page_token() {
                    page_token = None; // start over from the latest messages
                    continue;
                }
                return Err(e);
            }

            while let Some(chunk) = bytes.next().await {
                // A dropped connection just ends this stream; the next pass resumes from the token.
                let Ok(chunk) = chunk else { break };
                for b in chunk.iter() {
                    let Some(obj) = scanner.feed(*b) else { continue };
                    let Ok(obj) = serde_json::from_slice::<Value>(&obj) else { continue };
                    if !obj["error"].is_null() {
                        return Err(Failure::parse(status, &obj));
                    }
                    if obj["kind"].as_str() != Some("youtube#liveChatMessageListResponse") && obj["items"].is_null() {
                        continue;
                    }
                    self.handle(&obj)?;
                    if let Some(t) = obj["nextPageToken"].as_str().filter(|t| !t.is_empty()) {
                        page_token = Some(t.to_string());
                    }
                }
            }
        }
    }

    /// Fallback: periodic `liveChatMessages.list`.
    async fn poll_loop(&mut self, chat_id: &str) -> Result<(), Failure> {
        let mut page_token: Option<String> = None;
        loop {
            let mut params = vec![("liveChatId", chat_id), ("part", "snippet,authorDetails"), ("maxResults", "200")];
            if let Some(t) = &page_token {
                params.push(("pageToken", t.as_str()));
            }
            let res = self.get("liveChat/messages", &params, 5).await?;
            self.handle(&res)?;
            page_token = res["nextPageToken"].as_str().map(String::from);
            let ms = res["pollingIntervalMillis"].as_f64().unwrap_or(5000.0);
            tokio::time::sleep(Duration::from_secs_f64((ms / 1000.0).max(self.min_interval))).await;
        }
    }

    fn handle(&mut self, res: &Value) -> Result<(), Failure> {
        let mut ended = !res["offlineAt"].is_null();
        for item in res["items"].as_array().into_iter().flatten() {
            if item["snippet"]["type"].as_str() == Some("chatEndedEvent") {
                ended = true;
                continue;
            }
            let Some(id) = item["id"].as_str() else { continue };
            if self.seen.contains(id) {
                continue;
            }
            if let Some(m) = message(item) {
                self.remember(id);
                self.r.message(m);
            }
        }
        if ended { Err(Failure::ChatEnded) } else { Ok(()) }
    }

    fn remember(&mut self, id: &str) {
        self.seen.insert(id.to_string());
        self.seen_order.push_back(id.to_string());
        if self.seen_order.len() > 5000 {
            for old in self.seen_order.drain(..1000) {
                self.seen.remove(&old);
            }
        }
    }
}

pub async fn run(api_key: String, video: String, min_interval: f64, mode: YouTubeChatMode, r: Reporter) {
    let api_key = api_key.trim().to_string();
    if api_key.is_empty() {
        r.state(ConnState::Error("APIキー未設定".into()));
        return;
    }
    let Some(video_id) = extract_video_id(&video) else {
        r.state(ConnState::Error("動画ID/URLが不正です".into()));
        return;
    };
    let mut c = Client {
        http: reqwest::Client::new(),
        api_key,
        min_interval: min_interval.max(2.0),
        seen: HashSet::new(),
        seen_order: VecDeque::new(),
        r: r.clone(),
    };

    let mut use_stream = mode != YouTubeChatMode::Poll;
    loop {
        r.state(ConnState::Connecting);
        let result = async {
            let chat_id = c.fetch_chat_id(&video_id).await?;
            r.chat_id(Some(chat_id.clone()));
            r.state(ConnState::Connected);
            if use_stream {
                match c.stream_loop(&chat_id).await {
                    Err(e) if mode == YouTubeChatMode::Auto && !e.is_chat_level() => {
                        // The streaming endpoint itself can't be used: poll for the rest of this session.
                        use_stream = false;
                        r.info(format!("streamList が使えないためポーリングに切り替えました（{}）", e.describe()));
                        Ok(())
                    }
                    other => other,
                }
            } else {
                c.poll_loop(&chat_id).await
            }
        }
        .await;
        match result {
            Ok(()) => continue,
            Err(e) if e.is_terminal() => {
                r.state(ConnState::Error(e.describe()));
                return;
            }
            Err(e) => {
                r.state(ConnState::Error(e.describe()));
                tokio::time::sleep(Duration::from_secs(15)).await;
            }
        }
    }
}

pub fn message(item: &Value) -> Option<ChatMessage> {
    let snippet = item.get("snippet")?;
    let author = item.get("authorDetails")?;
    let kind = snippet["type"].as_str().unwrap_or("");
    let mut text = snippet["displayMessage"].as_str().unwrap_or("").to_string();
    let mut highlight = None;
    let mut alert = None;
    match kind {
        "superChatEvent" => {
            let d = &snippet["superChatDetails"];
            highlight = Some(format!("💴 {}", d["amountDisplayString"].as_str().unwrap_or("")));
            alert = Some(AlertKind::SuperChat);
            if let Some(c) = d["userComment"].as_str() {
                text = c.to_string();
            }
        }
        "superStickerEvent" => {
            let d = &snippet["superStickerDetails"];
            highlight = Some(format!("💴 {} ステッカー", d["amountDisplayString"].as_str().unwrap_or("")));
            alert = Some(AlertKind::SuperChat);
        }
        "newSponsorEvent" => {
            highlight = Some("★ 新規メンバー".into());
            alert = Some(AlertKind::Membership);
        }
        "memberMilestoneChatEvent" => {
            let months = snippet["memberMilestoneChatDetails"]["memberMonth"].as_i64().unwrap_or(0);
            highlight = Some(if months > 0 { format!("★ メンバー {months} か月") } else { "★ メンバー".into() });
            alert = Some(AlertKind::Membership);
            if let Some(c) = snippet["memberMilestoneChatDetails"]["userComment"].as_str() {
                text = c.to_string();
            }
        }
        "membershipGiftingEvent" => {
            let n = snippet["membershipGiftingDetails"]["giftMembershipsCount"].as_i64().unwrap_or(1);
            highlight = Some(format!("🎁 メンバーシップ {n} 件をギフト"));
            alert = Some(AlertKind::Gift);
        }
        "giftMembershipReceivedEvent" => highlight = Some("★ メンバー（ギフト）".into()),
        "giftEvent" => {
            highlight = Some("🎁 ギフト".into());
            alert = Some(AlertKind::Gift);
        }
        "tombstone" | "userBannedEvent" | "pollEvent" | "sponsorOnlyModeStartedEvent" | "sponsorOnlyModeEndedEvent" => {
            return None;
        }
        _ => {}
    }
    if text.is_empty() && highlight.is_none() {
        return None;
    }
    let mut m = ChatMessage::new(
        item["id"].as_str().map(String::from),
        Platform::Youtube,
        author["displayName"].as_str().unwrap_or("?").to_string(),
        None,
        text,
    );
    m.is_moderator = author["isChatModerator"].as_bool().unwrap_or(false);
    m.is_owner = author["isChatOwner"].as_bool().unwrap_or(false);
    m.is_member = author["isChatSponsor"].as_bool().unwrap_or(false);
    m.highlight = highlight;
    m.alert = alert;
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn video_ids() {
        assert_eq!(extract_video_id("dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://www.youtube.com/watch?v=dQw4w9WgXcQ&t=1").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://youtu.be/dQw4w9WgXcQ").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("https://www.youtube.com/live/dQw4w9WgXcQ?si=x").as_deref(), Some("dQw4w9WgXcQ"));
        assert_eq!(extract_video_id("not a url"), None);
    }

    #[test]
    fn super_chat() {
        let item = serde_json::json!({
            "id": "1",
            "snippet": {"type": "superChatEvent", "displayMessage": "x",
                         "superChatDetails": {"amountDisplayString": "¥500", "userComment": "thanks"}},
            "authorDetails": {"displayName": "A", "isChatOwner": false}
        });
        let m = message(&item).unwrap();
        assert_eq!(m.highlight.as_deref(), Some("💴 ¥500"));
        assert_eq!(m.text, "thanks");
    }

    #[test]
    fn hidden_events() {
        let item = serde_json::json!({
            "id": "2", "snippet": {"type": "tombstone", "displayMessage": "deleted"}, "authorDetails": {}
        });
        assert!(message(&item).is_none());
    }

    fn scan(input: &str) -> Vec<String> {
        let mut s = JsonObjectScanner::default();
        input.bytes().filter_map(|b| s.feed(b)).map(|o| String::from_utf8(o).unwrap()).collect()
    }

    #[test]
    fn scanner_framings() {
        // Streamed JSON array.
        assert_eq!(scan(r#"[{"a":1}, {"b":{"c":"}"}}]"#), vec![r#"{"a":1}"#, r#"{"b":{"c":"}"}}"#]);
        // NDJSON and SSE.
        assert_eq!(scan("{\"a\":1}\n{\"b\":2}\n"), vec![r#"{"a":1}"#, r#"{"b":2}"#]);
        assert_eq!(scan("data: {\"x\":\"q\\\"{\"}\n\n"), vec![r#"{"x":"q\"{"}"#]);
    }

    #[test]
    fn error_reasons() {
        let j = serde_json::json!({"error": {"message": "m", "errors": [{"reason": "quotaExceeded"}]}});
        let e = Failure::parse(403, &j);
        assert!(e.is_terminal());
        let j = serde_json::json!({"error": {"message": "not found", "status": "NOT_FOUND"}});
        let e = Failure::parse(404, &j);
        assert!(!e.is_chat_level());
    }
}
