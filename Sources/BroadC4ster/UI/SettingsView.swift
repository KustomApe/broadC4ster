import SwiftUI

struct SettingsView: View {
    var body: some View {
        TabView {
            DestinationsSettings().tabItem { Label("配信先", systemImage: "antenna.radiowaves.left.and.right") }
            ChatSettings().tabItem { Label("チャット", systemImage: "bubble.left.and.bubble.right") }
            VideoSettings().tabItem { Label("映像", systemImage: "film") }
            AdvancedSettings().tabItem { Label("詳細", systemImage: "wrench.and.screwdriver") }
        }
        .frame(width: 640, height: 520)
    }
}

struct DestinationsSettings: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        Form {
            ForEach(Platform.allCases) { p in
                Section {
                    Toggle("\(p.displayName) に配信する", isOn: settings.destination(p).enabled)
                    TextField("サーバーURL", text: settings.destination(p).serverURL)
                    StreamKeyField(platform: p, key: settings.key(for: p))
                    HStack {
                        Text(p.keyHelp).font(.caption).foregroundStyle(.secondary)
                        Spacer()
                        Button("既定のURLに戻す") { settings.config.destinations[p]?.serverURL = p.defaultServer }
                            .controlSize(.small)
                    }
                } header: {
                    Text(p.displayName).foregroundStyle(p.brandColor.color)
                }
            }
            Section("ローカル録画") {
                Toggle("配信と同時に録画する (.mkv)", isOn: $settings.config.recording.enabled)
                HStack {
                    Text(settings.config.recording.folder).lineLimit(1).truncationMode(.middle).foregroundStyle(.secondary)
                    Spacer()
                    Button("フォルダを選択…") {
                        let panel = NSOpenPanel()
                        panel.canChooseDirectories = true
                        panel.canChooseFiles = false
                        if panel.runModal() == .OK, let url = panel.url { settings.config.recording.folder = url.path }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .disabled(engine.isLive)
    }
}

/// Stream key input with a show/hide toggle and an immediate format check.
struct StreamKeyField: View {
    let platform: Platform
    @Binding var key: String
    @State private var revealed = false

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Group {
                    if revealed {
                        TextField("ストリームキー", text: $key)
                            .font(.system(.body, design: .monospaced))
                    } else {
                        SecureField("ストリームキー", text: $key)
                    }
                }
                Button {
                    revealed.toggle()
                } label: {
                    Image(systemName: revealed ? "eye.slash" : "eye")
                }
                .buttonStyle(.borderless)
                .help(revealed ? "キーを隠す" : "キーを表示して確認する")
            }
            switch StreamKeyCheck.check(key, for: platform) {
            case .empty:
                EmptyView()
            case .ok:
                Label("キーの形式は正しそうです", systemImage: "checkmark.circle.fill")
                    .font(.caption).foregroundStyle(.green)
            case .warning(let m):
                Label(m, systemImage: "exclamationmark.triangle.fill")
                    .font(.caption).foregroundStyle(.orange)
            case .invalid(let m):
                Label(m, systemImage: "xmark.octagon.fill")
                    .font(.caption).foregroundStyle(.red)
            }
        }
    }
}

struct ChatSettings: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var chat: ChatHub

    var body: some View {
        let c = $settings.config.chat
        Form {
            Section("YouTube") {
                SecureField("Data API キー", text: $settings.youtubeAPIKey)
                TextField("配信の URL または 動画ID", text: c.youtubeVideo)
                Picker("取得方法", selection: c.youtubeMode) {
                    ForEach(YouTubeChatMode.allCases) { Text($0.label).tag($0) }
                }
                LabeledSlider(title: "最小間隔", value: c.youtubeMinPollSeconds, range: 2...30, step: 1, format: { "\(Int($0))秒" })
                LabeledContent("本日の使用量") {
                    Text("\(chat.youtubeUnitsToday) / 10,000 ユニット").monospacedDigit()
                }
                Text("Google Cloud Console で YouTube Data API v3 を有効化して APIキーを作成してください（無料）。streamList はコメントがほぼリアルタイムで届き、1日の無料枠で約5.5時間、ポーリング（5秒間隔）は約2.8時間使えます。使用量は太平洋時間 0 時（日本時間 17 時）にリセットされます。")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Section("Twitch") {
                TextField("チャンネル名", text: c.twitchChannel)
                Text("ログイン不要（匿名で読み取り専用接続）").font(.caption).foregroundStyle(.secondary)
            }
            Section("Kick") {
                TextField("チャンネル名 (kick.com/○○)", text: c.kickChannel)
                TextField("チャットルームID（自動取得できない場合）", text: c.kickChatroomID)
                Text("自動取得がブロックされる場合は、ブラウザで https://kick.com/api/v2/channels/チャンネル名 を開き \"chatroom\":{\"id\": の数字を入力してください。")
                    .font(.caption).foregroundStyle(.secondary).textSelection(.enabled)
                DisclosureGroup("Pusher 接続設定（通常は変更不要）") {
                    TextField("App Key", text: c.kickPusherKey)
                    TextField("Cluster", text: c.kickPusherCluster)
                }
            }
            Section {
                Toggle("起動時にチャットへ自動接続", isOn: c.autoConnect)
            }
        }
        .formStyle(.grouped)
    }
}

struct VideoSettings: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    static let resolutions: [(String, Int, Int)] = [
        ("1920×1080 (フルHD)", 1920, 1080),
        ("1280×720 (HD)", 1280, 720),
        ("2560×1440 (WQHD)", 2560, 1440),
        ("1080×1920 (縦型/ショート)", 1080, 1920),
    ]

    var body: some View {
        let v = $settings.config.video
        Form {
            Section("出力") {
                Picker("解像度", selection: Binding(
                    get: { "\(settings.config.video.width)x\(settings.config.video.height)" },
                    set: { tag in
                        if let r = Self.resolutions.first(where: { "\($0.1)x\($0.2)" == tag }) {
                            settings.config.video.width = r.1
                            settings.config.video.height = r.2
                        }
                    })) {
                    ForEach(Self.resolutions, id: \.0) { Text($0.0).tag("\($0.1)x\($0.2)") }
                }
                Picker("フレームレート", selection: v.fps) {
                    Text("30 fps").tag(30)
                    Text("60 fps").tag(60)
                }
                .pickerStyle(.segmented)
            }
            Section("エンコード") {
                Picker("映像エンコーダ", selection: v.encoder) {
                    Text("Apple VideoToolbox (ハードウェア・推奨)").tag("h264_videotoolbox")
                    Text("x264 (ソフトウェア)").tag("libx264")
                }
                Stepper("映像ビットレート: \(settings.config.video.bitrateKbps) kbps", value: v.bitrateKbps, in: 1000...20000, step: 500)
                Picker("音声ビットレート", selection: v.audioBitrateKbps) {
                    ForEach([96, 128, 160, 192, 256, 320], id: \.self) { Text("\($0) kbps").tag($0) }
                }
                Text("目安: Twitch は最大 6000kbps、Kick は 8000kbps 程度、YouTube 1080p60 は 9000〜12000kbps。キーフレーム間隔は 2 秒固定です。")
                    .font(.caption).foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        .disabled(engine.isLive)
    }
}

struct AdvancedSettings: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        Form {
            Section("ffmpeg") {
                TextField("ffmpeg のパス（空欄で自動検出）", text: $settings.config.ffmpegPath)
                if let found = FFmpegStreamer.findFFmpeg(preferred: settings.config.ffmpegPath) {
                    Label("使用: \(found)", systemImage: "checkmark.circle.fill").foregroundStyle(.green)
                } else {
                    Label("ffmpeg が見つかりません — ターミナルで brew install ffmpeg", systemImage: "xmark.octagon.fill")
                        .foregroundStyle(.red)
                }
            }
            Section("ffmpeg ログ（ストリームキーは伏せ字）") {
                ScrollView {
                    Text(engine.logLines.isEmpty ? "（ログなし）" : engine.logLines.joined(separator: "\n"))
                        .font(.system(size: 10, design: .monospaced))
                        .frame(maxWidth: .infinity, alignment: .leading)
                        .textSelection(.enabled)
                }
                .frame(height: 200)
                if !engine.stats.isEmpty {
                    Text(engine.stats).font(.system(size: 10, design: .monospaced)).foregroundStyle(.secondary)
                }
            }
        }
        .formStyle(.grouped)
    }
}
