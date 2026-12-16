import Foundation

@MainActor
final class ChatHub: ObservableObject {
    @Published private(set) var messages: [ChatMessage] = []
    @Published private(set) var states: [Platform: ConnectionState] = [:]
    @Published private(set) var spotlight: ChatMessage?
    /// YouTube Data API units used today (Pacific Time day) and the last fetch-mode notice.
    @Published private(set) var youtubeUnitsToday = YouTubeQuotaMeter.unitsToday
    @Published private(set) var youtubeInfo: String?
    private var quotaTimer: Timer?

    /// Called whenever messages or the spotlight change (feeds the stream overlay).
    var onMessagesChanged: (([ChatMessage]) -> Void)?
    var onSpotlightChanged: ((ChatMessage?) -> Void)?

    private var clients: [Platform: ChatClient] = [:]
    private var spotlightClear: DispatchWorkItem?
    private let maxMessages = 500

    var isAnyConnected: Bool { !clients.isEmpty }

    func connect(config: ChatConfig, youtubeAPIKey: String) {
        disconnectAll()
        let onMessage: MessageHandler = { [weak self] m in
            Task { @MainActor in self?.append(m) }
        }
        func onState(_ p: Platform) -> StateHandler {
            { [weak self] s in Task { @MainActor in self?.states[p] = s } }
        }
        if !config.youtubeVideo.isEmpty {
            youtubeInfo = nil
            clients[.youtube] = YouTubeChatClient(
                apiKey: youtubeAPIKey, video: config.youtubeVideo,
                minInterval: config.youtubeMinPollSeconds, mode: config.youtubeMode,
                onMessage: onMessage, onState: onState(.youtube),
                onInfo: { [weak self] info in Task { @MainActor in self?.youtubeInfo = info } })
            startQuotaTimer()
        }
        if !config.twitchChannel.isEmpty {
            clients[.twitch] = TwitchChatClient(channel: config.twitchChannel, onMessage: onMessage, onState: onState(.twitch))
        }
        if !config.kickChannel.isEmpty || !config.kickChatroomID.isEmpty {
            clients[.kick] = KickChatClient(channel: config.kickChannel, chatroomID: config.kickChatroomID,
                                            pusherKey: config.kickPusherKey, cluster: config.kickPusherCluster,
                                            onMessage: onMessage, onState: onState(.kick))
        }
        clients.values.forEach { $0.connect() }
    }

    private func startQuotaTimer() {
        quotaTimer?.invalidate()
        quotaTimer = Timer.scheduledTimer(withTimeInterval: 5, repeats: true) { [weak self] _ in
            Task { @MainActor in self?.youtubeUnitsToday = YouTubeQuotaMeter.unitsToday }
        }
    }

    func disconnectAll() {
        clients.values.forEach { $0.disconnect() }
        clients.removeAll()
        quotaTimer?.invalidate()
        quotaTimer = nil
        youtubeUnitsToday = YouTubeQuotaMeter.unitsToday
        for p in Platform.allCases { states[p] = .disconnected }
    }

    func append(_ m: ChatMessage) {
        messages.append(m)
        if messages.count > maxMessages { messages.removeFirst(messages.count - maxMessages) }
        onMessagesChanged?(messages)
    }

    func clear() {
        messages.removeAll()
        onMessagesChanged?(messages)
    }

    func setSpotlight(_ m: ChatMessage?, duration: Double) {
        spotlight = m
        onSpotlightChanged?(m)
        spotlightClear?.cancel()
        guard m != nil else { return }
        let work = DispatchWorkItem { [weak self] in
            guard let self else { return }
            self.spotlight = nil
        }
        spotlightClear = work
        DispatchQueue.main.asyncAfter(deadline: .now() + duration, execute: work)
    }

    /// Adds a sample comment so overlay layouts can be checked without being live.
    func addTestMessage() {
        let samples: [(Platform, String, String, String?)] = [
            (.youtube, "山田たろう", "こんばんは！今日も配信ありがとう 🎉", nil),
            (.twitch, "NightOwl_42", "camera circle looks clean 👀", "#1E90FF"),
            (.kick, "kick_fan", "初見です！よろしくお願いします", "#53FC18"),
            (.youtube, "スパチャ太郎", "いつも応援してます！", nil),
            (.twitch, "pog_master", "PogChamp PogChamp", "#FF4500"),
        ]
        let s = samples[Int.random(in: 0..<samples.count)]
        var m = ChatMessage(id: UUID().uuidString, platform: s.0, author: s.1,
                            authorColor: s.3.flatMap { RGBAColor(hex: $0) }, text: s.2, receivedAt: Date())
        if s.1 == "スパチャ太郎" { m.highlight = "💴 ¥1,000" }
        append(m)
    }
}
