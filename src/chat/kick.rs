//! Kick chat over its (unofficial) Pusher WebSocket.

use super::{ChatMessage, ConnState, Reporter};
use crate::config::{AlertKind, Platform, Rgba};
use futures_util::{SinkExt, StreamExt};
use serde_json::{Value, json};
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

pub struct KickParams {
    pub channel: String,
    pub chatroom_id: String,
    pub pusher_key: String,
    pub cluster: String,
}

/// Kick rotates its Pusher key without notice; fall back through known keys on error 4001.
const KNOWN_KEYS: [&str; 3] = ["34bf7a0ff419a2a775b9", "32cbd69e4b950bf97679", "eb1d5f283081a78b932c"];

const UA: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15";

/// The chatroom ID and, when known, the channel ID (subscription and host events arrive on it).
async fn resolve_room_id(channel: &str, manual: &str) -> Result<(String, Option<String>), String> {
    if !manual.is_empty() {
        return Ok((manual.to_string(), None));
    }
    if channel.is_empty() {
        return Err("チャンネル名が未設定です".into());
    }
    let err = || "チャットルームIDを自動取得できません。設定で「チャットルームID」を手動入力してください".to_string();
    let client = reqwest::Client::builder().user_agent(UA).build().map_err(|e| e.to_string())?;
    let v: Value = client
        .get(format!("https://kick.com/api/v2/channels/{channel}"))
        .header("Accept", "application/json")
        .send()
        .await
        .map_err(|e| e.to_string())?
        .json()
        .await
        .map_err(|_| err())?;
    let id = |x: &Value| match x {
        Value::Number(n) => Some(n.to_string()),
        Value::String(s) => Some(s.clone()),
        _ => None,
    };
    let room = id(&v["chatroom"]["id"]).ok_or_else(err)?;
    Ok((room, id(&v["id"])))
}

pub async fn run(p: KickParams, r: Reporter) {
    let channel = p.channel.trim().to_lowercase().replace("https://kick.com/", "").trim_end_matches('/').to_string();
    let manual = p.chatroom_id.trim().to_string();
    let cluster = p.cluster.trim().to_string();
    let mut keys = vec![p.pusher_key.trim().to_string()];
    for k in KNOWN_KEYS {
        if !keys.iter().any(|x| x == k) {
            keys.push(k.to_string());
        }
    }
    keys.retain(|k| !k.is_empty());
    let mut key_index = 0usize;

    loop {
        r.state(ConnState::Connecting);
        let result: Result<(), String> = async {
            let (room, channel_id) = resolve_room_id(&channel, &manual).await?;
            let mut seen: std::collections::VecDeque<String> = Default::default();
            let key = &keys[key_index % keys.len()];
            let url = format!("wss://ws-{cluster}.pusher.com/app/{key}?protocol=7&client=js&version=8.4.0&flash=false");
            let (ws, _) = tokio_tungstenite::connect_async(url.as_str()).await.map_err(|e| e.to_string())?;
            let (mut write, mut read) = ws.split();
            while let Some(msg) = read.next().await {
                let text = match msg.map_err(|e| e.to_string())? {
                    Message::Text(t) => t.to_string(),
                    Message::Close(_) => return Err("接続が閉じられました".into()),
                    _ => continue,
                };
                let Ok(v) = serde_json::from_str::<Value>(&text) else { continue };
                match v["event"].as_str().unwrap_or("") {
                    "pusher:connection_established" => {
                        let mut channels = vec![format!("chatrooms.{room}.v2"), format!("chatrooms.{room}")];
                        if let Some(c) = &channel_id {
                            channels.push(format!("channel.{c}"));
                        }
                        for ch in channels {
                            let sub = json!({"event": "pusher:subscribe", "data": {"auth": "", "channel": ch}});
                            let _ = write.send(Message::Text(sub.to_string().into())).await;
                        }
                    }
                    "pusher_internal:subscription_succeeded" => r.state(ConnState::Connected),
                    "pusher:ping" => {
                        let _ = write.send(Message::Text(json!({"event": "pusher:pong", "data": {}}).to_string().into())).await;
                    }
                    "pusher:error" => {
                        let d = match &v["data"] {
                            Value::String(s) => serde_json::from_str(s).unwrap_or(Value::Null),
                            other => other.clone(),
                        };
                        if d["code"].as_i64() == Some(4001) {
                            key_index += 1;
                            return Err("Pusher キーが拒否されました。別のキーで再接続します（設定 → チャット → Pusher 接続設定）".into());
                        }
                        return Err(d["message"].as_str().unwrap_or("pusher error").to_string());
                    }
                    "App\\Events\\ChatMessageEvent" => {
                        if let Some(data) = v["data"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()) {
                            if let Some(m) = message(&data) {
                                // The same message can arrive on more than one subscribed channel.
                                if !seen.contains(&m.id) {
                                    seen.push_back(m.id.clone());
                                    if seen.len() > 500 {
                                        seen.pop_front();
                                    }
                                    r.message(m);
                                }
                            }
                        }
                    }
                    event => {
                        if let Some(data) = v["data"].as_str().and_then(|s| serde_json::from_str::<Value>(s).ok()) {
                            if let Some(m) = event_message(event, &data) {
                                r.message(m);
                            }
                        }
                    }
                }
            }
            Err("接続が切れました".into())
        }
        .await;
        if let Err(e) = result {
            r.state(ConnState::Error(e));
        }
        tokio::time::sleep(Duration::from_secs(5)).await;
    }
}

pub fn message(d: &Value) -> Option<ChatMessage> {
    let sender = d.get("sender")?;
    // Emotes arrive as [emote:12345:name] – show the name.
    let re = regex::Regex::new(r"\[emote:\d+:([^\]]+)\]").ok()?;
    let content = re.replace_all(d["content"].as_str().unwrap_or(""), "$1").to_string();
    let identity = &sender["identity"];
    let badges: Vec<&str> = identity["badges"]
        .as_array()
        .map(|a| a.iter().filter_map(|b| b["type"].as_str()).collect())
        .unwrap_or_default();
    let mut m = ChatMessage::new(
        d["id"].as_str().map(String::from),
        Platform::Kick,
        sender["username"].as_str().unwrap_or("?").to_string(),
        identity["color"].as_str().and_then(Rgba::from_hex),
        content,
    );
    m.is_moderator = badges.contains(&"moderator");
    m.is_owner = badges.contains(&"broadcaster");
    m.is_member = badges.contains(&"subscriber");
    Some(m)
}

/// Subscriptions, gifted subscriptions, hosts and Kicks, as highlighted messages that raise alerts.
pub fn event_message(event: &str, d: &Value) -> Option<ChatMessage> {
    let name = event.rsplit('\\').next().unwrap_or(event);
    let s = |v: &Value| v.as_str().unwrap_or("").to_string();
    let (author, highlight, text, kind) = match name {
        "SubscriptionEvent" => {
            let months = d["months"].as_i64().unwrap_or(0);
            let h = if months > 1 { format!("⭐ サブスク {months} か月") } else { "⭐ サブスク".into() };
            (s(&d["username"]), h, String::new(), AlertKind::Membership)
        }
        "GiftedSubscriptionsEvent" => {
            let n = d["gifted_usernames"].as_array().map(|a| a.len()).unwrap_or(1);
            (s(&d["gifter_username"]), format!("🎁 サブスク {n} 件をギフト"), String::new(), AlertKind::Gift)
        }
        "StreamHostEvent" => {
            let viewers = d["number_viewers"].as_i64().unwrap_or(0);
            (s(&d["host_username"]), format!("🚀 {viewers} 人でホスト"), s(&d["optional_message"]), AlertKind::Raid)
        }
        n if n.contains("KicksGifted") => {
            let amount = d["gift"]["amount"].as_i64().or_else(|| d["amount"].as_i64()).unwrap_or(0);
            let who = if d["sender"]["username"].is_string() { s(&d["sender"]["username"]) } else { s(&d["username"]) };
            (who, format!("💎 {amount} Kicks"), s(&d["message"]), AlertKind::Bits)
        }
        _ => return None,
    };
    if author.is_empty() {
        return None;
    }
    let mut m = ChatMessage::new(None, Platform::Kick, author, None, text);
    m.highlight = Some(highlight);
    m.alert = Some(kind);
    Some(m)
}

#[cfg(test)]
mod tests {
    #[test]
    fn subscription_and_host_events() {
        let m = event_message("App\\Events\\SubscriptionEvent", &json!({"username": "fan", "months": 3})).unwrap();
        assert_eq!(m.alert, Some(AlertKind::Membership));
        assert_eq!(m.highlight.as_deref(), Some("⭐ サブスク 3 か月"));
        let g = event_message("App\\Events\\GiftedSubscriptionsEvent", &json!({"gifter_username": "g", "gifted_usernames": ["a", "b"]})).unwrap();
        assert_eq!(g.highlight.as_deref(), Some("🎁 サブスク 2 件をギフト"));
        assert!(event_message("App\\Events\\StreamHostEvent", &json!({"host_username": "h", "number_viewers": 12})).is_some());
        assert!(event_message("App\\Events\\PinnedMessageCreatedEvent", &json!({})).is_none());
    }

    use super::*;

    #[test]
    fn parses_message_with_emote() {
        let d = json!({
            "id": "x1",
            "content": "hi [emote:123:KEKW] there",
            "sender": {"username": "bob", "identity": {"color": "#00FF00", "badges": [{"type": "moderator"}]}}
        });
        let m = message(&d).unwrap();
        assert_eq!(m.text, "hi KEKW there");
        assert_eq!(m.author, "bob");
        assert!(m.is_moderator);
    }
}
