//! NG words, NG users and link hiding for comments.

use super::ChatMessage;
use crate::config::{ChatFilterConfig, FilterScope, Platform};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Verdict {
    Show,
    /// Kept in the chat panel (dimmed) but never put on the stream.
    PanelOnly,
    Hidden,
}

enum Matcher {
    Plain(String),
    Pattern(regex::Regex),
}

impl Matcher {
    fn is_match(&self, text: &str, lower: &str) -> bool {
        match self {
            Matcher::Plain(w) => lower.contains(w.as_str()),
            Matcher::Pattern(r) => r.is_match(text),
        }
    }
}

/// The compiled form of `ChatFilterConfig`.
pub struct ChatFilter {
    config: ChatFilterConfig,
    words: Vec<Matcher>,
    users: Vec<(Option<Platform>, String)>,
    url: regex::Regex,
    /// Patterns that could not be compiled, for the settings screen.
    pub errors: Vec<String>,
}

impl Default for ChatFilter {
    fn default() -> Self {
        ChatFilter::new(&ChatFilterConfig { enabled: false, ..Default::default() })
    }
}

/// "twitch:name" → (Twitch, "name"); "name" → (any, "name"). Names compare case-insensitively.
pub fn parse_user(entry: &str) -> Option<(Option<Platform>, String)> {
    let e = entry.trim();
    if e.is_empty() {
        return None;
    }
    if let Some((p, name)) = e.split_once(':') {
        if let Some(platform) = Platform::ALL.iter().find(|x| x.key() == p.trim().to_lowercase()) {
            let name = name.trim().trim_start_matches('@').to_lowercase();
            return (!name.is_empty()).then_some((Some(*platform), name));
        }
    }
    Some((None, e.trim_start_matches('@').to_lowercase()))
}

pub fn user_entry(m: &ChatMessage) -> String {
    format!("{}:{}", m.platform.key(), m.author)
}

impl ChatFilter {
    pub fn new(c: &ChatFilterConfig) -> Self {
        let mut errors = Vec::new();
        let mut words = Vec::new();
        for w in c.ng_words.iter().map(|w| w.trim()).filter(|w| !w.is_empty()) {
            if c.use_regex {
                match regex::RegexBuilder::new(w).case_insensitive(true).build() {
                    Ok(r) => words.push(Matcher::Pattern(r)),
                    Err(_) => errors.push(format!("正規表現として読めません: {w}")),
                }
            } else {
                words.push(Matcher::Plain(w.to_lowercase()));
            }
        }
        let users = c.ng_users.iter().filter_map(|u| parse_user(u)).collect();
        let url = regex::Regex::new(r"(?i)(https?://|www\.)\S+|\b[a-z0-9-]+\.(com|net|org|jp|tv|io|gg|ly|me|co|xyz|link|info)\b(/\S*)?").unwrap();
        ChatFilter { config: c.clone(), words, users, url, errors }
    }

    pub fn config(&self) -> &ChatFilterConfig {
        &self.config
    }

    pub fn is_blocked_user(&self, m: &ChatMessage) -> bool {
        let name = m.author.to_lowercase();
        self.users.iter().any(|(p, n)| p.is_none_or(|p| p == m.platform) && *n == name)
    }

    pub fn judge(&self, m: &ChatMessage) -> Verdict {
        let c = &self.config;
        if !c.enabled {
            return Verdict::Show;
        }
        let lower = m.text.to_lowercase();
        let hit = self.is_blocked_user(m) || self.words.iter().any(|w| w.is_match(&m.text, &lower));
        if hit {
            return match c.scope {
                FilterScope::Everywhere => Verdict::Hidden,
                FilterScope::OverlayOnly => Verdict::PanelOnly,
            };
        }
        if c.hide_urls_on_overlay && self.url.is_match(&m.text) {
            return Verdict::PanelOnly;
        }
        Verdict::Show
    }

    pub fn on_stream(&self, m: &ChatMessage) -> bool {
        self.judge(m) == Verdict::Show
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn msg(p: Platform, author: &str, text: &str) -> ChatMessage {
        ChatMessage::new(None, p, author.into(), None, text.into())
    }

    #[test]
    fn words_users_and_links() {
        let cfg = ChatFilterConfig {
            enabled: true,
            ng_words: vec!["Spam".into(), "".into()],
            ng_users: vec!["twitch:Troll".into(), "@everywhere_bad".into()],
            hide_urls_on_overlay: true,
            ..Default::default()
        };
        let f = ChatFilter::new(&cfg);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "this is SPAM!")), Verdict::Hidden);
        assert_eq!(f.judge(&msg(Platform::Twitch, "troll", "hi")), Verdict::Hidden);
        assert_eq!(f.judge(&msg(Platform::Kick, "troll", "hi")), Verdict::Show, "only on Twitch");
        assert_eq!(f.judge(&msg(Platform::Kick, "Everywhere_Bad", "hi")), Verdict::Hidden);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "見て https://example.com/x")), Verdict::PanelOnly);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "go to example.com now")), Verdict::PanelOnly);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "こんにちは. またね")), Verdict::Show);

        let overlay_only = ChatFilter::new(&ChatFilterConfig { scope: FilterScope::OverlayOnly, ..cfg.clone() });
        assert_eq!(overlay_only.judge(&msg(Platform::Youtube, "a", "spam")), Verdict::PanelOnly);
        let off = ChatFilter::new(&ChatFilterConfig { enabled: false, ..cfg });
        assert_eq!(off.judge(&msg(Platform::Youtube, "a", "spam")), Verdict::Show);
    }

    #[test]
    fn regex_words() {
        let f = ChatFilter::new(&ChatFilterConfig { enabled: true, use_regex: true, ng_words: vec![r"^w+$".into(), "(".into()], ..Default::default() });
        assert_eq!(f.errors.len(), 1);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "wwww")), Verdict::Hidden);
        assert_eq!(f.judge(&msg(Platform::Youtube, "a", "wow")), Verdict::Show);
    }
}
