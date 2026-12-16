//! YouTube live chat via Data API v3 polling with an API key.

use super::{ChatMessage, ConnState, Reporter};
use crate::config::Platform;
use serde_json::Value;
use std::collections::HashSet;
use std::time::Duration;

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

async fn get(client: &reqwest::Client, key: &str, path: &str, params: &[(&str, &str)]) -> Result<Value, String> {
    let url = reqwest::Url::parse_with_params(
        &format!("https://www.googleapis.com/youtube/v3/{path}"),
        params.iter().copied().chain([("key", key)]),
    )
    .map_err(|e| e.to_string())?;
    let resp = client.get(url).send().await.map_err(|e| e.to_string())?;
    let status = resp.status();
    let json: Value = resp.json().await.unwrap_or(Value::Null);
    if !status.is_success() {
        return Err(json["error"]["message"].as_str().map(String::from).unwrap_or_else(|| format!("HTTP {}", status.as_u16())));
    }
    Ok(json)
}

pub async fn run(api_key: String, video: String, min_interval: f64, r: Reporter) {
    let api_key = api_key.trim().to_string();
    let min_interval = min_interval.max(2.0);
    if api_key.is_empty() {
        r.state(ConnState::Error("APIキー未設定".into()));
        return;
    }
    let Some(video_id) = extract_video_id(&video) else {
        r.state(ConnState::Error("動画ID/URLが不正です".into()));
        return;
    };
    let client = reqwest::Client::new();

    loop {
        r.state(ConnState::Connecting);
        let result: Result<(), String> = async {
            let v = get(&client, &api_key, "videos", &[("part", "liveStreamingDetails"), ("id", &video_id)]).await?;
            let chat_id = v["items"][0]["liveStreamingDetails"]["activeLiveChatId"]
                .as_str()
                .ok_or("ライブチャットが見つかりません（配信中か確認）")?
                .to_string();
            r.state(ConnState::Connected);
            let mut page_token: Option<String> = None;
            let mut seen: HashSet<String> = HashSet::new();
            loop {
                let mut params = vec![("liveChatId", chat_id.as_str()), ("part", "snippet,authorDetails"), ("maxResults", "200")];
                if let Some(t) = &page_token {
                    params.push(("pageToken", t.as_str()));
                }
                let res = get(&client, &api_key, "liveChat/messages", &params).await?;
                for item in res["items"].as_array().into_iter().flatten() {
                    let Some(id) = item["id"].as_str() else { continue };
                    if seen.contains(id) {
                        continue;
                    }
                    if let Some(m) = message(item) {
                        seen.insert(id.to_string());
                        r.message(m);
                    }
                }
                if seen.len() > 5000 {
                    seen.clear();
                }
                page_token = res["nextPageToken"].as_str().map(String::from);
                if !res["offlineAt"].is_null() {
                    return Err("配信が終了しました".into());
                }
                let ms = res["pollingIntervalMillis"].as_f64().unwrap_or(5000.0);
                tokio::time::sleep(Duration::from_secs_f64((ms / 1000.0).max(min_interval))).await;
            }
        }
        .await;
        if let Err(e) = result {
            r.state(ConnState::Error(e));
        }
        tokio::time::sleep(Duration::from_secs(15)).await;
    }
}

pub fn message(item: &Value) -> Option<ChatMessage> {
    let snippet = item.get("snippet")?;
    let author = item.get("authorDetails")?;
    let kind = snippet["type"].as_str().unwrap_or("");
    let mut text = snippet["displayMessage"].as_str().unwrap_or("").to_string();
    let mut highlight = None;
    match kind {
        "superChatEvent" => {
            let d = &snippet["superChatDetails"];
            highlight = Some(format!("💴 {}", d["amountDisplayString"].as_str().unwrap_or("")));
            if let Some(c) = d["userComment"].as_str() {
                text = c.to_string();
            }
        }
        "superStickerEvent" => {
            let d = &snippet["superStickerDetails"];
            highlight = Some(format!("💴 {} ステッカー", d["amountDisplayString"].as_str().unwrap_or("")));
        }
        "newSponsorEvent" | "memberMilestoneChatEvent" => highlight = Some("★ メンバー".into()),
        "textMessageEvent" => {}
        _ if text.is_empty() => return None,
        _ => {}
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
}
