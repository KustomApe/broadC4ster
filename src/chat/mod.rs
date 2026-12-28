//! Chat from YouTube, Twitch and Kick merged into one list.
//! Each platform runs as a task on a shared tokio runtime and reports through a channel.

pub mod filter;
pub mod oauth;
mod kick;
mod twitch;
pub mod youtube;

use crate::config::{AlertKind, ChatConfig, ChatFilterConfig, Platform, Rgba};
use std::collections::VecDeque;
use std::sync::mpsc;
use std::time::{Duration, Instant};

#[derive(Clone, Debug, PartialEq)]
pub struct ChatMessage {
    pub id: String,
    pub platform: Platform,
    pub author: String,
    pub author_color: Option<Rgba>,
    pub text: String,
    pub received_at: Instant,
    pub received_wall: chrono::DateTime<chrono::Local>,
    pub is_moderator: bool,
    pub is_owner: bool,
    pub is_member: bool,
    /// Super Chat / Bits / Kick gift etc. Rendered as a highlighted label.
    pub highlight: Option<String>,
    /// Shown as an alert on the stream.
    pub alert: Option<AlertKind>,
}

impl ChatMessage {
    pub fn new(id: Option<String>, platform: Platform, author: String, author_color: Option<Rgba>, text: String) -> Self {
        ChatMessage {
            id: id.unwrap_or_else(|| uuid::Uuid::new_v4().to_string()),
            platform,
            author,
            author_color,
            text,
            received_at: Instant::now(),
            received_wall: chrono::Local::now(),
            is_moderator: false,
            is_owner: false,
            is_member: false,
            highlight: None,
            alert: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum ConnState {
    Disconnected,
    Connecting,
    Connected,
    Error(String),
}

impl ConnState {
    pub fn label(&self) -> String {
        match self {
            ConnState::Disconnected => "未接続".into(),
            ConnState::Connecting => "接続中…".into(),
            ConnState::Connected => "接続済み".into(),
            ConnState::Error(m) => format!("エラー: {m}"),
        }
    }
}

pub enum ChatEvent {
    Message(ChatMessage),
    State(Platform, ConnState),
    /// A notice from a client, such as YouTube falling back to polling.
    Info(Platform, String),
    /// The YouTube live chat being read (comments are posted to it).
    YouTubeChatId(Option<String>),
    /// Sign-in progress or result.
    Account(Platform, AccountEvent),
    /// A posted comment went through (Ok) or failed.
    Sent(Platform, Result<(), String>),
}

pub enum AccountEvent {
    /// Twitch device sign-in: the code to enter on the page that opened.
    Code { user_code: String, uri: String },
    Waiting,
    SignedIn(oauth::Token),
    Failed(String),
}

/// Sign-in state of one platform, for the UI.
#[derive(Clone, Default, Debug)]
pub struct Account {
    pub token: Option<oauth::Token>,
    /// Waiting for the browser; with the Twitch code to type when there is one.
    pub pending: Option<String>,
    pub error: Option<String>,
}

/// Handed to each client task: sends events and wakes the UI.
#[derive(Clone)]
pub struct Reporter {
    platform: Platform,
    tx: mpsc::Sender<ChatEvent>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
}

impl Reporter {
    pub fn message(&self, m: ChatMessage) {
        let _ = self.tx.send(ChatEvent::Message(m));
        (self.wake)();
    }
    pub fn state(&self, s: ConnState) {
        let _ = self.tx.send(ChatEvent::State(self.platform, s));
        (self.wake)();
    }
    pub fn info(&self, s: String) {
        let _ = self.tx.send(ChatEvent::Info(self.platform, s));
        (self.wake)();
    }
    pub fn chat_id(&self, id: Option<String>) {
        let _ = self.tx.send(ChatEvent::YouTubeChatId(id));
    }
}

pub struct ChatHub {
    pub messages: VecDeque<ChatMessage>,
    pub states: [ConnState; 3],
    pub spotlight: Option<(ChatMessage, Instant)>,
    runtime: tokio::runtime::Runtime,
    tasks: Vec<tokio::task::JoinHandle<()>>,
    tx: mpsc::Sender<ChatEvent>,
    rx: mpsc::Receiver<ChatEvent>,
    wake: std::sync::Arc<dyn Fn() + Send + Sync>,
    /// Bumped whenever messages change (the stream overlay follows it).
    pub revision: u64,
    /// Last fetch-mode notice from the YouTube client.
    pub youtube_info: Option<String>,
    /// YouTube Data API units used today (Pacific Time day), refreshed every few seconds.
    pub youtube_units_today: i64,
    units_checked: Option<Instant>,
    pub filter: filter::ChatFilter,
    /// Messages that raise an alert, waiting their turn.
    alerts: VecDeque<ChatMessage>,
    pub accounts: [Account; 3],
    youtube_chat_id: Option<String>,
    login_tasks: [Option<tokio::task::JoinHandle<()>>; 3],
    /// Last posting results, newest last.
    pub send_errors: Vec<(Platform, String)>,
    pub sending: usize,
}

const MAX_MESSAGES: usize = 500;

fn index(p: Platform) -> usize {
    Platform::ALL.iter().position(|q| *q == p).unwrap_or(0)
}

impl ChatHub {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Self {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("chat")
            .build()
            .expect("tokio runtime");
        let (tx, rx) = mpsc::channel();
        ChatHub {
            messages: VecDeque::new(),
            states: [ConnState::Disconnected, ConnState::Disconnected, ConnState::Disconnected],
            spotlight: None,
            runtime,
            tasks: Vec::new(),
            tx,
            rx,
            wake: std::sync::Arc::new(wake),
            revision: 0,
            youtube_info: None,
            youtube_units_today: youtube::quota::units_today(),
            units_checked: None,
            filter: filter::ChatFilter::default(),
            alerts: VecDeque::new(),
            accounts: Platform::ALL.map(|p| Account { token: oauth::load(p), ..Default::default() }),
            youtube_chat_id: None,
            login_tasks: [None, None, None],
            send_errors: Vec::new(),
            sending: 0,
        }
    }

    pub fn account(&self, p: Platform) -> &Account {
        &self.accounts[index(p)]
    }

    /// Starts signing in to `p` (opens the browser).
    pub fn sign_in(&mut self, p: Platform, config: &ChatConfig, clients: oauth::Clients) {
        let i = index(p);
        if let Some(t) = self.login_tasks[i].take() {
            t.abort();
        }
        self.accounts[i].error = None;
        self.accounts[i].pending = Some("ブラウザでログインしてください…".into());
        let (tx, wake) = (self.tx.clone(), self.wake.clone());
        let port = config.kick_redirect_port;
        let send = move |e: AccountEvent| {
            let _ = tx.send(ChatEvent::Account(p, e));
            wake();
        };
        self.login_tasks[i] = Some(self.runtime.spawn(async move {
            let result = match p {
                Platform::Twitch => match oauth::twitch_device_start(&clients.twitch_id).await {
                    Ok(d) => {
                        send(AccountEvent::Code { user_code: d.user_code.clone(), uri: d.verification_uri.clone() });
                        oauth::twitch_device_finish(&clients.twitch_id, &d).await
                    }
                    Err(e) => Err(e),
                },
                Platform::Youtube => {
                    send(AccountEvent::Waiting);
                    oauth::youtube_login(&clients.youtube_id, &clients.youtube_secret).await
                }
                Platform::Kick => {
                    send(AccountEvent::Waiting);
                    oauth::kick_login(&clients.kick_id, &clients.kick_secret, port).await
                }
            };
            send(match result {
                Ok(t) => AccountEvent::SignedIn(t),
                Err(e) => AccountEvent::Failed(e),
            });
        }));
    }

    pub fn cancel_sign_in(&mut self, p: Platform) {
        let i = index(p);
        if let Some(t) = self.login_tasks[i].take() {
            t.abort();
        }
        self.accounts[i].pending = None;
    }

    pub fn sign_out(&mut self, p: Platform) {
        self.cancel_sign_in(p);
        let i = index(p);
        self.accounts[i].token = None;
        self.accounts[i].error = None;
        oauth::store(p, None);
    }

    /// Platforms a comment can be posted to now.
    pub fn can_post(&self, p: Platform) -> bool {
        self.account(p).token.is_some()
    }

    /// Posts `text` to each platform in `to`.
    pub fn post(&mut self, to: &[Platform], text: &str, config: &ChatConfig, clients: &oauth::Clients) {
        let text = text.trim().to_string();
        if text.is_empty() {
            return;
        }
        self.send_errors.clear();
        let target = oauth::Target {
            twitch_channel: config.twitch_channel.clone(),
            kick_channel: config.kick_channel.clone(),
            youtube_chat_id: self.youtube_chat_id.clone(),
        };
        for &p in to {
            let Some(token) = self.account(p).token.clone() else { continue };
            let (tx, wake, clients, target, text) = (self.tx.clone(), self.wake.clone(), clients.clone(), target.clone(), text.clone());
            self.sending += 1;
            self.runtime.spawn(async move {
                let result = match oauth::fresh(p, &token, &clients).await {
                    Ok(t) => {
                        if t != token {
                            let _ = tx.send(ChatEvent::Account(p, AccountEvent::SignedIn(t.clone())));
                        }
                        oauth::post(p, &t, &clients, &target, &text).await
                    }
                    Err(e) => Err(e),
                };
                let _ = tx.send(ChatEvent::Sent(p, result));
                wake();
            });
        }
    }

    pub fn state(&self, p: Platform) -> &ConnState {
        &self.states[index(p)]
    }

    pub fn is_any_connected(&self) -> bool {
        !self.tasks.is_empty()
    }

    fn reporter(&self, platform: Platform) -> Reporter {
        Reporter { platform, tx: self.tx.clone(), wake: self.wake.clone() }
    }

    pub fn connect(&mut self, config: &ChatConfig, youtube_api_key: &str) {
        self.disconnect_all();
        if !config.youtube_video.trim().is_empty() {
            let r = self.reporter(Platform::Youtube);
            let (key, video, min) = (youtube_api_key.to_string(), config.youtube_video.clone(), config.youtube_min_poll_seconds);
            self.youtube_info = None;
            self.tasks.push(self.runtime.spawn(youtube::run(key, video, min, config.youtube_mode, r)));
        }
        if !config.twitch_channel.trim().is_empty() {
            let r = self.reporter(Platform::Twitch);
            self.tasks.push(self.runtime.spawn(twitch::run(config.twitch_channel.clone(), r)));
        }
        if !config.kick_channel.trim().is_empty() || !config.kick_chatroom_id.trim().is_empty() {
            let r = self.reporter(Platform::Kick);
            let k = kick::KickParams {
                channel: config.kick_channel.clone(),
                chatroom_id: config.kick_chatroom_id.clone(),
                pusher_key: config.kick_pusher_key.clone(),
                cluster: config.kick_pusher_cluster.clone(),
            };
            self.tasks.push(self.runtime.spawn(kick::run(k, r)));
        }
    }

    pub fn disconnect_all(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
        // Drop state updates still queued from the aborted tasks.
        while let Ok(ev) = self.rx.try_recv() {
            if let ChatEvent::Message(m) = ev {
                self.append(m);
            }
        }
        self.states = [ConnState::Disconnected, ConnState::Disconnected, ConnState::Disconnected];
        self.youtube_units_today = youtube::quota::units_today();
    }

    /// Applies queued events; call once per UI frame.
    pub fn poll(&mut self) {
        while let Ok(ev) = self.rx.try_recv() {
            match ev {
                ChatEvent::Message(m) => self.append(m),
                ChatEvent::State(p, s) => {
                    if !self.tasks.is_empty() {
                        self.states[index(p)] = s;
                    }
                }
                ChatEvent::Info(Platform::Youtube, s) => self.youtube_info = Some(s),
                ChatEvent::Info(..) => {}
                ChatEvent::YouTubeChatId(id) => self.youtube_chat_id = id,
                ChatEvent::Account(p, e) => {
                    let a = &mut self.accounts[index(p)];
                    match e {
                        AccountEvent::Code { user_code, uri } => {
                            a.pending = Some(format!("開いたページ（{uri}）でコード {user_code} を入力してください"));
                        }
                        AccountEvent::Waiting => a.pending = Some("ブラウザでログインしてください…".into()),
                        AccountEvent::SignedIn(t) => {
                            oauth::store(p, Some(&t));
                            a.token = Some(t);
                            a.pending = None;
                            a.error = None;
                        }
                        AccountEvent::Failed(err) => {
                            a.pending = None;
                            a.error = Some(err);
                        }
                    }
                }
                ChatEvent::Sent(p, r) => {
                    self.sending = self.sending.saturating_sub(1);
                    if let Err(e) = r {
                        self.send_errors.push((p, e));
                    }
                }
            }
        }
        if !self.tasks.is_empty() && self.units_checked.is_none_or(|t| t.elapsed() >= Duration::from_secs(5)) {
            self.units_checked = Some(Instant::now());
            self.youtube_units_today = youtube::quota::units_today();
        }
        if let Some((_, until)) = &self.spotlight {
            if Instant::now() >= *until {
                self.spotlight = None;
            }
        }
    }

    pub fn append(&mut self, m: ChatMessage) {
        if m.alert.is_some() {
            self.alerts.push_back(m.clone());
            while self.alerts.len() > 50 {
                self.alerts.pop_front();
            }
        }
        self.messages.push_back(m);
        while self.messages.len() > MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.revision += 1;
    }

    /// The next alert to show, skipping kinds that are turned off and filtered comments.
    pub fn pop_alert(&mut self, c: &crate::config::AlertsConfig) -> Option<(ChatMessage, AlertKind)> {
        while let Some(m) = self.alerts.pop_front() {
            let Some(kind) = m.alert else { continue };
            if c.enabled && c.kind(kind).enabled && !self.filter.is_blocked_user(&m) && self.filter.on_stream(&m) {
                return Some((m, kind));
            }
        }
        None
    }

    /// Queues a sample alert so its look and sound can be checked.
    pub fn add_test_alert(&mut self, kind: AlertKind) {
        let (author, highlight, text) = match kind {
            AlertKind::SuperChat => ("スパチャ太郎", "💴 ¥1,000", "いつも応援してます！"),
            AlertKind::Bits => ("bits_fan", "💎 500 Bits", "Cheer500 ナイス！"),
            AlertKind::Membership => ("新しいメンバー", "⭐ サブスク 3 か月", ""),
            AlertKind::Gift => ("太っ腹さん", "🎁 サブスク 5 件をギフト", ""),
            AlertKind::Raid => ("RaidCaptain", "🚀 42 人でレイド", ""),
        };
        let platform = match kind {
            AlertKind::SuperChat | AlertKind::Membership => Platform::Youtube,
            AlertKind::Bits | AlertKind::Raid => Platform::Twitch,
            AlertKind::Gift => Platform::Kick,
        };
        let mut m = ChatMessage::new(None, platform, author.into(), None, text.into());
        m.highlight = Some(highlight.into());
        m.alert = Some(kind);
        self.append(m);
    }

    /// Recompiles the filter when its settings changed.
    pub fn set_filter(&mut self, c: &ChatFilterConfig) {
        if self.filter.config() != c {
            self.filter = filter::ChatFilter::new(c);
            self.revision += 1;
        }
    }

    pub fn clear(&mut self) {
        self.messages.clear();
        self.revision += 1;
    }

    pub fn set_spotlight(&mut self, m: Option<ChatMessage>, duration: f64) {
        self.spotlight = m.map(|m| (m, Instant::now() + Duration::from_secs_f64(duration.max(0.5))));
    }

    /// Adds a sample comment so overlay layouts can be checked without being live.
    pub fn add_test_message(&mut self) {
        let samples: [(Platform, &str, &str, Option<&str>); 5] = [
            (Platform::Youtube, "山田たろう", "こんばんは！今日も配信ありがとう 🎉", None),
            (Platform::Twitch, "NightOwl_42", "camera circle looks clean 👀", Some("#1E90FF")),
            (Platform::Kick, "kick_fan", "初見です！よろしくお願いします", Some("#53FC18")),
            (Platform::Youtube, "スパチャ太郎", "いつも応援してます！", None),
            (Platform::Twitch, "pog_master", "PogChamp PogChamp", Some("#FF4500")),
        ];
        let i = (std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap_or_default().subsec_nanos()
            as usize)
            % samples.len();
        let s = samples[i];
        let mut m = ChatMessage::new(None, s.0, s.1.into(), s.3.and_then(Rgba::from_hex), s.2.into());
        if s.1 == "スパチャ太郎" {
            m.highlight = Some("💴 ¥1,000".into());
        }
        self.append(m);
    }
}

impl Drop for ChatHub {
    fn drop(&mut self) {
        for t in self.tasks.drain(..) {
            t.abort();
        }
    }
}
