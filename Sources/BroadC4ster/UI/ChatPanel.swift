import SwiftUI

struct ChatPanel: View {
    @EnvironmentObject var chat: ChatHub
    @EnvironmentObject var engine: StudioEngine
    @EnvironmentObject var settings: SettingsStore
    @State private var filter: Platform?
    @State private var autoScroll = true

    private var visible: [ChatMessage] {
        guard let filter else { return chat.messages }
        return chat.messages.filter { $0.platform == filter }
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            ScrollViewReader { proxy in
                List(visible) { m in
                    ChatRow(message: m, isSpotlight: chat.spotlight?.id == m.id)
                        .id(m.id)
                        .contentShape(Rectangle())
                        .onTapGesture(count: 2) { engine.spotlight(m) }
                        .contextMenu {
                            Button("配信画面でスポットライト表示") { engine.spotlight(m) }
                            Button("コピー") {
                                NSPasteboard.general.clearContents()
                                NSPasteboard.general.setString("\(m.author): \(m.text)", forType: .string)
                            }
                        }
                        .listRowSeparator(.hidden)
                }
                .listStyle(.plain)
                .onChange(of: chat.messages.count) {
                    guard autoScroll, let last = visible.last else { return }
                    withAnimation(.easeOut(duration: 0.15)) { proxy.scrollTo(last.id, anchor: .bottom) }
                }
            }
            if let s = chat.spotlight {
                Divider()
                HStack {
                    Image(systemName: "star.fill").foregroundStyle(.yellow)
                    Text("スポットライト中: \(s.author)").lineLimit(1)
                    Spacer()
                    Button("解除") { engine.spotlight(nil) }
                }
                .font(.caption)
                .padding(8)
            }
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Text("コメント").font(.headline)
                Spacer()
                if chat.isAnyConnected {
                    Button("切断") { engine.disconnectChat() }
                } else {
                    Button("チャット接続") { engine.connectChat() }
                        .buttonStyle(.borderedProminent)
                }
            }
            HStack(spacing: 6) {
                ForEach(Platform.allCases) { p in
                    let st = chat.states[p] ?? .disconnected
                    HStack(spacing: 3) {
                        Circle().fill(color(for: st)).frame(width: 7, height: 7)
                        Text(p.displayName).font(.caption2)
                    }
                    .help("\(p.displayName): \(st.label)")
                }
                Spacer()
                Toggle("自動スクロール", isOn: $autoScroll).toggleStyle(.checkbox).font(.caption2)
            }
            Picker("", selection: $filter) {
                Text("すべて").tag(Platform?.none)
                ForEach(Platform.allCases) { Text($0.displayName).tag(Platform?.some($0)) }
            }
            .pickerStyle(.segmented)
            .labelsHidden()
            if let info = chat.youtubeInfo {
                Text("YouTube: \(info)").font(.caption2).foregroundStyle(.orange).lineLimit(3)
            }
            if chat.states[.youtube] == .connected {
                Text("YouTube API 本日の使用量: \(chat.youtubeUnitsToday) / 10,000")
                    .font(.caption2).foregroundStyle(chat.youtubeUnitsToday > 8_000 ? .red : .secondary)
            }
            ForEach(Platform.allCases) { p in
                if case .error(let msg) = chat.states[p] ?? .disconnected {
                    Text("\(p.displayName): \(msg)").font(.caption2).foregroundStyle(.red).lineLimit(3)
                }
            }
        }
        .padding(10)
    }

    private func color(for s: ConnectionState) -> Color {
        switch s {
        case .connected: return .green
        case .connecting: return .yellow
        case .error: return .red
        case .disconnected: return .gray
        }
    }
}

struct ChatRow: View {
    let message: ChatMessage
    let isSpotlight: Bool

    var body: some View {
        HStack(alignment: .top, spacing: 6) {
            RoundedRectangle(cornerRadius: 2)
                .fill(message.platform.brandColor.color)
                .frame(width: 4)
            VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: 4) {
                    if message.isOwner { Image(systemName: "crown.fill").foregroundStyle(.yellow).font(.caption2) }
                    if message.isModerator { Image(systemName: "wrench.fill").foregroundStyle(.blue).font(.caption2) }
                    Text(message.author)
                        .font(.caption.bold())
                        .foregroundStyle(message.authorColor?.color ?? .accentColor)
                    if let h = message.highlight {
                        Text(h).font(.caption.bold()).foregroundStyle(.orange)
                    }
                    Spacer()
                    Text(message.receivedAt, style: .time).font(.system(size: 9)).foregroundStyle(.tertiary)
                }
                Text(message.text).font(.body).textSelection(.enabled)
            }
        }
        .padding(.vertical, 3)
        .padding(.horizontal, 4)
        .background(RoundedRectangle(cornerRadius: 6).fill(isSpotlight ? Color.yellow.opacity(0.18) :
                                                            message.highlight != nil ? Color.orange.opacity(0.1) : .clear))
    }
}
