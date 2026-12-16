import Foundation

struct ChatMessage: Identifiable, Hashable {
    let id: String
    let platform: Platform
    let author: String
    let authorColor: RGBAColor?
    let text: String
    let receivedAt: Date
    var isModerator = false
    var isOwner = false
    var isMember = false
    /// Super Chat / Bits / Kick gift etc. Rendered as a highlighted label.
    var highlight: String?
}

enum ConnectionState: Equatable {
    case disconnected
    case connecting
    case connected
    case error(String)

    var label: String {
        switch self {
        case .disconnected: return "未接続"
        case .connecting: return "接続中…"
        case .connected: return "接続済み"
        case .error(let m): return "エラー: \(m)"
        }
    }
}
