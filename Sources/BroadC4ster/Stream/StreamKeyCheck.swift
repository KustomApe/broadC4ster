import Foundation

/// Checks whether a pasted stream key looks like a real one, before going live.
enum StreamKeyCheck {
    enum Result: Equatable {
        case empty
        case ok
        /// Unusual format: may still work, but probably the wrong value.
        case warning(String)
        /// Certainly wrong: going live is blocked.
        case invalid(String)

        var message: String? {
            switch self {
            case .warning(let m), .invalid(let m): return m
            default: return nil
            }
        }
    }

    static func check(_ raw: String, for platform: Platform) -> Result {
        let key = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if key.isEmpty { return .empty }
        if key.contains("://") {
            return .invalid("URL が入っています。ここにはサーバーURLではなくストリームキーを貼り付けてください")
        }
        if key.rangeOfCharacter(from: .whitespacesAndNewlines) != nil {
            return .invalid("キーの途中に空白や改行が含まれています。コピーし直してください")
        }
        if key.count < 12 {
            return .invalid("キーが短すぎます（\(key.count)文字）。キーの名前（例: demo）ではなく、コピーボタンで取れるキー本体を貼り付けてください")
        }
        switch platform {
        case .youtube:
            if key.range(of: "^[A-Za-z0-9]{4}(-[A-Za-z0-9]{4}){3,4}$", options: .regularExpression) == nil {
                return .warning("YouTube のキーは通常 xxxx-xxxx-xxxx-xxxx-xxxx の形です。YouTube Studio のコピーボタンで取得したか確認してください")
            }
        case .twitch:
            if !key.hasPrefix("live_") {
                return .warning("Twitch のキーは通常 live_ で始まります。プライマリストリームキーをコピーしたか確認してください")
            }
        case .kick:
            if !key.hasPrefix("sk_") {
                return .warning("Kick のキーは通常 sk_ で始まります。ダッシュボードのストリームキーをコピーしたか確認してください")
            }
        }
        return .ok
    }
}

/// Turns ffmpeg's connection errors into messages that say which service failed and why.
enum StreamDiagnostics {
    struct Target {
        let label: String
        let server: String
    }

    /// Explains one ffmpeg log line, or returns nil if it is not a destination failure.
    static func explain(_ line: String, targets: [Target]) -> String? {
        guard let range = line.range(of: "Error opening ") else { return nil }
        let rest = line[range.upperBound...]
        guard let target = targets.first(where: { rest.hasPrefix($0.server) }) else { return nil }
        let reason = rest.split(separator: ":").last.map { $0.trimmingCharacters(in: .whitespaces) } ?? ""
        let lower = line.lowercased()
        let name = target.label

        if lower.contains("input/output error") || lower.contains("end of file") {
            return "\(name) がストリームキーを受け付けませんでした。\n"
                + "・キーの名前（例: demo）ではなく、コピーボタンで取得したキー本体を貼り付けたか\n"
                + "・キーを再生成していないか（古いキーは使えません）\n"
                + "を確認してください（設定 → 配信先）。"
        }
        if lower.contains("connection refused") || lower.contains("timed out") || lower.contains("unreachable")
            || lower.contains("resolve") || lower.contains("host") {
            return "\(name) のサーバーに接続できませんでした（\(reason)）。サーバーURLとネットワークを確認してください。"
        }
        if lower.contains("tls") || lower.contains("ssl") || lower.contains("certificate") {
            return "\(name) との暗号化接続に失敗しました（\(reason)）。サーバーURL（rtmps://…）を確認してください。"
        }
        return "\(name) への送信を開始できませんでした（\(reason)）。サーバーURLとストリームキーを確認してください。"
    }

    static func explainAll(_ lines: [String], targets: [Target]) -> [String] {
        var seen = Set<String>()
        return lines.compactMap { explain($0, targets: targets) }.filter { seen.insert($0).inserted }
    }
}
