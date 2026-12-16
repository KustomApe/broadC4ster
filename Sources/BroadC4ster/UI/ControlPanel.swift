import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct ControlPanel: View {
    var body: some View {
        TabView {
            SceneTab().tabItem { Text("シーン") }
            CameraTab().tabItem { Text("カメラ（円抜き）") }
            CommentOverlayTab().tabItem { Text("コメント表示") }
            AudioTab().tabItem { Text("音声") }
            VoiceEffectsTab().tabItem { Text("音声エフェクト") }
            BGMTab().tabItem { Text("BGM") }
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

/// The chosen image file, with buttons to pick another or clear it.
struct ImageFileField: View {
    let title: String
    @Binding var path: String

    var body: some View {
        HStack {
            Text(title).frame(width: 96, alignment: .leading)
            Text(path.isEmpty ? "未選択" : (path as NSString).lastPathComponent)
                .lineLimit(1).truncationMode(.middle)
                .foregroundStyle(path.isEmpty ? .secondary : .primary)
                .help(path)
            Spacer(minLength: 4)
            Button("選択…", action: choose)
            if !path.isEmpty { Button("クリア") { path = "" } }
        }
    }

    private func choose() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = [.image]
        panel.allowsMultipleSelection = false
        panel.canChooseDirectories = false
        guard panel.runModal() == .OK, let url = panel.url else { return }
        ImageCache.shared.invalidate(url.path)
        path = url.path
    }
}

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
                if settings.config.video.background == .image {
                    ImageFileField(title: "画像", path: video.backgroundImagePath)
                    Toggle("画面全体を埋める（はみ出す部分は切り取り）", isOn: video.backgroundImageFill)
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

                    Divider().padding(.vertical, 4)
                    Toggle("人物の背景を透過（背景除去）", isOn: cam.removeBackground)
                    if settings.config.camera.removeBackground {
                        Picker("精度", selection: cam.segmentationQuality) {
                            ForEach(SegmentationQuality.allCases) { Text($0.label).tag($0) }
                        }
                        .pickerStyle(.segmented)
                        LabeledSlider(title: "境界のぼかし", value: cam.edgeSoftness, range: 0...10, step: 0.5,
                                      format: { String(format: "%.1fpx", $0) })
                        ImageFileField(title: "背景に挿入", path: cam.backgroundImagePath)
                        Text("画像を選ばなければ背景は透明になります。形を「枠なし」にすると人物だけを画面に重ねられます。「高精度」は処理が重く、カクつく場合は「標準」に戻してください。")
                            .font(.caption).foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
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
                LevelMeter(level: settings.config.audio.micEnabled ? engine.micLevel : 0)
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

// MARK: - Voice effects

struct VoiceEffectsTab: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine

    var body: some View {
        let e = $settings.config.audio.effects
        let on = settings.config.audio.effects.enabled
        ScrollView {
            VStack(alignment: .leading, spacing: 10) {
                HStack(spacing: 16) {
                    Toggle("マイクにエフェクトをかける", isOn: e.enabled).toggleStyle(.switch)
                    Toggle("モニター（ヘッドホンで確認）", isOn: Binding(
                        get: { engine.isMonitoring }, set: { engine.setMonitoring($0) }))
                    LevelMeter(level: settings.config.audio.micEnabled ? engine.micLevel : 0).frame(maxWidth: 220)
                    Spacer()
                }
                HStack {
                    Text("プリセット").foregroundStyle(.secondary)
                    ForEach(VoicePreset.allCases) { p in
                        Button(p.label) { p.apply(to: &settings.config.audio.effects) }
                    }
                }
                if engine.isMonitoring {
                    Text("スピーカーで聴くとハウリングします。ヘッドホンを使ってください。")
                        .font(.caption).foregroundStyle(.orange)
                }

                HStack(alignment: .top, spacing: 24) {
                    VStack(alignment: .leading, spacing: 8) {
                        Text("音質補正").font(.headline)
                        Toggle("ローカット（低い雑音を除去）", isOn: e.highPassEnabled)
                        if settings.config.audio.effects.highPassEnabled {
                            LabeledSlider(title: "周波数", value: e.highPassHz, range: 40...300, step: 5,
                                          format: { "\(Int($0))Hz" })
                        }
                        Toggle("ノイズゲート（無音時の雑音を消す）", isOn: e.noiseGateEnabled)
                        if settings.config.audio.effects.noiseGateEnabled {
                            LabeledSlider(title: "しきい値", value: e.noiseGateThresholdDb, range: -80 ... -10, step: 1,
                                          format: { "\(Int($0))dB" })
                        }
                        Toggle("コンプレッサー（音量をそろえる）", isOn: e.compressorEnabled)
                        if settings.config.audio.effects.compressorEnabled {
                            LabeledSlider(title: "しきい値", value: e.compressorThresholdDb, range: -50...0, step: 1,
                                          format: { "\(Int($0))dB" })
                            LabeledSlider(title: "比率", value: e.compressorRatio, range: 1...12, step: 0.5,
                                          format: { String(format: "%.1f:1", $0) })
                            LabeledSlider(title: "持ち上げ", value: e.compressorMakeupDb, range: 0...20, step: 0.5,
                                          format: { String(format: "+%.1fdB", $0) })
                        }
                        Toggle("リミッター（音割れ防止）", isOn: e.limiterEnabled)
                    }
                    .frame(maxWidth: 380)

                    VStack(alignment: .leading, spacing: 8) {
                        Text("ボイスチェンジャー・空間").font(.headline)
                        Toggle("ピッチ（声の高さ）", isOn: e.pitchEnabled)
                        if settings.config.audio.effects.pitchEnabled {
                            LabeledSlider(title: "半音", value: e.pitchSemitones, range: -12...12, step: 1,
                                          format: { String(format: "%+d", Int($0)) })
                        }
                        Toggle("ロボット", isOn: e.robotEnabled)
                        if settings.config.audio.effects.robotEnabled {
                            LabeledSlider(title: "変調", value: e.robotHz, range: 20...200, step: 1,
                                          format: { "\(Int($0))Hz" })
                        }
                        Toggle("無線・電話", isOn: e.radioEnabled)
                        Toggle("エコー（やまびこ）", isOn: e.echoEnabled)
                        if settings.config.audio.effects.echoEnabled {
                            LabeledSlider(title: "間隔", value: e.echoDelayMs, range: 50...1000, step: 10,
                                          format: { "\(Int($0))ms" })
                            LabeledSlider(title: "繰り返し", value: e.echoFeedback, range: 0...0.9, format: percent)
                            LabeledSlider(title: "量", value: e.echoMix, range: 0...1, format: percent)
                        }
                        Toggle("リバーブ（残響）", isOn: e.reverbEnabled)
                        if settings.config.audio.effects.reverbEnabled {
                            LabeledSlider(title: "部屋の広さ", value: e.reverbRoomSize, range: 0...1, format: percent)
                            LabeledSlider(title: "量", value: e.reverbMix, range: 0...1, format: percent)
                        }
                    }
                    .frame(maxWidth: 440)
                }
                .disabled(!on)
                .opacity(on ? 1 : 0.5)

                Text("エフェクトはマイクにだけかかります（システム音声には影響しません）。モニターは約0.1秒遅れて聞こえます。")
                    .font(.caption).foregroundStyle(.secondary)
            }
            .padding(8)
        }
    }
}
