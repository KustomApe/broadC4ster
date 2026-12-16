import AVFoundation
import Combine

/// Plays the BGM playlist. The music is heard locally through an AVAudioEngine (at the monitor
/// volume) and the same audio is tapped, at 48 kHz stereo, into the stream mixer's BGM buffer.
///
/// Playback is gapless: the next track is always scheduled on the player right behind the
/// current one, so a track change (or a loop of the same track) has no silence between them.
@MainActor
final class BGMPlayer: ObservableObject {
    @Published private(set) var isPlaying = false
    /// Path of the loaded track (playing or paused); nil when stopped.
    @Published private(set) var currentPath: String?
    @Published private(set) var position: Double = 0
    @Published private(set) var duration: Double = 0
    @Published private(set) var lastError: String?

    var currentTitle: String { currentPath.map(Self.title) ?? "" }

    static func title(_ path: String) -> String {
        ((path as NSString).lastPathComponent as NSString).deletingPathExtension
    }

    /// One file region scheduled on the player.
    private struct Segment {
        let path: String
        let file: AVAudioFile
        /// Where the segment begins on the player's timeline (frames since the player was last started).
        let playerStart: AVAudioFramePosition
        /// First frame of the file that is played.
        let fileStart: AVAudioFramePosition
        let frames: AVAudioFramePosition
        var playerEnd: AVAudioFramePosition { playerStart + frames }
        var rate: Double { file.processingFormat.sampleRate }
    }

    private let engine = AVAudioEngine()
    private let node = AVAudioPlayerNode()
    /// Converts any file format to 48 kHz stereo; the stream tap sits on its output.
    private let bus = AVAudioMixerNode()
    private var nodeFormat: AVAudioFormat?
    /// The playing segment first, then the one queued behind it (if any).
    private var segments: [Segment] = []
    /// Next track whose format differs from the player's; it is loaded once the current one ends.
    private var pendingSwitch: String?
    private var config = BGMConfig()
    private var history: [String] = []
    /// Tracks still to come in this shuffle round.
    private var shuffleQueue: [String] = []
    private var timer: Timer?
    private var configObserver: NSObjectProtocol?

    init(sink: AudioRingBuffer) {
        engine.attach(node)
        engine.attach(bus)
        let streamFormat = AVAudioFormat(standardFormatWithSampleRate: Double(AudioFormat.sampleRate), channels: 2)!
        engine.connect(bus, to: engine.mainMixerNode, format: streamFormat)
        Self.installTap(on: bus, format: streamFormat, sink: sink)

        // The engine stops when the output device changes; pick up where it left off.
        configObserver = NotificationCenter.default.addObserver(
            forName: .AVAudioEngineConfigurationChange, object: engine, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.reloadCurrent() }
        }
    }

    // MARK: Settings

    func configure(_ c: BGMConfig) {
        let old = config
        config = c
        engine.mainMixerNode.outputVolume = Float(c.monitorVolume)
        guard let p = currentPath else { return }
        if !c.tracks.contains(p) {
            // A track removed from the playlist stops playing.
            stop()
        } else if c.tracks != old.tracks || c.repeatMode != old.repeatMode || c.shuffle != old.shuffle {
            // What comes next may have changed: queue it again.
            if c.shuffle != old.shuffle { shuffleQueue = [] }
            reloadCurrent()
        }
    }

    // MARK: Transport

    func play(path: String) {
        if config.shuffle && shuffleQueue.isEmpty {
            shuffleQueue = config.tracks.filter { $0 != path }.shuffled()
        }
        load(path, at: 0, autoplay: true)
    }

    func togglePlay() {
        if isPlaying { pause() } else { resume() }
    }

    func resume() {
        guard !segments.isEmpty else {
            if let first = firstTrack() { play(path: first) }
            return
        }
        guard startEngineIfNeeded() else { return }
        node.play()
        isPlaying = true
        startTimer()
    }

    func pause() {
        tick()
        node.pause()
        isPlaying = false
        stopTimer()
    }

    func stop() {
        node.stop()
        segments = []
        pendingSwitch = nil
        currentPath = nil
        isPlaying = false
        position = 0
        duration = 0
        stopTimer()
    }

    func next() {
        guard let p = nextTrack(after: currentPath, wrap: true) else { stop(); return }
        play(path: p)
    }

    /// Back to the start of the track, or to the previous one when near the start.
    func previous() {
        tick()
        if position > 3, let p = currentPath {
            load(p, at: 0, autoplay: isPlaying, recordHistory: false)
            return
        }
        if config.shuffle, history.count >= 2 {
            history.removeLast()
            play(path: history.removeLast())
            return
        }
        let tracks = config.tracks
        guard !tracks.isEmpty else { return }
        let i = currentPath.flatMap { tracks.firstIndex(of: $0) } ?? 0
        play(path: tracks[(i - 1 + tracks.count) % tracks.count])
    }

    func seek(to seconds: Double) {
        guard let p = currentPath else { return }
        load(p, at: seconds, autoplay: isPlaying, recordHistory: false)
    }

    // MARK: Playlist order

    private func firstTrack() -> String? {
        guard !config.tracks.isEmpty else { return nil }
        guard config.shuffle else { return config.tracks.first }
        shuffleQueue = config.tracks.shuffled()
        return shuffleQueue.removeFirst()
    }

    private func nextTrack(after path: String?, wrap: Bool) -> String? {
        let tracks = config.tracks
        guard !tracks.isEmpty else { return nil }
        if config.shuffle {
            // Each track plays once per round, in random order.
            shuffleQueue.removeAll { !tracks.contains($0) || $0 == path }
            if shuffleQueue.isEmpty {
                guard wrap else { return nil }
                shuffleQueue = tracks.filter { $0 != path }.shuffled()
            }
            return shuffleQueue.isEmpty ? tracks.first : shuffleQueue.removeFirst()
        }
        guard let path, let i = tracks.firstIndex(of: path) else { return tracks.first }
        if i + 1 < tracks.count { return tracks[i + 1] }
        return wrap ? tracks.first : nil
    }

    /// The track that follows `path` under the current repeat mode.
    private func following(_ path: String) -> String? {
        switch config.repeatMode {
        case .one: return path
        case .all: return nextTrack(after: path, wrap: true)
        case .off: return nextTrack(after: path, wrap: false)
        }
    }

    // MARK: Scheduling

    private func open(_ path: String) -> AVAudioFile? {
        do {
            return try AVAudioFile(forReading: URL(fileURLWithPath: path))
        } catch {
            lastError = "BGM を開けません: \(Self.title(path))"
            return nil
        }
    }

    /// Replaces playback with `path` from `seconds`, then queues what follows it.
    private func load(_ path: String, at seconds: Double, autoplay: Bool, recordHistory: Bool = true, attempts: Int = 0) {
        node.stop()  // also resets the player's timeline to 0
        segments = []
        pendingSwitch = nil

        guard let f = open(path) else {
            // Skip unreadable files, but give up after trying every track once.
            if autoplay, attempts < config.tracks.count, let n = following(path), n != path {
                load(n, at: 0, autoplay: true, attempts: attempts + 1)
            } else {
                stop()
            }
            return
        }
        lastError = nil

        if nodeFormat != f.processingFormat {
            engine.disconnectNodeOutput(node)
            engine.connect(node, to: bus, format: f.processingFormat)
            nodeFormat = f.processingFormat
        }
        guard startEngineIfNeeded() else { stop(); return }

        let rate = f.processingFormat.sampleRate
        let start = min(max(0, AVAudioFramePosition(seconds * rate)), max(0, f.length - 1))
        let seg = Segment(path: path, file: f, playerStart: 0, fileStart: start, frames: max(1, f.length - start))
        schedule(seg)
        becomeCurrent(seg, recordHistory: recordHistory)
        queueFollowing()

        if autoplay {
            node.play()
            isPlaying = true
            startTimer()
        } else {
            isPlaying = false
            stopTimer()
        }
    }

    private func schedule(_ seg: Segment) {
        node.scheduleSegment(seg.file, startingFrame: seg.fileStart, frameCount: AVAudioFrameCount(seg.frames),
                             at: nil, completionHandler: nil)
        segments.append(seg)
    }

    /// Schedules the track after the last queued segment right behind it, when the player can
    /// play it without being reconnected; otherwise remembers it for after the current one ends.
    private func queueFollowing() {
        guard let last = segments.last, segments.count == 1 else { return }
        var candidate = following(last.path)
        var tries = 0
        while let path = candidate, tries < max(1, config.tracks.count) {
            tries += 1
            // A fresh file object even for the same track: each has its own read position.
            guard let f = open(path) else { candidate = following(path); continue }
            if f.processingFormat == nodeFormat {
                schedule(Segment(path: path, file: f, playerStart: last.playerEnd, fileStart: 0, frames: max(1, f.length)))
            } else {
                pendingSwitch = path
            }
            return
        }
    }

    private func becomeCurrent(_ seg: Segment, recordHistory: Bool = true) {
        currentPath = seg.path
        duration = Double(seg.file.length) / seg.rate
        position = Double(seg.fileStart) / seg.rate
        if recordHistory {
            history.append(seg.path)
            if history.count > 100 { history.removeFirst(history.count - 100) }
        }
    }

    /// Updates the position, moves on to the queued segment, and handles the end of playback.
    private func tick() {
        guard let first = segments.first,
              let nt = node.lastRenderTime, let pt = node.playerTime(forNodeTime: nt) else { return }
        let t = pt.sampleTime
        if segments.count > 1, t >= segments[1].playerStart {
            segments.removeFirst()
            becomeCurrent(segments[0])
            queueFollowing()
        }
        let seg = segments.first ?? first
        if t >= seg.playerEnd && segments.count == 1 {
            // Nothing queued behind it: either a track that needs reconnecting, or the end.
            if let p = pendingSwitch { load(p, at: 0, autoplay: isPlaying) } else { stop() }
            return
        }
        position = min(duration, Double(seg.fileStart + max(0, t - seg.playerStart)) / seg.rate)
    }

    private func reloadCurrent() {
        guard let p = currentPath else { return }
        tick()
        load(p, at: position, autoplay: isPlaying, recordHistory: false)
    }

    @discardableResult
    private func startEngineIfNeeded() -> Bool {
        guard !engine.isRunning else { return true }
        do {
            engine.prepare()
            try engine.start()
            return true
        } catch {
            lastError = "オーディオ出力を開始できません: \(error.localizedDescription)"
            return false
        }
    }

    private func startTimer() {
        guard timer == nil else { return }
        timer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
            MainActor.assumeIsolated { self?.tick() }
        }
    }

    private func stopTimer() {
        timer?.invalidate()
        timer = nil
    }

    // The tap runs on an audio thread, so its closure is built outside the main actor.
    private nonisolated static func installTap(on node: AVAudioNode, format: AVAudioFormat, sink: AudioRingBuffer) {
        node.installTap(onBus: 0, bufferSize: 4_800, format: format) { @Sendable buffer, _ in
            guard let ch = buffer.floatChannelData else { return }
            let n = Int(buffer.frameLength)
            let channels = Int(buffer.format.channelCount)
            guard n > 0, channels > 0 else { return }
            var out = [Float](repeating: 0, count: n * 2)
            let l = ch[0], r = channels > 1 ? ch[1] : ch[0]
            for i in 0..<n {
                out[i * 2] = l[i]
                out[i * 2 + 1] = r[i]
            }
            sink.write(out)
        }
    }
}
