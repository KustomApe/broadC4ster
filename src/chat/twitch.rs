//! Twitch chat: anonymous IRC over WebSocket (read-only, no login needed).

use super::{ChatMessage, ConnState, Reporter};
use crate::config::{AlertKind, Platform, Rgba};
use futures_util::{SinkExt, StreamExt};
use std::collections::HashMap;
use std::time::Duration;
use tokio_tungstenite::tungstenite::Message;

pub fn normalize_channel(input: &str) -> String {
    input
        .trim()
        .to_lowercase()
        .replace("https://www.twitch.tv/", "")
        .replace("https://twitch.tv/", "")
        .replace('#', "")
        .trim_end_matches('/')
        .to_string()
}

pub async fn run(channel: String, r: Reporter) {
    let channel = normalize_channel(&channel);
    loop {
        r.state(ConnState::Connecting);
        match tokio_tungstenite::connect_async("wss://irc-ws.chat.twitch.tv:443").await {
            Ok((ws, _)) => {
                let (mut write, mut read) = ws.split();
                let nick = 10000 + std::process::id() % 89999;
                for line in [
                    "CAP REQ :twitch.tv/tags twitch.tv/commands".to_string(),
                    "PASS SCHMOOPIIE".to_string(),
                    format!("NICK justinfan{nick}"),
                    format!("JOIN #{channel}"),
                ] {
                    let _ = write.send(Message::Text(line.into())).await;
                }
                'conn: while let Some(msg) = read.next().await {
                    match msg {
                        Ok(Message::Text(t)) => {
                            for line in t.as_str().split("\r\n").filter(|l| !l.is_empty()) {
                                if line.starts_with("PING") {
                                    let _ = write.send(Message::Text("PONG :tmi.twitch.tv".into())).await;
                                } else if let Some(m) = parse(line) {
                                    r.message(m);
                                } else if line.contains(" ROOMSTATE ") || line.contains(" 366 ") {
                                    r.state(ConnState::Connected);
                                } else if line.contains(" RECONNECT") {
                                    break 'conn;
                                }
                            }
                        }
                        Ok(Message::Close(_)) => break,
                        Ok(_) => {}
                        Err(e) => {
                            r.state(ConnState::Error(e.to_string()));
                            break;
                        }
                    }
                }
            }
            Err(e) => r.state(ConnState::Error(e.to_string())),
        }
        tokio::time::sleep(Duration::from_secs(3)).await;
    }
}

fn unescape_tag(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('s') => out.push(' '),
                Some(':') => out.push(';'),
                Some('\\') => out.push('\\'),
                Some('r') => out.push('\r'),
                Some('n') => out.push('\n'),
                Some(o) => out.push(o),
                None => {}
            }
        } else {
            out.push(c);
        }
    }
    out
}

pub fn parse(line: &str) -> Option<ChatMessage> {
    let mut rest = line;
    let mut tags: HashMap<&str, String> = HashMap::new();
    if let Some(stripped) = rest.strip_prefix('@') {
        let sp = stripped.find(' ')?;
        for pair in stripped[..sp].split(';') {
            let mut kv = pair.splitn(2, '=');
            let k = kv.next().unwrap_or("");
            tags.insert(k, unescape_tag(kv.next().unwrap_or("")));
        }
        rest = &stripped[sp + 1..];
    }
    let mut prefix = "";
    if let Some(stripped) = rest.strip_prefix(':') {
        let sp = stripped.find(' ')?;
        prefix = &stripped[..sp];
        rest = &stripped[sp + 1..];
    }
    let is_priv = rest.starts_with("PRIVMSG ");
    let is_notice = rest.starts_with("USERNOTICE ");
    if !is_priv && !is_notice {
        return None;
    }
    let mut text = rest.find(" :").map(|i| rest[i + 2..].to_string()).unwrap_or_default();
    if let Some(action) = text.strip_prefix("\u{1}ACTION ") {
        text = action.trim_end_matches('\u{1}').to_string();
    }
    let nick = prefix.split('!').next().filter(|s| !s.is_empty()).unwrap_or("?");
    let display = tags.get("display-name").filter(|s| !s.is_empty()).cloned().unwrap_or_else(|| nick.to_string());
    let badges = tags.get("badges").cloned().unwrap_or_default();

    let mut highlight = None;
    let mut alert = None;
    if let Some(bits) = tags.get("bits").filter(|b| !b.is_empty()) {
        highlight = Some(format!("💎 {bits} Bits"));
        alert = Some(AlertKind::Bits);
    }
    if is_notice {
        let sys = tags.get("system-msg").cloned().unwrap_or_else(|| "通知".into());
        let param = |k: &str| tags.get(k).cloned().unwrap_or_default();
        let (h, a) = match tags.get("msg-id").map(String::as_str).unwrap_or("") {
            "sub" | "resub" => {
                let months = param("msg-param-cumulative-months");
                (if months.is_empty() || months == "0" { "⭐ サブスク".to_string() } else { format!("⭐ サブスク {months} か月") }, Some(AlertKind::Membership))
            }
            "submysterygift" => (format!("🎁 サブスク {} 件をギフト", param("msg-param-mass-gift-count")), Some(AlertKind::Gift)),
            // One gift of a mass gift: the mass gift itself already raised the alert.
            "subgift" | "anonsubgift" if tags.contains_key("msg-param-community-gift-id") => ("🎁 ギフト".to_string(), None),
            "subgift" | "anonsubgift" => (format!("🎁 {} さんへサブスクをギフト", param("msg-param-recipient-display-name")), Some(AlertKind::Gift)),
            "raid" => (format!("🚀 {} 人でレイド", param("msg-param-viewerCount")), Some(AlertKind::Raid)),
            _ => ("★".to_string(), None),
        };
        highlight = Some(h);
        alert = a.or(alert);
        text = if text.is_empty() { sys } else { format!("{sys} — {text}") };
    }

    let mut m = ChatMessage::new(
        tags.get("id").cloned(),
        Platform::Twitch,
        display,
        tags.get("color").and_then(|c| Rgba::from_hex(c)),
        text,
    );
    m.is_moderator = tags.get("mod").map(|s| s == "1").unwrap_or(false);
    m.is_owner = badges.contains("broadcaster/");
    m.is_member = tags.get("subscriber").map(|s| s == "1").unwrap_or(false);
    m.highlight = highlight;
    m.alert = alert;
    Some(m)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_privmsg_with_tags() {
        let line = "@badges=broadcaster/1;color=#FF0000;display-name=Foo\\sBar;id=abc;mod=0;subscriber=1 :foo!foo@foo.tmi.twitch.tv PRIVMSG #chan :hello world";
        let m = parse(line).unwrap();
        assert_eq!(m.author, "Foo Bar");
        assert_eq!(m.text, "hello world");
        assert_eq!(m.id, "abc");
        assert!(m.is_owner && m.is_member && !m.is_moderator);
        assert_eq!(m.author_color, Some(Rgba::rgb(1.0, 0.0, 0.0)));
    }

    #[test]
    fn alerts_from_bits_subs_and_raids() {
        let bits = "@bits=100;display-name=A;id=1 :a!a@a.tmi.twitch.tv PRIVMSG #c :cheer100 nice";
        assert_eq!(parse(bits).unwrap().alert, Some(AlertKind::Bits));
        let raid = "@display-name=Raider;msg-id=raid;msg-param-viewerCount=42;system-msg=42\\sraiders;id=2 :tmi.twitch.tv USERNOTICE #c";
        let m = parse(raid).unwrap();
        assert_eq!(m.alert, Some(AlertKind::Raid));
        assert_eq!(m.highlight.as_deref(), Some("🚀 42 人でレイド"));
        let resub = "@display-name=S;msg-id=resub;msg-param-cumulative-months=7;system-msg=x;id=3 :tmi.twitch.tv USERNOTICE #c :hi";
        assert_eq!(parse(resub).unwrap().alert, Some(AlertKind::Membership));
        let part = "@display-name=G;msg-id=subgift;msg-param-community-gift-id=99;system-msg=x;id=4 :tmi.twitch.tv USERNOTICE #c";
        assert_eq!(parse(part).unwrap().alert, None, "part of a mass gift");
    }

    #[test]
    fn ignores_other_commands() {
        assert!(parse(":tmi.twitch.tv 001 justinfan1 :Welcome").is_none());
    }

    #[test]
    fn channel_normalization() {
        assert_eq!(normalize_channel(" https://www.twitch.tv/SomeOne/ "), "someone");
    }
}
