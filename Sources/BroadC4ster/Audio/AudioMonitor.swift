import AVFoundation
import QuartzCore

/// Plays the processed microphone to the default output device so the streamer can hear their effects.
final class AudioMonitor: @unchecked Sendable {
    private let source: AudioRingBuffer
    private var engine: AVAudioEngine?
    var onError: ((String) -> Void)?

    init(source: AudioRingBuffer) {
        self.source = source
    }

    var isRunning: Bool { engine?.isRunning == true }

    func start() {
        guard engine == nil else { return }
        let engine = AVAudioEngine()
        guard let format = AVAudioFormat(standardFormatWithSampleRate: Double(AudioFormat.sampleRate),
                                         channels: AVAudioChannelCount(AudioFormat.channels)) else { return }
        let source = self.source
        let node = AVAudioSourceNode(format: format) { _, _, frameCount, ablPtr in
            let frames = Int(frameCount)
            let interleaved = source.read(frames: frames)
            let abl = UnsafeMutableAudioBufferListPointer(ablPtr)
            for (ch, buffer) in abl.enumerated() {
                guard let dst = buffer.mData?.assumingMemoryBound(to: Float.self) else { continue }
                let c = min(ch, 1)
                for f in 0..<frames { dst[f] = interleaved[f * 2 + c] }
            }
            return noErr
        }
        engine.attach(node)
        engine.connect(node, to: engine.mainMixerNode, format: format)
        do {
            try engine.start()
            self.engine = engine
        } catch {
            onError?("モニター音声を再生できません: \(error.localizedDescription)")
        }
    }

    func stop() {
        engine?.stop()
        engine = nil
    }
}

/// Drives AudioMixer at real time while the streamer is not, so meters, effects and the monitor
/// keep working off-air and stale microphone audio does not pile up before going live.
final class AudioIdlePump: @unchecked Sendable {
    private let mixer: AudioMixer
    private let isStreaming: () -> Bool
    private let queue = DispatchQueue(label: "broadc4ster.audio.idle", qos: .userInitiated)
    private var timer: DispatchSourceTimer?
    private var t0: CFTimeInterval?
    private var sent = 0

    init(mixer: AudioMixer, isStreaming: @escaping () -> Bool) {
        self.mixer = mixer
        self.isStreaming = isStreaming
    }

    func start() {
        guard timer == nil else { return }
        let t = DispatchSource.makeTimerSource(flags: .strict, queue: queue)
        t.schedule(deadline: .now(), repeating: .milliseconds(10), leeway: .milliseconds(2))
        t.setEventHandler { [weak self] in self?.tick() }
        t.resume()
        timer = t
    }

    private func tick() {
        if isStreaming() { t0 = nil; return }
        let now = CACurrentMediaTime()
        guard let start = t0 else { t0 = now; sent = 0; return }
        var due = Int((now - start) * Double(AudioFormat.sampleRate)) - sent
        // After a stall (e.g. sleep) resync instead of rendering a burst.
        if due > AudioFormat.sampleRate / 5 { t0 = now; sent = 0; due = 480 }
        guard due > 0 else { return }
        _ = mixer.render(frames: due)
        sent += due
    }
}
