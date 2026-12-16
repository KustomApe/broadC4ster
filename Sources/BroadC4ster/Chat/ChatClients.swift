import Foundation

typealias MessageHandler = @Sendable (ChatMessage) -> Void
typealias StateHandler = @Sendable (ConnectionState) -> Void

protocol ChatClient: AnyObject {
    func connect()
    func disconnect()
}

// MARK: - Twitch (anonymous IRC over WebSocket, no auth needed to read)

final class TwitchChatClient: ChatClient, @unchecked Sendable {
    private let channel: String
    private let onMessage: MessageHandler
    private let onState: StateHandler
    private var task: URLSessionWebSocketTask?
    private var running = false
    private var generation = 0

    init(channel: String, onMessage: @escaping MessageHandler, onState: @escaping StateHandler) {
        self.channel = channel.lowercased().trimmingCharacters(in: .whitespaces)
            .replacingOccurrences(of: "https://www.twitch.tv/", with: "")
            .replacingOccurrences(of: "https://twitch.tv/", with: "")
            .replacingOccurrences(of: "#", with: "")
        self.onMessage = onMessage
        self.onState = onState
    }

    func connect() {
        running = true
        open()
    }

    func disconnect() {
        running = false
        generation += 1
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
        onState(.disconnected)
    }

    private func open() {
        guard running else { return }
        generation += 1
        let gen = generation
        onState(.connecting)
        let t = URLSession.shared.webSocketTask(with: URL(string: "wss://irc-ws.chat.twitch.tv:443")!)
        task = t
        t.resume()
        send("CAP REQ :twitch.tv/tags twitch.tv/commands")
        send("PASS SCHMOOPIIE")
        send("NICK justinfan\(Int.random(in: 10000...99999))")
        send("JOIN #\(channel)")
        receive(t, gen: gen)
    }

    private func send(_ line: String) {
        task?.send(.string(line)) { _ in }
    }

    private func receive(_ t: URLSessionWebSocketTask, gen: Int) {
        t.receive { [weak self] result in
            guard let self, gen == self.generation else { return }
            switch result {
            case .success(.string(let text)):
                self.handle(text)
                self.receive(t, gen: gen)
            case .success:
                self.receive(t, gen: gen)
            case .failure(let error):
                guard self.running else { return }
                self.onState(.error(error.localizedDescription))
                DispatchQueue.global().asyncAfter(deadline: .now() + 3) { [weak self] in
                    guard let self, gen == self.generation else { return }
                    self.open()
                }
            }
        }
    }

    private func handle(_ text: String) {
        for line in text.components(separatedBy: "\r\n") where !line.isEmpty {
            if line.hasPrefix("PING") {
                send("PONG :tmi.twitch.tv")
                continue
            }
            if let msg = Self.parse(line) {
                onMessage(msg)
            } else if line.contains(" ROOMSTATE ") || line.contains(" 366 ") {
                onState(.connected)
            } else if line.contains(" RECONNECT") {
                task?.cancel(with: .goingAway, reason: nil)
            }
        }
    }

    static func unescapeTag(_ s: String) -> String {
        s.replacingOccurrences(of: "\\s", with: " ")
            .replacingOccurrences(of: "\\:", with: ";")
            .replacingOccurrences(of: "\\\\", with: "\\")
    }

    static func parse(_ line: String) -> ChatMessage? {
        var rest = Substring(line)
        var tags: [String: String] = [:]
        if rest.hasPrefix("@"), let sp = rest.firstIndex(of: " ") {
            for pair in rest[rest.index(after: rest.startIndex)..<sp].split(separator: ";") {
                let kv = pair.split(separator: "=", maxSplits: 1, omittingEmptySubsequences: false)
                tags[String(kv[0])] = kv.count > 1 ? unescapeTag(String(kv[1])) : ""
            }
            rest = rest[rest.index(after: sp)...]
        }
        var prefix = Substring("")
        if rest.hasPrefix(":"), let sp = rest.firstIndex(of: " ") {
            prefix = rest[rest.index(after: rest.startIndex)..<sp]
            rest = rest[rest.index(after: sp)...]
        }
        let isPriv = rest.hasPrefix("PRIVMSG ")
        let isNotice = rest.hasPrefix("USERNOTICE ")
        guard isPriv || isNotice else { return nil }

        var text = ""
        if let r = rest.range(of: " :") { text = String(rest[r.upperBound...]) }
        if text.hasPrefix("\u{1}ACTION ") {
            text = String(text.dropFirst(8)).trimmingCharacters(in: CharacterSet(charactersIn: "\u{1}"))
        }
        let nick = prefix.split(separator: "!").first.map(String.init) ?? "?"
        let display = (tags["display-name"].flatMap { $0.isEmpty ? nil : $0 }) ?? nick
        let badges = tags["badges"] ?? ""

        var highlight: String?
        if let bits = tags["bits"], !bits.isEmpty { highlight = "💎 \(bits) Bits" }
        if isNotice {
            let sys = tags["system-msg"] ?? "通知"
            highlight = "★"
            text = text.isEmpty ? sys : "\(sys) — \(text)"
        }

        var m = ChatMessage(
            id: tags["id"] ?? UUID().uuidString, platform: .twitch, author: display,
            authorColor: tags["color"].flatMap { RGBAColor(hex: $0) }, text: text, receivedAt: Date())
        m.isModerator = tags["mod"] == "1"
        m.isOwner = badges.contains("broadcaster/")
        m.isMember = tags["subscriber"] == "1"
        m.highlight = highlight
        return m
    }
}

// MARK: - Kick (Pusher WebSocket)

final class KickChatClient: ChatClient, @unchecked Sendable {
    private let channel: String
    private let manualRoomID: String
    private let pusherKey: String
    private let cluster: String
    private let onMessage: MessageHandler
    private let onState: StateHandler
    private var task: URLSessionWebSocketTask?
    private var loop: Task<Void, Never>?
    private var roomID: String?
    private var keyIndex = 0
    /// Kick rotates its Pusher key without notice; fall back through known keys on error 4001.
    private static let knownKeys = ["34bf7a0ff419a2a775b9", "32cbd69e4b950bf97679", "eb1d5f283081a78b932c"]
    private var candidateKeys: [String] {
        var keys = [pusherKey]
        for k in Self.knownKeys where !keys.contains(k) { keys.append(k) }
        return keys.filter { !$0.isEmpty }
    }

    init(channel: String, chatroomID: String, pusherKey: String, cluster: String,
         onMessage: @escaping MessageHandler, onState: @escaping StateHandler) {
        self.channel = channel.trimmingCharacters(in: .whitespaces).lowercased()
            .replacingOccurrences(of: "https://kick.com/", with: "")
        self.manualRoomID = chatroomID.trimmingCharacters(in: .whitespaces)
        self.pusherKey = pusherKey.trimmingCharacters(in: .whitespaces)
        self.cluster = cluster.trimmingCharacters(in: .whitespaces)
        self.onMessage = onMessage
        self.onState = onState
    }

    func connect() {
        loop?.cancel()
        loop = Task { [weak self] in await self?.run() }
    }

    func disconnect() {
        loop?.cancel()
        loop = nil
        task?.cancel(with: .goingAway, reason: nil)
        task = nil
        onState(.disconnected)
    }

    private func resolveRoomID() async throws -> String {
        if !manualRoomID.isEmpty { return manualRoomID }
        guard !channel.isEmpty else { throw URLError(.badURL) }
        var req = URLRequest(url: URL(string: "https://kick.com/api/v2/channels/\(channel)")!)
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        req.setValue("Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/605.1.15 (KHTML, like Gecko) Version/17.0 Safari/605.1.15",
                     forHTTPHeaderField: "User-Agent")
        let (data, _) = try await URLSession.shared.data(for: req)
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              let room = json["chatroom"] as? [String: Any], let id = room["id"] else {
            throw NSError(domain: "Kick", code: 1, userInfo: [NSLocalizedDescriptionKey:
                "チャットルームIDを自動取得できません。設定で「チャットルームID」を手動入力してください"])
        }
        return "\(id)"
    }

    private func run() async {
        while !Task.isCancelled {
            onState(.connecting)
            do {
                let room = try await resolveRoomID()
                roomID = room
                let key = candidateKeys[keyIndex % candidateKeys.count]
                let url = URL(string: "wss://ws-\(cluster).pusher.com/app/\(key)?protocol=7&client=js&version=8.4.0&flash=false")!
                let t = URLSession.shared.webSocketTask(with: url)
                task = t
                t.resume()
                while !Task.isCancelled {
                    let msg = try await t.receive()
                    if case .string(let s) = msg { handle(s, room: room) }
                }
            } catch is CancellationError {
                return
            } catch {
                if Task.isCancelled { return }
                onState(.error(error.localizedDescription))
                try? await Task.sleep(nanoseconds: 5_000_000_000)
            }
        }
    }

    private func send(_ obj: [String: Any]) {
        guard let d = try? JSONSerialization.data(withJSONObject: obj), let s = String(data: d, encoding: .utf8) else { return }
        task?.send(.string(s)) { _ in }
    }

    private func handle(_ text: String, room: String) {
        guard let json = try? JSONSerialization.jsonObject(with: Data(text.utf8)) as? [String: Any],
              let event = json["event"] as? String else { return }
        switch event {
        case "pusher:connection_established":
            send(["event": "pusher:subscribe", "data": ["auth": "", "channel": "chatrooms.\(room).v2"]])
        case "pusher_internal:subscription_succeeded":
            onState(.connected)
        case "pusher:ping":
            send(["event": "pusher:pong", "data": [:] as [String: Any]])
        case "pusher:error":
            let d = json["data"] as? [String: Any]
            if (d?["code"] as? Int) == 4001 {
                keyIndex += 1   // key rejected: the reconnect loop tries the next known key
                onState(.error("Pusher キーが拒否されました。別のキーで再接続します（設定 → チャット → Pusher 接続設定）"))
            } else {
                onState(.error(d?["message"] as? String ?? "pusher error"))
            }
        case "App\\Events\\ChatMessageEvent":
            guard let dataStr = json["data"] as? String,
                  let data = try? JSONSerialization.jsonObject(with: Data(dataStr.utf8)) as? [String: Any],
                  let m = Self.message(from: data) else { return }
            onMessage(m)
        default:
            break
        }
    }

    static func message(from d: [String: Any]) -> ChatMessage? {
        guard let sender = d["sender"] as? [String: Any] else { return nil }
        var content = d["content"] as? String ?? ""
        // Emotes arrive as [emote:12345:name] – show the name.
        content = content.replacingOccurrences(of: #"\[emote:\d+:([^\]]+)\]"#, with: "$1", options: .regularExpression)
        let identity = sender["identity"] as? [String: Any]
        let badges = (identity?["badges"] as? [[String: Any]])?.compactMap { $0["type"] as? String } ?? []
        var m = ChatMessage(
            id: d["id"] as? String ?? UUID().uuidString, platform: .kick,
            author: sender["username"] as? String ?? "?",
            authorColor: (identity?["color"] as? String).flatMap { RGBAColor(hex: $0) },
            text: content, receivedAt: Date())
        m.isModerator = badges.contains("moderator")
        m.isOwner = badges.contains("broadcaster")
        m.isMember = badges.contains("subscriber")
        return m
    }
}
