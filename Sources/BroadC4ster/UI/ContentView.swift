import SwiftUI

struct ContentView: View {
    @EnvironmentObject var engine: StudioEngine
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var chat: ChatHub

    var body: some View {
        HSplitView {
            VStack(spacing: 0) {
                PreviewPane()
                    .frame(minHeight: 300)
                if let err = engine.lastError {
                    ErrorBanner(text: err) { engine.clearError() }
                }
                Divider()
                ControlPanel()
                    .frame(height: 270)
            }
            .frame(minWidth: 720)

            ChatPanel()
                .frame(minWidth: 280, idealWidth: 340, maxWidth: 520)
        }
        .toolbar {
            ToolbarItem(placement: .navigation) {
                LiveButton()
            }
            ToolbarItem(placement: .principal) {
                LiveStatusView()
            }
            ToolbarItem(placement: .primaryAction) {
                SettingsLink { Label("設定", systemImage: "gearshape") }
            }
        }
    }
}

struct ErrorBanner: View {
    let text: String
    let dismiss: () -> Void
    var body: some View {
        HStack(alignment: .top) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.yellow)
            Text(text).font(.callout).textSelection(.enabled).frame(maxWidth: .infinity, alignment: .leading)
            Button(action: dismiss) { Image(systemName: "xmark") }.buttonStyle(.borderless)
        }
        .padding(10)
        .background(Color.red.opacity(0.18))
    }
}

struct LiveButton: View {
    @EnvironmentObject var engine: StudioEngine
    var body: some View {
        Button {
            engine.toggleLive()
        } label: {
            HStack(spacing: 6) {
                Circle().fill(engine.isLive ? Color.white : Color.red).frame(width: 9, height: 9)
                Text(engine.isLive ? "配信停止" : "配信開始").fontWeight(.bold)
            }
            .padding(.horizontal, 10).padding(.vertical, 3)
        }
        .buttonStyle(.borderedProminent)
        .tint(engine.isLive ? .red : .accentColor)
    }
}

struct LiveStatusView: View {
    @EnvironmentObject var engine: StudioEngine
    @EnvironmentObject var settings: SettingsStore

    var body: some View {
        HStack(spacing: 10) {
            if let since = engine.liveSince {
                TimelineView(.periodic(from: since, by: 1)) { ctx in
                    let t = Int(ctx.date.timeIntervalSince(since))
                    Text(String(format: "● LIVE %02d:%02d:%02d", t / 3600, t / 60 % 60, t % 60))
                        .font(.system(.body, design: .monospaced).bold())
                        .foregroundStyle(.red)
                }
            }
            ForEach(Platform.allCases) { p in
                let on = settings.config.destination(p).enabled
                Text(p.displayName)
                    .font(.caption.bold())
                    .padding(.horizontal, 7).padding(.vertical, 2)
                    .background(Capsule().fill(on ? p.brandColor.color.opacity(engine.isLive ? 0.9 : 0.35) : Color.gray.opacity(0.2)))
                    .foregroundStyle(on ? (p == .kick ? Color.black : Color.white) : Color.secondary)
                    .help(on ? "配信先として有効" : "無効（設定 → 配信先）")
            }
            if settings.config.recording.enabled {
                Label("REC", systemImage: "record.circle").font(.caption.bold()).foregroundStyle(.orange)
            }
            if engine.isLive && !engine.stats.isEmpty {
                Text(Self.compactStats(engine.stats))
                    .font(.system(size: 10, design: .monospaced))
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
        }
    }

    static func compactStats(_ s: String) -> String {
        var parts: [String] = []
        for key in ["fps", "bitrate", "speed", "drop"] {
            if let r = s.range(of: "\(key)=\\s*[^ ]+", options: .regularExpression) {
                parts.append(s[r].replacingOccurrences(of: " ", with: ""))
            }
        }
        return parts.joined(separator: "  ")
    }
}
