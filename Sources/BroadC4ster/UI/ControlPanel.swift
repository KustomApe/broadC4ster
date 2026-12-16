import SwiftUI

struct ControlPanel: View {
    var body: some View {
        TabView {
            SceneTab().tabItem { Text("シーン") }
            CameraTab().tabItem { Text("カメラ（円抜き）") }
            CommentOverlayTab().tabItem { Text("コメント表示") }
            AudioTab().tabItem { Text("音声") }
        }
        .padding(8)
    }
}

/// Slider with a label and a formatted value.
struct LabeledSlider: View {
    let title: String
    @Binding var value: Double
    let range: ClosedRange<Double>
    var step: Double? = nil
    var format: (Double) -> String = { String(format: "%.2f", $0) }

    var body: some View {
        HStack {
            Text(title).frame(width: 96, alignment: .leading)
            if let step {
                Slider(value: $value, in: range, step: step)
            } else {
                Slider(value: $value, in: range)
            }
            Text(format(value)).monospacedDigit().frame(width: 52, alignment: .trailing).foregroundStyle(.secondary)
        }
    }
}

private func percent(_ v: Double) -> String { "\(Int((v * 100).rounded()))%" }

// MARK: - Scene

struct SceneTab: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        let video = $settings.config.video
        HStack(alignment: .top, spacing: 24) {
            Form {
                Picker("背景", selection: video.background) {
                    ForEach(BackgroundSource.allCases) { Text($0.label).tag($0) }
                }
                if settings.config.video.background == .screen {
                    Picker("ディスプレイ", selection: video.displayID) {
                        Text("メインディスプレイ").tag(UInt32(0))
                        ForEach(engine.displays) { Text($0.name).tag($0.id) }
                    }
                    Toggle("マウスカーソルを表示", isOn: video.showCursor)
                }
                ColorPicker("背景色", selection: Binding(
                    get: { settings.config.video.backgroundColor.color },
                    set: { settings.config.video.backgroundColor = RGBAColor($0) }))
            }
            .formStyle(.columns)
            .frame(maxWidth: 360)

            VStack(alignment: .leading, spacing: 8) {
                Text("出力").font(.headline)
                Text("\(settings.config.video.width)×\(settings.config.video.height) / \(settings.config.video.fps)fps / \(settings.config.video.bitrateKbps)kbps")
                    .font(.system(.body, design: .monospaced))
                Text("解像度・ビットレートは 設定 → 映像 で変更できます").font(.caption).foregroundStyle(.secondary)
                Button("デバイスを再検出") { engine.refreshDevices() }
                Spacer()
            }
            Spacer()
        }
        .padding(8)
    }
}

// MARK: - Camera

struct CameraTab: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        let cam = $settings.config.camera
        ScrollView {
            HStack(alignment: .top, spacing: 24) {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("カメラを表示", isOn: cam.enabled)
                    Picker("カメラ", selection: cam.deviceID) {
                        Text("デフォルト").tag("")
                        ForEach(engine.cameras) { Text($0.name).tag($0.id) }
                    }
                    Picker("形", selection: cam.shape) {
                        ForEach(CameraShape.allCases) { Text($0.label).tag($0) }
                    }
                    .pickerStyle(.segmented)
                    if settings.config.camera.shape == .roundedRect {
                        LabeledSlider(title: "角の丸み", value: cam.cornerRadius, range: 0...0.5, format: percent)
                    }
                    Toggle("左右反転（ミラー）", isOn: cam.mirror)
                    Toggle("影をつける", isOn: cam.shadow)
                    HStack {
                        Text("枠線").frame(width: 96, alignment: .leading)
                        Slider(value: cam.borderWidth, in: 0...30, step: 1)
                        Text("\(Int(settings.config.camera.borderWidth))px").monospacedDigit().frame(width: 40)
                        ColorPicker("", selection: Binding(
                            get: { settings.config.camera.borderColor.color },
                            set: { settings.config.camera.borderColor = RGBAColor($0) }))
                        .labelsHidden()
                    }
                }
                .frame(maxWidth: 380)

                VStack(alignment: .leading, spacing: 8) {
                    LabeledSlider(title: "サイズ", value: cam.size, range: 0.08...0.9, format: percent)
                    LabeledSlider(title: "位置 X", value: cam.centerX, range: 0...1, format: percent)
                    LabeledSlider(title: "位置 Y", value: cam.centerY, range: 0...1, format: percent)
                    LabeledSlider(title: "ズーム", value: cam.zoom, range: 1...4, format: { String(format: "%.1fx", $0) })
                    LabeledSlider(title: "切り抜き X", value: cam.panX, range: -1...1, format: { String(format: "%+.2f", $0) })
                    LabeledSlider(title: "切り抜き Y", value: cam.panY, range: -1...1, format: { String(format: "%+.2f", $0) })
                    HStack {
                        Text("配置プリセット").foregroundStyle(.secondary)
                        ForEach(Self.presets, id: \.0) { p in
                            Button(p.0) {
                                settings.config.camera.centerX = p.1
                                settings.config.camera.centerY = p.2
                            }
                        }
                    }
                    Text("ヒント: プレビュー上のカメラをドラッグして移動できます").font(.caption).foregroundStyle(.secondary)
                }
                .frame(maxWidth: 440)
            }
            .padding(8)
        }
    }

    static let presets: [(String, Double, Double)] = [
        ("↖︎", 0.13, 0.22), ("↗︎", 0.87, 0.22), ("↙︎", 0.13, 0.76), ("↘︎", 0.87, 0.76), ("中央", 0.5, 0.5),
    ]
}

// MARK: - Comment overlay

struct CommentOverlayTab: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var chat: ChatHub

    var body: some View {
        let c = $settings.config.comments
        ScrollView {
            HStack(alignment: .top, spacing: 24) {
                VStack(alignment: .leading, spacing: 8) {
                    Toggle("配信画面にコメントを表示", isOn: c.enabled)
                    Toggle("プラットフォームバッジ (YT/TW/KK)", isOn: c.showPlatformBadge)
                    LabeledSlider(title: "文字サイズ", value: c.fontSize, range: 14...60, step: 1, format: { "\(Int($0))pt" })
                    LabeledSlider(title: "背景の濃さ", value: c.backgroundOpacity, range: 0...1, format: percent)
                    Stepper("最大表示数: \(settings.config.comments.maxMessages)", value: c.maxMessages, in: 1...30)
                    LabeledSlider(title: "表示時間", value: c.lifetime, range: 0...180, step: 5,
                                  format: { $0 == 0 ? "無期限" : "\(Int($0))秒" })
                    ColorPicker("文字色", selection: Binding(
                        get: { settings.config.comments.textColor.color },
                        set: { settings.config.comments.textColor = RGBAColor($0) }))
                }
                .frame(maxWidth: 380)

                VStack(alignment: .leading, spacing: 8) {
                    LabeledSlider(title: "左端", value: c.originX, range: 0...0.9, format: percent)
                    LabeledSlider(title: "幅", value: c.widthFraction, range: 0.1...0.9, format: percent)
                    LabeledSlider(title: "下余白", value: c.bottomMargin, range: 0...0.8, format: percent)
                    LabeledSlider(title: "最大の高さ", value: c.maxHeightFraction, range: 0.1...1, format: percent)
                    LabeledSlider(title: "スポットライト", value: c.spotlightDuration, range: 3...60, step: 1, format: { "\(Int($0))秒" })
                    HStack {
                        Button("テストコメントを追加") { chat.addTestMessage() }
                        Button("コメントをクリア") { chat.clear() }
                    }
                }
                .frame(maxWidth: 440)
            }
            .padding(8)
        }
    }
}

// MARK: - Audio

struct LevelMeter: View {
    let level: Float
    var body: some View {
        GeometryReader { g in
            ZStack(alignment: .leading) {
                RoundedRectangle(cornerRadius: 3).fill(Color.gray.opacity(0.25))
                RoundedRectangle(cornerRadius: 3)
                    .fill(LinearGradient(colors: [.green, .yellow, .red], startPoint: .leading, endPoint: .trailing))
                    .frame(width: g.size.width * CGFloat(min(1, max(0, Self.db(level)))))
            }
        }
        .frame(height: 8)
    }

    /// Maps peak amplitude to 0...1 on a -60…0 dB scale.
    static func db(_ v: Float) -> Float {
        guard v > 0 else { return 0 }
        return (20 * log10(v) + 60) / 60
    }
}

struct AudioTab: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        let a = $settings.config.audio
        HStack(alignment: .top, spacing: 24) {
            VStack(alignment: .leading, spacing: 8) {
                Toggle("マイク", isOn: a.micEnabled)
                Picker("デバイス", selection: a.micDeviceID) {
                    Text("デフォルト").tag("")
                    ForEach(engine.microphones) { Text($0.name).tag($0.id) }
                }
                LabeledSlider(title: "マイク音量", value: a.micGain, range: 0...3, format: percent)
                LevelMeter(level: settings.config.audio.micEnabled ? engine.micLevel * Float(settings.config.audio.micGain) : 0)
            }
            .frame(maxWidth: 380)

            VStack(alignment: .leading, spacing: 8) {
                Toggle("システム音声（ゲーム・ブラウザ等のPC音）", isOn: a.systemAudioEnabled)
                LabeledSlider(title: "PC音量", value: a.systemGain, range: 0...3, format: percent)
                LevelMeter(level: settings.config.audio.systemAudioEnabled ? engine.systemLevel * Float(settings.config.audio.systemGain) : 0)
                Text("システム音声は画面収録の権限を使って取得します（このアプリ自身の音は含みません）")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .frame(maxWidth: 440)
            Spacer()
        }
        .padding(8)
    }
}
