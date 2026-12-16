import AppKit
import SwiftUI
import UniformTypeIdentifiers

struct BGMTab: View {
    @EnvironmentObject var engine: StudioEngine
    var body: some View { BGMTabContent(player: engine.bgm) }
}

private struct BGMTabContent: View {
    @EnvironmentObject var settings: SettingsStore
    @EnvironmentObject var engine: StudioEngine
    @ObservedObject var player: BGMPlayer
    @State private var selection: String?
    @State private var scrubbing: Double?

    private static let audioTypes: [UTType] = [.audio, .mp3, .mpeg4Audio, .wav, .aiff]

    var body: some View {
        let bgm = $settings.config.bgm
        HStack(alignment: .top, spacing: 16) {
            // Playlist
            VStack(alignment: .leading, spacing: 6) {
                List(selection: $selection) {
                    ForEach(settings.config.bgm.tracks, id: \.self) { path in
                        HStack(spacing: 6) {
                            Image(systemName: player.currentPath == path ? (player.isPlaying ? "speaker.wave.2.fill" : "pause.fill") : "music.note")
                                .foregroundStyle(player.currentPath == path ? Color.accentColor : .secondary)
                                .frame(width: 16)
                            Text(BGMPlayer.title(path)).lineLimit(1).truncationMode(.middle)
                        }
                        .help(path)
                        .tag(path)
                        .contextMenu {
                            Button("再生") { player.play(path: path) }
                            Button("リストから削除") { remove([path]) }
                        }
                    }
                    .onMove { from, to in settings.config.bgm.tracks.move(fromOffsets: from, toOffset: to) }
                    .onDelete { idx in remove(idx.map { settings.config.bgm.tracks[$0] }) }
                }
                .listStyle(.bordered(alternatesRowBackgrounds: true))
                .contextMenu(forSelectionType: String.self) { _ in } primaryAction: { paths in
                    if let p = paths.first { player.play(path: p) }
                }
                .onDrop(of: [.fileURL], isTargeted: nil, perform: drop)
                .overlay {
                    if settings.config.bgm.tracks.isEmpty {
                        Text("「追加…」か、音声ファイルをここへドラッグ")
                            .font(.caption).foregroundStyle(.secondary)
                    }
                }
                HStack {
                    Button("追加…", action: addFiles)
                    Button("削除") { if let s = selection { remove([s]) } }.disabled(selection == nil)
                    Spacer()
                    Text("\(settings.config.bgm.tracks.count)曲").font(.caption).foregroundStyle(.secondary)
                }
            }
            .frame(minWidth: 220, maxWidth: 320)

            // Transport
            VStack(alignment: .leading, spacing: 8) {
                Text(player.currentPath == nil ? "停止中" : player.currentTitle)
                    .font(.headline).lineLimit(1).truncationMode(.middle)
                Slider(value: Binding(
                    get: { scrubbing ?? player.position },
                    set: { scrubbing = $0 }),
                       in: 0...max(1, player.duration)) { editing in
                    if !editing, let s = scrubbing {
                        player.seek(to: s)
                        scrubbing = nil
                    }
                }
                .disabled(player.currentPath == nil)
                HStack {
                    Text(Self.time(scrubbing ?? player.position))
                    Spacer()
                    Text(Self.time(player.duration))
                }
                .font(.caption.monospacedDigit()).foregroundStyle(.secondary)
                HStack(spacing: 14) {
                    Button { player.previous() } label: { Image(systemName: "backward.fill") }
                    Button { player.togglePlay() } label: {
                        Image(systemName: player.isPlaying ? "pause.fill" : "play.fill").frame(width: 22)
                    }
                    .keyboardShortcut(.space, modifiers: [.option])
                    Button { player.next() } label: { Image(systemName: "forward.fill") }
                    Button { player.stop() } label: { Image(systemName: "stop.fill") }
                }
                .buttonStyle(.borderless)
                .font(.title3)
                .disabled(settings.config.bgm.tracks.isEmpty)
                Picker("", selection: bgm.repeatMode) {
                    ForEach(BGMRepeat.allCases) { Text($0.label).tag($0) }
                }
                .pickerStyle(.segmented).labelsHidden()
                Toggle("シャッフル", isOn: bgm.shuffle)
                if let err = player.lastError {
                    Text(err).font(.caption).foregroundStyle(.red).lineLimit(2)
                }
            }
            .frame(width: 250)

            // Levels
            VStack(alignment: .leading, spacing: 8) {
                LabeledSlider(title: "配信の音量", value: bgm.volume, range: 0...1.5, format: percent)
                LevelMeter(level: engine.bgmLevel * Float(settings.config.bgm.volume))
                LabeledSlider(title: "自分に聞こえる音量", value: bgm.monitorVolume, range: 0...1, format: percent)
                Toggle("話している間は音量を下げる（ダッキング）", isOn: bgm.ducking)
                if settings.config.bgm.ducking {
                    LabeledSlider(title: "下げた時の音量", value: bgm.duckLevel, range: 0...1, format: percent)
                }
                Toggle("配信の開始・停止に合わせて再生・停止", isOn: bgm.followLive)
                Text("配信に乗せる音量と、自分のスピーカー/ヘッドホンで聞く音量は別々に調整できます。著作権に注意し、配信で使用が許可された音源を使ってください。")
                    .font(.caption).foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .frame(maxWidth: 360)
        }
        .padding(8)
    }

    private func percent(_ v: Double) -> String { "\(Int((v * 100).rounded()))%" }

    static func time(_ s: Double) -> String {
        let t = Int(max(0, s).rounded(.down))
        return String(format: "%d:%02d", t / 60, t % 60)
    }

    private func add(_ urls: [URL]) {
        var tracks = settings.config.bgm.tracks
        for url in urls {
            var isDir: ObjCBool = false
            if FileManager.default.fileExists(atPath: url.path, isDirectory: &isDir), isDir.boolValue {
                // A folder adds the audio files inside it, sorted by name.
                let items = (try? FileManager.default.contentsOfDirectory(at: url, includingPropertiesForKeys: nil)) ?? []
                for f in items.sorted(by: { $0.lastPathComponent.localizedStandardCompare($1.lastPathComponent) == .orderedAscending })
                where Self.isAudio(f) && !tracks.contains(f.path) {
                    tracks.append(f.path)
                }
            } else if Self.isAudio(url), !tracks.contains(url.path) {
                tracks.append(url.path)
            }
        }
        settings.config.bgm.tracks = tracks
    }

    private static func isAudio(_ url: URL) -> Bool {
        UTType(filenameExtension: url.pathExtension)?.conforms(to: .audio) ?? false
    }

    private func remove(_ paths: [String]) {
        settings.config.bgm.tracks.removeAll { paths.contains($0) }
        if let s = selection, paths.contains(s) { selection = nil }
    }

    private func addFiles() {
        let panel = NSOpenPanel()
        panel.allowedContentTypes = Self.audioTypes
        panel.allowsMultipleSelection = true
        panel.canChooseDirectories = true
        panel.message = "BGM に使う音声ファイル（またはフォルダ）を選択"
        guard panel.runModal() == .OK else { return }
        add(panel.urls)
    }

    private func drop(_ providers: [NSItemProvider]) -> Bool {
        for p in providers {
            _ = p.loadObject(ofClass: URL.self) { url, _ in
                guard let url else { return }
                Task { @MainActor in add([url]) }
            }
        }
        return true
    }
}
