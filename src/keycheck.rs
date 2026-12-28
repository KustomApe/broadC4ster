//! Checks pasted stream keys before going live, and turns ffmpeg's connection
//! errors into messages that say which service failed and why.

use crate::config::Platform;

#[derive(Debug, Clone, PartialEq)]
pub enum KeyCheck {
    Empty,
    Ok,
    /// Unusual format: may still work, but probably the wrong value.
    Warning(String),
    /// Certainly wrong: going live is blocked.
    Invalid(String),
}

pub fn check(raw: &str, platform: Platform) -> KeyCheck {
    let key = raw.trim();
    if key.is_empty() {
        return KeyCheck::Empty;
    }
    if key.contains("://") {
        return KeyCheck::Invalid("URL が入っています。ここにはサーバーURLではなくストリームキーを貼り付けてください".into());
    }
    if key.chars().any(char::is_whitespace) {
        return KeyCheck::Invalid("キーの途中に空白や改行が含まれています。コピーし直してください".into());
    }
    let len = key.chars().count();
    if len < 12 {
        return KeyCheck::Invalid(format!(
            "キーが短すぎます（{len}文字）。キーの名前（例: demo）ではなく、コピーボタンで取れるキー本体を貼り付けてください"
        ));
    }
    match platform {
        Platform::Youtube if !youtube_format(key) => KeyCheck::Warning(
            "YouTube のキーは通常 xxxx-xxxx-xxxx-xxxx-xxxx の形です。YouTube Studio のコピーボタンで取得したか確認してください".into(),
        ),
        Platform::Twitch if !key.starts_with("live_") => KeyCheck::Warning(
            "Twitch のキーは通常 live_ で始まります。プライマリストリームキーをコピーしたか確認してください".into(),
        ),
        Platform::Kick if !key.starts_with("sk_") => KeyCheck::Warning(
            "Kick のキーは通常 sk_ で始まります。ダッシュボードのストリームキーをコピーしたか確認してください".into(),
        ),
        _ => KeyCheck::Ok,
    }
}

/// Checks the URL and key of a custom destination. Any key format is accepted, but a URL in
/// the key field or whitespace is certainly a mistake.
pub fn check_custom(server: &str, key: &str) -> KeyCheck {
    let server = server.trim();
    let lower = server.to_ascii_lowercase();
    if server.is_empty() {
        return KeyCheck::Invalid("サーバーURLが未設定です".into());
    }
    if !["rtmp://", "rtmps://", "srt://"].iter().any(|p| lower.starts_with(p)) {
        return KeyCheck::Invalid("サーバーURLは rtmp://、rtmps://、srt:// のいずれかで始めてください".into());
    }
    if server.chars().any(char::is_whitespace) {
        return KeyCheck::Invalid("サーバーURLに空白が含まれています".into());
    }
    let key = key.trim();
    if key.contains("://") {
        return KeyCheck::Invalid("キーの欄に URL が入っています。サーバーURLの欄に入れてください".into());
    }
    if key.chars().any(char::is_whitespace) {
        return KeyCheck::Invalid("キーの途中に空白や改行が含まれています。コピーし直してください".into());
    }
    if lower.starts_with("srt://") {
        if !key.is_empty() {
            return KeyCheck::Warning("SRT ではキーは使われません。streamid などは URL に含めてください".into());
        }
        return KeyCheck::Ok;
    }
    if key.is_empty() {
        return KeyCheck::Warning("キーが空です。URL にキーまで含めた場合はこのままで構いません".into());
    }
    KeyCheck::Ok
}

/// `^[A-Za-z0-9]{4}(-[A-Za-z0-9]{4}){3,4}$`
fn youtube_format(key: &str) -> bool {
    let groups: Vec<&str> = key.split('-').collect();
    (4..=5).contains(&groups.len())
        && groups.iter().all(|g| g.len() == 4 && g.bytes().all(|b| b.is_ascii_alphanumeric()))
}

/// A destination of the current session.
#[derive(Debug, Clone)]
pub struct Target {
    pub label: String,
    pub server: String,
}

/// Reads ffmpeg's log and explains destination failures. Remembers network
/// errors from the lines before, because ffmpeg reports a failed DNS lookup as
/// a plain "Input/output error" on the "Error opening" line.
#[derive(Debug, Clone, Default)]
pub struct Diagnostics {
    targets: Vec<Target>,
    /// (host, reason) of recent connection failures.
    network: Vec<(String, String)>,
}

impl Diagnostics {
    pub fn new(targets: Vec<Target>) -> Self {
        Self { targets, network: Vec::new() }
    }

    /// Explains one log line, or returns None if it is not a destination failure.
    pub fn feed(&mut self, line: &str) -> Option<String> {
        if let Some(host) = between(line, "Failed to resolve hostname ", ":") {
            self.remember(host, "ホスト名が見つかりません");
            return None;
        }
        if let Some(addr) = between(line, "Connection to tcp://", " failed") {
            let host = addr.split(['?', ':']).next().unwrap_or(addr);
            let reason = line.rsplit(": ").next().unwrap_or("").trim().to_string();
            self.remember(host, &reason);
            return None;
        }
        let at = line.find("Error opening ")?;
        let mut rest = &line[at + "Error opening ".len()..];
        // ffmpeg 7+ says "Error opening output <url>: <reason>", then repeats it without the
        // reason as "Error opening output file <url>.", which adds nothing.
        if rest.starts_with("output file ") {
            return None;
        }
        if let Some(r) = rest.strip_prefix("output ") {
            rest = r;
        }
        let target = self.targets.iter().find(|t| !t.server.is_empty() && rest.starts_with(&t.server))?;
        let name = &target.label;
        let lower = line.to_lowercase();
        let mut reason = rest.rsplit(':').next().unwrap_or("").trim().to_string();

        let network = self.network.iter().find(|(h, _)| *h == host_of(&target.server)).map(|(_, r)| r.clone());
        if let Some(r) = network {
            if !r.is_empty() {
                reason = r;
            }
            return Some(format!("{name} のサーバーに接続できませんでした（{reason}）。サーバーURLとネットワークを確認してください。"));
        }
        if lower.contains("input/output error") || lower.contains("end of file") {
            return Some(format!(
                "{name} がストリームキーを受け付けませんでした。\n\
                 ・キーの名前（例: demo）ではなく、コピーボタンで取得したキー本体を貼り付けたか\n\
                 ・キーを再生成していないか（古いキーは使えません）\n\
                 を確認してください（設定 → 配信先）。"
            ));
        }
        if ["connection refused", "timed out", "unreachable", "resolve", "host"].iter().any(|w| lower.contains(w)) {
            return Some(format!("{name} のサーバーに接続できませんでした（{reason}）。サーバーURLとネットワークを確認してください。"));
        }
        if ["tls", "ssl", "certificate"].iter().any(|w| lower.contains(w)) {
            return Some(format!("{name} との暗号化接続に失敗しました（{reason}）。サーバーURL（rtmps://…）を確認してください。"));
        }
        Some(format!("{name} への送信を開始できませんでした（{reason}）。サーバーURLとストリームキーを確認してください。"))
    }

    fn remember(&mut self, host: &str, reason: &str) {
        self.network.retain(|(h, _)| h != host);
        self.network.push((host.to_string(), reason.to_string()));
        if self.network.len() > 8 {
            self.network.remove(0);
        }
    }

    /// Why a destination that was live stopped, from its last log lines.
    pub fn explain_drop(&self, label: &str, tail: &str) -> String {
        let reason = tail
            .lines()
            .rev()
            .map(|l| l.rsplit("] ").next().unwrap_or(l).trim())
            .find(|l| !l.is_empty() && !l.starts_with("frame=") && !l.starts_with("size="))
            .unwrap_or("接続が閉じられました");
        format!("{label} との接続が切れました（{reason}）")
    }

    /// Explains every destination failure in `lines` (read afresh), without duplicates.
    pub fn explain_all<'a>(&self, lines: impl IntoIterator<Item = &'a str>) -> Vec<String> {
        let mut d = Diagnostics::new(self.targets.clone());
        let mut out: Vec<String> = Vec::new();
        for m in lines.into_iter().filter_map(|l| d.feed(l)) {
            if !out.contains(&m) {
                out.push(m);
            }
        }
        out
    }
}

fn between<'a>(s: &'a str, start: &str, end: &str) -> Option<&'a str> {
    let rest = &s[s.find(start)? + start.len()..];
    Some(&rest[..rest.find(end)?])
}

/// `rtmps://live.example.com:443/app` → `live.example.com`
fn host_of(server: &str) -> &str {
    let rest = server.split_once("://").map_or(server, |(_, r)| r);
    rest.split(['/', ':']).next().unwrap_or(rest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn key_formats() {
        assert_eq!(check("  ", Platform::Youtube), KeyCheck::Empty);
        assert!(matches!(check("demo", Platform::Youtube), KeyCheck::Invalid(_)));
        assert!(matches!(check("rtmp://a.rtmp.youtube.com/live2", Platform::Youtube), KeyCheck::Invalid(_)));
        assert!(matches!(check("abcd-efgh ijkl-mnop", Platform::Youtube), KeyCheck::Invalid(_)));
        assert_eq!(check("ab12-cd34-ef56-gh78-ij90", Platform::Youtube), KeyCheck::Ok);
        assert_eq!(check("ab12-cd34-ef56-gh78", Platform::Youtube), KeyCheck::Ok);
        assert!(matches!(check("ab12cd34ef56gh78", Platform::Youtube), KeyCheck::Warning(_)));
        assert_eq!(check("live_123456_abcdef", Platform::Twitch), KeyCheck::Ok);
        assert!(matches!(check("123456_abcdefgh", Platform::Twitch), KeyCheck::Warning(_)));
        assert_eq!(check("sk_us-west-2_abcdef", Platform::Kick), KeyCheck::Ok);
        assert!(matches!(check("us-west-2_abcdefgh", Platform::Kick), KeyCheck::Warning(_)));
    }

    #[test]
    fn custom_destinations() {
        assert!(matches!(check_custom("", "k"), KeyCheck::Invalid(_)));
        assert!(matches!(check_custom("http://x", "k"), KeyCheck::Invalid(_)));
        assert_eq!(check_custom("rtmp://x/app", "short"), KeyCheck::Ok);
        assert!(matches!(check_custom("rtmp://x/app", "rtmp://x"), KeyCheck::Invalid(_)));
        assert!(matches!(check_custom("rtmp://x/app", ""), KeyCheck::Warning(_)));
        assert_eq!(check_custom("srt://x:9000?streamid=a", ""), KeyCheck::Ok);
    }

    #[test]
    fn explains_ffmpeg_errors() {
        // Lines as ffmpeg 9 prints them with `-f tee -use_fifo 1` (keys already masked).
        let targets = vec![
            Target { label: "YouTube".into(), server: "rtmp://a.rtmp.youtube.com/live2".into() },
            Target { label: "Twitch".into(), server: "rtmp://127.0.0.1:1/app".into() },
            Target { label: "Kick".into(), server: "rtmps://nonexistent.invalid/app".into() },
        ];
        let mut d = Diagnostics::new(targets);
        let rejected = "[fifo @ 0x1] Error opening rtmp://a.rtmp.youtube.com/live2/•••• : Input/output error";
        assert!(d.feed(rejected).unwrap().starts_with("YouTube がストリームキーを受け付けませんでした"));

        assert_eq!(d.feed("[tcp @ 0x2] Connection to tcp://127.0.0.1:1?tcp_nodelay=0 failed: Connection refused"), None);
        let m = d.feed("[fifo @ 0x2] Error opening rtmp://127.0.0.1:1/app/••••: Connection refused").unwrap();
        assert!(m.starts_with("Twitch のサーバーに接続できませんでした（Connection refused）"), "{m}");

        let dns = [
            "[tcp @ 0x3] Failed to resolve hostname nonexistent.invalid: nodename nor servname provided, or not known",
            "[fifo @ 0x3] Error opening rtmps://nonexistent.invalid/app/••••: Input/output error",
        ];
        let all = d.explain_all(dns);
        assert_eq!(all.len(), 1);
        assert!(all[0].starts_with("Kick のサーバーに接続できませんでした（ホスト名が見つかりません）"), "{}", all[0]);

        // ffmpeg 9 with one process per destination.
        let mut d9 = Diagnostics::new(vec![Target { label: "Twitch".into(), server: "rtmp://127.0.0.1:1/app".into() }]);
        assert_eq!(d9.feed("[tcp @ 0x1] Connection to tcp://127.0.0.1:1?tcp_nodelay=0 failed: Connection refused"), None);
        let m = d9.feed("[out#0/flv @ 0x2] Error opening output rtmp://127.0.0.1:1/app/••••: Connection refused").unwrap();
        assert!(m.starts_with("Twitch のサーバーに接続できませんでした（Connection refused）"), "{m}");
        assert_eq!(d9.explain_all(["Error opening output file rtmp://127.0.0.1:1/app/••••."]).len(), 0);

        assert_eq!(d.feed("frame=1 fps=30"), None);
        assert_eq!(d.feed("[fifo @ 0x4] Error opening /tmp/x.mkv: Permission denied"), None);
        assert_eq!(d.explain_all([rejected, rejected]).len(), 1);
    }
}
