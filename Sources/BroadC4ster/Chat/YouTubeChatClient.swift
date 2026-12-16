import Foundation

/// How YouTube live chat is fetched.
enum YouTubeChatMode: String, Codable, CaseIterable, Identifiable {
    /// streamList first; fall back to polling if the streaming endpoint can't be used.
    case auto
    case stream
    case poll

    var id: String { rawValue }
    var label: String {
        switch self {
        case .auto: return "自動（streamList 優先）"
        case .stream: return "streamList のみ"
        case .poll: return "ポーリング（list）"
        }
    }
}

/// Counts YouTube Data API quota units used today (the quota resets at midnight Pacific Time).
enum YouTubeQuotaMeter {
    private static let lock = NSLock()

    private static var todayKey: String {
        let f = DateFormatter()
        f.timeZone = TimeZone(identifier: "America/Los_Angeles")
        f.dateFormat = "yyyy-MM-dd"
        return "youtube.quota.\(f.string(from: Date()))"
    }

    static var unitsToday: Int {
        UserDefaults.standard.integer(forKey: todayKey)
    }

    @discardableResult
    static func add(_ units: Int) -> Int {
        lock.lock(); defer { lock.unlock() }
        let key = todayKey
        let v = UserDefaults.standard.integer(forKey: key) + units
        UserDefaults.standard.set(v, forKey: key)
        return v
    }
}

/// Extracts top-level JSON objects from a byte stream regardless of framing
/// (a streamed JSON array, newline-delimited JSON or server-sent events).
struct JSONObjectScanner {
    private var buffer: [UInt8] = []
    private var depth = 0
    private var inString = false
    private var escaped = false

    mutating func feed(_ b: UInt8) -> Data? {
        if depth == 0 {
            if b == UInt8(ascii: "{") {
                depth = 1
                buffer = [b]
            }
            return nil
        }
        buffer.append(b)
        if inString {
            if escaped { escaped = false }
            else if b == UInt8(ascii: "\\") { escaped = true }
            else if b == UInt8(ascii: "\"") { inString = false }
            return nil
        }
        switch b {
        case UInt8(ascii: "\""): inString = true
        case UInt8(ascii: "{"): depth += 1
        case UInt8(ascii: "}"):
            depth -= 1
            if depth == 0 {
                defer { buffer = [] }
                return Data(buffer)
            }
        default: break
        }
        return nil
    }
}

/// YouTube live chat via the Data API v3 with an API key.
///
/// Prefers `liveChatMessages.streamList`, a server-streaming endpoint that pushes messages
/// as they arrive. The server closes each stream after ~10 seconds; we resume with
/// `nextPageToken`. Each (re)connection costs 5 quota units, the same as one `list` poll.
final class YouTubeChatClient: ChatClient, @unchecked Sendable {
    private let apiKey: String
    private let videoInput: String
    private let minInterval: Double
    private let mode: YouTubeChatMode
    private let onMessage: MessageHandler
    private let onState: StateHandler
    private let onInfo: (@Sendable (String) -> Void)?
    private var loop: Task<Void, Never>?
    private var seen = Set<String>()
    private var seenOrder: [String] = []

    init(apiKey: String, video: String, minInterval: Double, mode: YouTubeChatMode,
         onMessage: @escaping MessageHandler, onState: @escaping StateHandler,
         onInfo: (@Sendable (String) -> Void)? = nil) {
        self.apiKey = apiKey.trimmingCharacters(in: .whitespaces)
        self.videoInput = video.trimmingCharacters(in: .whitespaces)
        self.minInterval = max(2, minInterval)
        self.mode = mode
        self.onMessage = onMessage
        self.onState = onState
        self.onInfo = onInfo
    }

    func connect() {
        loop?.cancel()
        loop = Task { [weak self] in await self?.run() }
    }

    func disconnect() {
        loop?.cancel()
        loop = nil
        onState(.disconnected)
    }

    /// Accepts a bare video ID or any watch / live / youtu.be / studio URL.
    static func extractVideoID(_ input: String) -> String? {
        let s = input.trimmingCharacters(in: .whitespaces)
        if s.range(of: "^[A-Za-z0-9_-]{11}$", options: .regularExpression) != nil { return s }
        guard let url = URL(string: s), let comps = URLComponents(url: url, resolvingAgainstBaseURL: false) else { return nil }
        if let v = comps.queryItems?.first(where: { $0.name == "v" })?.value { return v }
        let parts = url.path.split(separator: "/").map(String.init)
        if url.host?.contains("youtu.be") == true { return parts.first }
        for marker in ["live", "embed", "shorts", "video"] {
            if let i = parts.firstIndex(of: marker), i + 1 < parts.count { return parts[i + 1] }
        }
        return nil
    }

    // MARK: errors

    struct APIError: LocalizedError {
        let status: Int
        let reason: String
        let message: String
        var errorDescription: String? { Self.japanese(reason) ?? message }

        /// The chat is over or unreachable: retrying would only burn quota.
        var isTerminal: Bool {
            ["liveChatEnded", "liveChatDisabled", "liveChatNotFound", "forbidden", "quotaExceeded",
             "keyInvalid", "invalidCredentials", "chatEnded"].contains(reason)
        }

        /// The chat itself answered (as opposed to the endpoint being unusable).
        var isChatLevel: Bool {
            isTerminal || ["rateLimitExceeded", "pageTokenInvalid", "invalidPageToken"].contains(reason)
        }

        static func japanese(_ reason: String) -> String? {
            switch reason {
            case "liveChatEnded", "chatEnded": return "配信が終了しました"
            case "liveChatDisabled": return "この配信ではチャットが無効です"
            case "liveChatNotFound": return "ライブチャットが見つかりません"
            case "forbidden": return "このチャットは読み取れません（限定公開・メンバー限定など）"
            case "quotaExceeded": return "本日の API 割り当てを使い切りました（太平洋時間 0 時にリセット）"
            case "rateLimitExceeded": return "リクエストが速すぎます"
            case "keyInvalid", "invalidCredentials": return "API キーが無効です"
            default: return nil
            }
        }

        static func parse(status: Int, json: [String: Any]) -> APIError {
            let err = json["error"] as? [String: Any] ?? [:]
            let reason = ((err["errors"] as? [[String: Any]])?.first?["reason"] as? String)
                ?? ((err["details"] as? [[String: Any]])?.compactMap { $0["reason"] as? String }.first)
                ?? (err["status"] as? String) ?? ""
            let message = err["message"] as? String ?? "HTTP \(status)"
            return APIError(status: status, reason: reason, message: message)
        }
    }

    private struct ChatEnded: Error {}

    // MARK: HTTP

    private func request(_ path: String, _ params: [String: String]) -> URLRequest {
        var comps = URLComponents(string: "https://youtube.googleapis.com/youtube/v3/\(path)")!
        comps.queryItems = params.sorted { $0.key < $1.key }.map { URLQueryItem(name: $0.key, value: $0.value) }
        var req = URLRequest(url: comps.url!)
        // Header form keeps the key out of URLs (and therefore out of logs).
        req.setValue(apiKey, forHTTPHeaderField: "x-goog-api-key")
        req.setValue("application/json", forHTTPHeaderField: "Accept")
        return req
    }

    private func get(_ path: String, _ params: [String: String], units: Int) async throws -> [String: Any] {
        YouTubeQuotaMeter.add(units)
        let (data, response) = try await URLSession.shared.data(for: request(path, params))
        let json = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] ?? [:]
        let status = (response as? HTTPURLResponse)?.statusCode ?? 0
        if status != 200 { throw APIError.parse(status: status, json: json) }
        return json
    }

    // MARK: main loop

    private func run() async {
        guard !apiKey.isEmpty else { onState(.error("APIキー未設定")); return }
        guard let videoID = Self.extractVideoID(videoInput) else { onState(.error("動画ID/URLが不正です")); return }

        var useStream = mode != .poll
        while !Task.isCancelled {
            onState(.connecting)
            do {
                let chatID = try await fetchChatID(videoID)
                onState(.connected)
                if useStream {
                    do {
                        try await streamLoop(chatID: chatID)
                    } catch let e as APIError where mode == .auto && !e.isChatLevel {
                        // The streaming endpoint itself can't be used: switch to polling for this session.
                        useStream = false
                        onInfo?("streamList が使えないためポーリングに切り替えました（\(e.message)）")
                        continue
                    }
                } else {
                    try await pollLoop(chatID: chatID)
                }
            } catch is CancellationError {
                return
            } catch is ChatEnded {
                onState(.error("配信が終了しました"))
                return
            } catch let e as APIError where e.isTerminal {
                onState(.error(e.localizedDescription))
                return
            } catch {
                if Task.isCancelled { return }
                onState(.error(error.localizedDescription))
                try? await Task.sleep(nanoseconds: 15_000_000_000)
            }
        }
    }

    private func fetchChatID(_ videoID: String) async throws -> String {
        let v = try await get("videos", ["part": "liveStreamingDetails", "id": videoID], units: 1)
        let details = (v["items"] as? [[String: Any]])?.first?["liveStreamingDetails"] as? [String: Any]
        if let id = details?["activeLiveChatId"] as? String { return id }
        if details?["actualEndTime"] != nil { throw ChatEnded() }
        throw APIError(status: 404, reason: "", message: "ライブチャットが見つかりません（配信中か確認してください）")
    }

    /// Reads streamList responses; reconnects with the latest page token whenever the server closes the stream.
    private func streamLoop(chatID: String) async throws {
        var pageToken: String?
        var lastConnect = Date.distantPast
        while !Task.isCancelled {
            // Guard the quota in case the server ever closes streams immediately.
            let wait = minInterval - Date().timeIntervalSince(lastConnect)
            if wait > 0 { try await Task.sleep(nanoseconds: UInt64(wait * 1_000_000_000)) }
            lastConnect = Date()

            var params = ["liveChatId": chatID, "part": "snippet,authorDetails"]
            if let pageToken { params["pageToken"] = pageToken }
            var req = request("liveChat/messages/stream", params)
            req.timeoutInterval = 60
            YouTubeQuotaMeter.add(5)

            let (bytes, response) = try await URLSession.shared.bytes(for: req)
            let status = (response as? HTTPURLResponse)?.statusCode ?? 0
            var scanner = JSONObjectScanner()

            if status != 200 {
                var body = Data()
                for try await b in bytes {
                    body.append(b)
                    if body.count > 65_536 { break }
                }
                // Error bodies from this endpoint come wrapped in a JSON array: take the first object.
                var errScanner = JSONObjectScanner()
                let first = body.lazy.compactMap { errScanner.feed($0) }.first
                let json = first.flatMap { (try? JSONSerialization.jsonObject(with: $0)) as? [String: Any] } ?? [:]
                let e = APIError.parse(status: status, json: json)
                if e.reason == "pageTokenInvalid" || e.reason == "invalidPageToken" {
                    pageToken = nil   // start over from the latest messages
                    continue
                }
                throw e
            }

            for try await b in bytes {
                guard let objData = scanner.feed(b),
                      let obj = (try? JSONSerialization.jsonObject(with: objData)) as? [String: Any] else { continue }
                if obj["error"] != nil { throw APIError.parse(status: status, json: obj) }
                guard obj["kind"] as? String == "youtube#liveChatMessageListResponse" || obj["items"] != nil else { continue }
                try handle(response: obj)
                if let t = obj["nextPageToken"] as? String, !t.isEmpty { pageToken = t }
            }
        }
    }

    /// Fallback: periodic `liveChatMessages.list`.
    private func pollLoop(chatID: String) async throws {
        var pageToken: String?
        while !Task.isCancelled {
            var params = ["liveChatId": chatID, "part": "snippet,authorDetails", "maxResults": "200"]
            if let pageToken { params["pageToken"] = pageToken }
            let r = try await get("liveChat/messages", params, units: 5)
            try handle(response: r)
            pageToken = r["nextPageToken"] as? String
            let ms = (r["pollingIntervalMillis"] as? Double) ?? 5000
            try await Task.sleep(nanoseconds: UInt64(max(ms / 1000, minInterval) * 1_000_000_000))
        }
    }

    private func handle(response r: [String: Any]) throws {
        var ended = r["offlineAt"] != nil
        for item in r["items"] as? [[String: Any]] ?? [] {
            if let type = (item["snippet"] as? [String: Any])?["type"] as? String, type == "chatEndedEvent" {
                ended = true
                continue
            }
            guard let id = item["id"] as? String, !seen.contains(id), let m = Self.message(from: item) else { continue }
            remember(id)
            onMessage(m)
        }
        if ended { throw ChatEnded() }
    }

    private func remember(_ id: String) {
        seen.insert(id)
        seenOrder.append(id)
        if seenOrder.count > 5000 {
            for old in seenOrder.prefix(1000) { seen.remove(old) }
            seenOrder.removeFirst(1000)
        }
    }

    static func message(from item: [String: Any]) -> ChatMessage? {
        guard let snippet = item["snippet"] as? [String: Any],
              let author = item["authorDetails"] as? [String: Any] else { return nil }
        let type = snippet["type"] as? String ?? ""
        var text = snippet["displayMessage"] as? String ?? ""
        var highlight: String?
        switch type {
        case "superChatEvent":
            let d = snippet["superChatDetails"] as? [String: Any]
            highlight = "💴 \(d?["amountDisplayString"] as? String ?? "")"
            text = d?["userComment"] as? String ?? text
        case "superStickerEvent":
            let d = snippet["superStickerDetails"] as? [String: Any]
            highlight = "💴 \(d?["amountDisplayString"] as? String ?? "") ステッカー"
        case "newSponsorEvent", "memberMilestoneChatEvent", "membershipGiftingEvent", "giftMembershipReceivedEvent":
            highlight = "★ メンバー"
        case "giftEvent":
            highlight = "🎁 ギフト"
        case "tombstone", "userBannedEvent", "pollEvent", "sponsorOnlyModeStartedEvent", "sponsorOnlyModeEndedEvent":
            return nil
        default:
            break
        }
        if text.isEmpty && highlight == nil { return nil }
        var m = ChatMessage(
            id: item["id"] as? String ?? UUID().uuidString, platform: .youtube,
            author: author["displayName"] as? String ?? "?", authorColor: nil, text: text, receivedAt: Date())
        m.isModerator = author["isChatModerator"] as? Bool ?? false
        m.isOwner = author["isChatOwner"] as? Bool ?? false
        m.isMember = author["isChatSponsor"] as? Bool ?? false
        m.highlight = highlight
        return m
    }
}
