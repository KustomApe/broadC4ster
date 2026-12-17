import AVFoundation
import Combine
import Foundation

@MainActor
final class StudioEngine: ObservableObject {
    @Published private(set) var isLive = false
    @Published private(set) var liveSince: Date?
    @Published private(set) var stats = ""
    @Published private(set) var logLines: [String] = []
    @Published private(set) var lastError: String?
    @Published private(set) var micLevel: Float = 0
    @Published private(set) var systemLevel: Float = 0
    @Published private(set) var bgmLevel: Float = 0
    @Published private(set) var liveTargets: [String] = []
    /// Processed microphone played to the output device. Not saved: it can feed back through speakers.
    @Published private(set) var isMonitoring = false
    /// Width / height of the camera picture (for the frameless camera's handle in the preview).
    @Published private(set) var cameraAspect: CGFloat = 16.0 / 9.0

    @Published private(set) var cameras: [DeviceInfo] = []
    @Published private(set) var microphones: [DeviceInfo] = []
    @Published private(set) var displays: [DisplayInfo] = []

    let settings: SettingsStore
    let chat: ChatHub
    let preview = PreviewSink()
    let bgm: BGMPlayer

    private let mixer = AudioMixer()
    private let camera = CameraSource()
    private let mic: MicSource
    private let screen: ScreenSource
    private let overlay = CommentOverlayRenderer()
    private let pipeline: VideoPipeline
    private let streamer: FFmpegStreamer
    private let monitor: AudioMonitor
    private let idlePump: AudioIdlePump
    private var cancellables = Set<AnyCancellable>()
    private var screenTask: Task<Void, Never>?
    private var meterTimer: Timer?
    private var bootstrapped = false
    /// Destinations of the current session, used to explain ffmpeg errors.
    private var diagnosticTargets: [StreamDiagnostics.Target] = []
    private var destinationFailures: [String] = []

    init(settings: SettingsStore, chat: ChatHub) {
        self.settings = settings
        self.chat = chat
        mic = MicSource(sink: mixer.mic)
        bgm = BGMPlayer(sink: mixer.bgm)
        screen = ScreenSource(audioSink: mixer.system)
        pipeline = VideoPipeline(camera: camera, screen: screen, overlay: overlay)
        let pipeline = self.pipeline
        streamer = FFmpegStreamer(mixer: mixer, frameProvider: { pipeline.latest() })
        pipeline.onFrame = { [preview] pb in preview.enqueue(pb) }
        monitor = AudioMonitor(source: mixer.monitor)
        let streamer = self.streamer
        idlePump = AudioIdlePump(mixer: mixer, isStreaming: { streamer.isRunning })
    }

    func bootstrap() {
        guard !bootstrapped else { return }
        bootstrapped = true

        let report: (String) -> Void = { [weak self] msg in
            Task { @MainActor in self?.lastError = msg }
        }
        camera.onError = report
        mic.onError = report
        screen.onError = report
        monitor.onError = report

        streamer.onStats = { [weak self] s in Task { @MainActor in self?.stats = s } }
        streamer.onLog = { [weak self] s in
            Task { @MainActor in
                guard let self else { return }
                self.logLines.append(s)
                if self.logLines.count > 200 { self.logLines.removeFirst(self.logLines.count - 200) }
                // One destination failed while the others keep streaming: say which one and why.
                if self.isLive, let msg = StreamDiagnostics.explain(s, targets: self.diagnosticTargets) {
                    self.reportDestinationFailure(msg)
                }
            }
        }
        streamer.onExit = { [weak self] code, tail in
            Task { @MainActor in
                guard let self else { return }
                let wasLive = self.isLive
                self.isLive = false
                self.liveSince = nil
                self.liveTargets = []
                if wasLive && code != 0 && code != 255 {
                    var reasons = self.destinationFailures
                    for r in StreamDiagnostics.explainAll(tail.components(separatedBy: "\n"),
                                                          targets: self.diagnosticTargets) where !reasons.contains(r) {
                        reasons.append(r)
                    }
                    if reasons.isEmpty {
                        self.lastError = "配信が停止しました (ffmpeg 終了コード \(code))\n\(tail)"
                    } else {
                        self.lastError = "配信を開始できませんでした。\n\n" + reasons.joined(separator: "\n\n")
                    }
                }
                self.destinationFailures = []
            }
        }

        chat.onMessagesChanged = { [overlay] msgs in overlay.update(messages: msgs) }
        chat.onSpotlightChanged = { [weak self, overlay] m in
            overlay.update(spotlight: m, duration: self?.settings.config.comments.spotlightDuration ?? 10)
        }

        // Visual settings apply instantly; device changes are debounced.
        settings.$config
            .sink { [weak self] c in self?.applyVisual(c) }
            .store(in: &cancellables)
        settings.$config
            .debounce(for: .milliseconds(400), scheduler: RunLoop.main)
            .sink { [weak self] c in self?.applySources(c) }
            .store(in: &cancellables)

        overlay.start()
        pipeline.start()
        idlePump.start()
        refreshDevices()

        meterTimer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
            Task { @MainActor in
                guard let self else { return }
                self.micLevel = self.mixer.takeMicPeak()
                self.systemLevel = self.mixer.system.takePeak()
                self.bgmLevel = self.mixer.bgm.takePeak()
                if let a = self.camera.aspect, abs(a - self.cameraAspect) > 0.001 { self.cameraAspect = a }
            }
        }

        Task {
            _ = await AVCaptureDevice.requestAccess(for: .video)
            _ = await AVCaptureDevice.requestAccess(for: .audio)
            refreshDevices()
            applySources(settings.config)
        }

        if settings.config.chat.autoConnect { connectChat() }
    }

    func refreshDevices() {
        cameras = Devices.cameras()
        microphones = Devices.microphones()
        displays = Devices.displays()
    }

    private func applyVisual(_ c: StudioConfig) {
        pipeline.update(video: c.video, camera: c.camera)
        overlay.update(config: c.comments, canvas: CGSize(width: c.video.width, height: c.video.height))
        mixer.configure(c.audio)
        mixer.configureBGM(c.bgm)
        bgm.configure(c.bgm)
    }

    private func applySources(_ c: StudioConfig) {
        // Camera
        let needCamera = c.camera.enabled || c.video.background == .camera
        if needCamera { camera.start(deviceID: c.camera.deviceID) } else { camera.stop() }

        // Microphone
        if c.audio.micEnabled { mic.start(deviceID: c.audio.micDeviceID) } else { mic.stop() }

        // Screen / system audio
        let wanted = ScreenSource.Settings(
            displayID: c.video.displayID, width: c.video.width, height: c.video.height, fps: c.video.fps,
            showCursor: c.video.showCursor, captureVideo: c.video.background == .screen,
            captureAudio: c.audio.systemAudioEnabled)
        let needScreen = wanted.captureVideo || wanted.captureAudio
        if needScreen && screen.current != wanted {
            screenTask?.cancel()
            screenTask = Task { [screen] in await screen.start(wanted) }
        } else if !needScreen && screen.current != nil {
            screenTask = Task { [screen] in await screen.stop() }
        }
    }

    // MARK: Audio monitor

    func setMonitoring(_ on: Bool) {
        mixer.setMonitoring(on)
        if on { monitor.start() } else { monitor.stop() }
        isMonitoring = on && monitor.isRunning
        if !isMonitoring { mixer.setMonitoring(false) }
    }

    // MARK: Chat

    func connectChat() {
        chat.connect(config: settings.config.chat, youtubeAPIKey: settings.youtubeAPIKey)
    }

    func disconnectChat() {
        chat.disconnectAll()
    }

    func spotlight(_ m: ChatMessage?) {
        chat.setSpotlight(m, duration: settings.config.comments.spotlightDuration)
    }

    // MARK: Live

    func toggleLive() {
        isLive ? stopLive() : startLive()
    }

    func startLive() {
        lastError = nil
        let c = settings.config
        guard let ffmpeg = FFmpegStreamer.findFFmpeg(preferred: c.ffmpegPath) else {
            lastError = "ffmpeg が見つかりません。ターミナルで `brew install ffmpeg` を実行するか、設定 → 詳細 でパスを指定してください。"
            return
        }
        var outputs: [FFmpegStreamer.Output] = []
        var targets: [StreamDiagnostics.Target] = []
        var secrets: [String] = []
        for p in Platform.allCases {
            let d = c.destination(p)
            guard d.enabled else { continue }
            let key = (settings.streamKeys[p] ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            switch StreamKeyCheck.check(key, for: p) {
            case .empty:
                lastError = "\(p.displayName) のストリームキーが未設定です（設定 → 配信先）"
                return
            case .invalid(let why):
                lastError = "\(p.displayName) のストリームキーが正しくありません: \(why)"
                return
            case .ok, .warning:
                break
            }
            var server = d.serverURL.trimmingCharacters(in: .whitespacesAndNewlines)
            while server.hasSuffix("/") { server.removeLast() }
            outputs.append(.init(label: p.displayName, url: "\(server)/\(key)", format: "flv"))
            targets.append(.init(label: p.displayName, server: server))
            secrets.append(key)
        }
        if c.recording.enabled {
            let f = DateFormatter()
            f.dateFormat = "yyyy-MM-dd HH-mm-ss"
            let path = (c.recording.folder as NSString).appendingPathComponent("BroadC4ster \(f.string(from: Date())).mkv")
            try? FileManager.default.createDirectory(atPath: c.recording.folder, withIntermediateDirectories: true)
            outputs.append(.init(label: "録画", url: path, format: "matroska"))
        }
        guard !outputs.isEmpty else {
            lastError = "配信先が1つも有効になっていません（設定 → 配信先）"
            return
        }

        do {
            diagnosticTargets = targets
            destinationFailures = []
            try streamer.start(.init(ffmpegPath: ffmpeg, video: c.video, outputs: outputs, secrets: secrets))
            isLive = true
            liveSince = Date()
            liveTargets = outputs.map(\.label)
            if c.bgm.followLive && !bgm.isPlaying { bgm.resume() }
            stats = ""
            logLines = []
        } catch {
            lastError = "配信を開始できません: \(error.localizedDescription)"
        }
    }

    private func reportDestinationFailure(_ msg: String) {
        guard !destinationFailures.contains(msg) else { return }
        destinationFailures.append(msg)
        lastError = destinationFailures.joined(separator: "\n\n")
            + (liveTargets.count > 1 ? "\n\n（ほかの配信先への送信は続いています）" : "")
    }

    func stopLive() {
        streamer.stop()
        if settings.config.bgm.followLive { bgm.stop() }
        isLive = false
        liveSince = nil
        liveTargets = []
    }

    func shutdown() {
        monitor.stop()
        streamer.stop()
        bgm.stop()
        chat.disconnectAll()
    }

    func clearError() { lastError = nil }

    // MARK: Preview interaction

    func moveCamera(toNormalized p: CGPoint) {
        settings.config.camera.centerX = min(1, max(0, p.x))
        settings.config.camera.centerY = min(1, max(0, p.y))
    }
}
