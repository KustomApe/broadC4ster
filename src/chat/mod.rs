//! Chat from YouTube, Twitch and Kick merged into one list.
//! Each platform runs as a task on a shared tokio runtime and reports through a channel.

mod kick;
mod twitch;
pub mod youtube;

use crate::config::{ChatConfig, Platform, Rgba};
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
        self.messages.push_back(m);
        while self.messages.len() > MAX_MESSAGES {
            self.messages.pop_front();
        }
        self.revision += 1;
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
