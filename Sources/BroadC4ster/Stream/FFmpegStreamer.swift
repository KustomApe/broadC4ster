import CoreVideo
import Foundation
import QuartzCore

/// Sends composed frames and mixed audio to one ffmpeg process, which encodes once
/// (VideoToolbox H.264 + AAC) and fans out to every destination with the tee muxer.
///
/// Video goes in on stdin as raw BGRA, audio through a named pipe as f32le.
/// Both writers count frames/samples against the same clock origin, so ffmpeg's
/// timestamps (derived from counts) stay in sync.
final class FFmpegStreamer: @unchecked Sendable {
    struct Output {
        let label: String
        let url: String
        let format: String   // "flv" or "matroska"
    }

    struct Parameters {
        let ffmpegPath: String
        let video: VideoConfig
        let outputs: [Output]
        let secrets: [String]   // masked in logs
    }

    var onLog: ((String) -> Void)?
    var onStats: ((String) -> Void)?
    var onExit: ((Int32, String) -> Void)?

    private let frameProvider: () -> CVPixelBuffer?
    private let mixer: AudioMixer
    private var process: Process?
    private var fifoPath: String?
    private var videoFD: Int32 = -1
    private var audioFD: Int32 = -1
    private let videoQueue = DispatchQueue(label: "broadc4ster.ffmpeg.video", qos: .userInitiated)
    private let audioQueue = DispatchQueue(label: "broadc4ster.ffmpeg.audio", qos: .userInitiated)
    private var videoTimer: DispatchSourceTimer?
    private var audioTimer: DispatchSourceTimer?
    private let stateLock = NSLock()
    private var running = false
    private var secrets: [String] = []
    private var tailLog: [String] = []
    private var stderrBuffer = Data()

    init(mixer: AudioMixer, frameProvider: @escaping () -> CVPixelBuffer?) {
        self.mixer = mixer
        self.frameProvider = frameProvider
    }

    var isRunning: Bool {
        stateLock.lock(); defer { stateLock.unlock() }
        return running
    }

    static func findFFmpeg(preferred: String) -> String? {
        let candidates = [preferred, "/opt/homebrew/bin/ffmpeg", "/usr/local/bin/ffmpeg", "/usr/bin/ffmpeg",
                          Bundle.main.resourcePath.map { $0 + "/ffmpeg" } ?? ""]
        return candidates.first { !$0.isEmpty && FileManager.default.isExecutableFile(atPath: $0) }
    }

    /// Escapes a value for use inside ffmpeg's tee muxer slave list.
    static func teeEscape(_ s: String) -> String {
        var out = ""
        for ch in s {
            if ch == "\\" || ch == "|" || ch == "'" || ch == "[" || ch == "]" { out.append("\\") }
            out.append(ch)
        }
        return out
    }

    static func arguments(fifo: String, video v: VideoConfig, outputs: [Output]) -> [String] {
        let gop = v.fps * 2
        var args = [
            "-hide_banner", "-loglevel", "warning", "-stats", "-stats_period", "1",
            "-f", "rawvideo", "-pix_fmt", "bgra", "-video_size", "\(v.width)x\(v.height)",
            "-framerate", "\(v.fps)", "-i", "pipe:0",
            "-f", "f32le", "-ar", "\(AudioFormat.sampleRate)", "-ac", "\(AudioFormat.channels)",
            "-i", fifo,
            "-map", "0:v:0", "-map", "1:a:0",
        ]
        if v.encoder == "libx264" {
            args += ["-c:v", "libx264", "-preset", "veryfast", "-tune", "zerolatency",
                     "-x264-params", "nal-hrd=cbr"]
        } else {
            args += ["-c:v", "h264_videotoolbox", "-realtime", "1", "-allow_sw", "1", "-profile:v", "high"]
        }
        args += [
            "-pix_fmt", "yuv420p",
            "-b:v", "\(v.bitrateKbps)k", "-maxrate", "\(v.bitrateKbps)k", "-bufsize", "\(v.bitrateKbps * 2)k",
            "-g", "\(gop)", "-keyint_min", "\(gop)",
            "-force_key_frames", "expr:gte(t,n_forced*2)",
            "-c:a", "aac", "-b:a", "\(v.audioBitrateKbps)k", "-ar", "\(AudioFormat.sampleRate)", "-ac", "2",
            "-flags", "+global_header",
            "-f", "tee", "-use_fifo", "1",
        ]
        let slaves = outputs.map { o -> String in
            var opts = "f=\(o.format):onfail=ignore"
            if o.format == "flv" { opts += ":flvflags=no_duration_filesize" }
            return "[\(opts)]\(teeEscape(o.url))"
        }
        args.append(slaves.joined(separator: "|"))
        return args
    }

    func start(_ p: Parameters) throws {
        stop()
        secrets = p.secrets.filter { !$0.isEmpty }
        tailLog = []
        stderrBuffer = Data()

        let fifo = NSTemporaryDirectory() + "broadc4ster-audio-\(UUID().uuidString).pcm"
        guard mkfifo(fifo, 0o600) == 0 else {
            throw NSError(domain: "BroadC4ster", code: 1, userInfo: [NSLocalizedDescriptionKey: "音声パイプを作成できません"])
        }
        fifoPath = fifo

        let proc = Process()
        proc.executableURL = URL(fileURLWithPath: p.ffmpegPath)
        proc.arguments = Self.arguments(fifo: fifo, video: p.video, outputs: p.outputs)
        let stdin = Pipe()
        let stderr = Pipe()
        proc.standardInput = stdin
        proc.standardOutput = FileHandle.nullDevice
        proc.standardError = stderr

        stderr.fileHandleForReading.readabilityHandler = { [weak self] h in
            let d = h.availableData
            guard !d.isEmpty else { h.readabilityHandler = nil; return }
            self?.consumeStderr(d)
        }
        proc.terminationHandler = { [weak self] pr in
            guard let self else { return }
            let tail = self.tailLog.suffix(8).joined(separator: "\n")
            self.teardown()
            self.onExit?(pr.terminationStatus, tail)
        }

        try proc.run()
        process = proc
        videoFD = stdin.fileHandleForWriting.fileDescriptor
        stateLock.lock(); running = true; stateLock.unlock()

        let t0 = CACurrentMediaTime()
        startVideoWriter(t0: t0, video: p.video, fd: videoFD)
        startAudioWriter(t0: t0, fifo: fifo)
    }

    /// Graceful stop: closing both inputs makes ffmpeg flush and exit.
    func stop() {
        guard isRunning || process != nil else { return }
        stateLock.lock(); running = false; stateLock.unlock()
        videoTimer?.cancel(); videoTimer = nil
        audioTimer?.cancel(); audioTimer = nil
        // Unblock an audio writer that is still waiting in open().
        if let fifo = fifoPath {
            let rfd = open(fifo, O_RDONLY | O_NONBLOCK)
            if rfd >= 0 { close(rfd) }
        }
        let proc = process
        videoQueue.async { [self] in
            if videoFD >= 0 { close(videoFD); videoFD = -1 }
        }
        audioQueue.async { [self] in
            if audioFD >= 0 { close(audioFD); audioFD = -1 }
        }
        DispatchQueue.global().asyncAfter(deadline: .now() + 4) {
            if let proc, proc.isRunning { proc.terminate() }
        }
    }

    private func teardown() {
        stateLock.lock(); running = false; stateLock.unlock()
        videoTimer?.cancel(); videoTimer = nil
        audioTimer?.cancel(); audioTimer = nil
        if let fifo = fifoPath {
            let rfd = open(fifo, O_RDONLY | O_NONBLOCK)
            if rfd >= 0 { close(rfd) }
            unlink(fifo)
        }
        fifoPath = nil
        process = nil
    }

    // MARK: writers

    private static func writeAll(_ fd: Int32, _ ptr: UnsafeRawPointer, _ count: Int) -> Bool {
        var off = 0
        while off < count {
            let n = write(fd, ptr + off, count - off)
            if n < 0 {
                if errno == EINTR { continue }
                return false
            }
            off += n
        }
        return true
    }

    private func startVideoWriter(t0: CFTimeInterval, video: VideoConfig, fd: Int32) {
        let fps = Double(video.fps)
        let rowBytes = video.width * 4
        var scratch = [UInt8](repeating: 0, count: rowBytes * video.height)
        var sent: Int64 = 0

        let t = DispatchSource.makeTimerSource(flags: .strict, queue: videoQueue)
        t.schedule(deadline: .now(), repeating: 1.0 / fps / 2, leeway: .milliseconds(1))
        t.setEventHandler { [weak self] in
            guard let self, self.isRunning, self.videoFD >= 0 else { return }
            let due = Int64((CACurrentMediaTime() - t0) * fps) + 1 - sent
            guard due > 0 else { return }

            if let pb = self.frameProvider(),
               CVPixelBufferGetWidth(pb) == video.width, CVPixelBufferGetHeight(pb) == video.height {
                CVPixelBufferLockBaseAddress(pb, .readOnly)
                if let base = CVPixelBufferGetBaseAddress(pb) {
                    let bpr = CVPixelBufferGetBytesPerRow(pb)
                    scratch.withUnsafeMutableBytes { dst in
                        for row in 0..<video.height {
                            memcpy(dst.baseAddress! + row * rowBytes, base + row * bpr, rowBytes)
                        }
                    }
                }
                CVPixelBufferUnlockBaseAddress(pb, .readOnly)
            }
            // Duplicate the latest frame when behind so the frame count tracks wall-clock time.
            for _ in 0..<due {
                let ok = scratch.withUnsafeBytes { Self.writeAll(self.videoFD, $0.baseAddress!, $0.count) }
                if !ok { return }
            }
            sent += due
        }
        t.resume()
        videoTimer = t
    }

    private func startAudioWriter(t0: CFTimeInterval, fifo: String) {
        audioQueue.async { [weak self] in
            guard let self else { return }
            // Blocks until ffmpeg opens the pipe for reading.
            let fd = open(fifo, O_WRONLY)
            guard fd >= 0 else { return }
            guard self.isRunning else { close(fd); return }
            self.audioFD = fd
            var sent: Int64 = 0
            let rate = Double(AudioFormat.sampleRate)

            let t = DispatchSource.makeTimerSource(flags: .strict, queue: self.audioQueue)
            t.schedule(deadline: .now(), repeating: .milliseconds(10), leeway: .milliseconds(2))
            t.setEventHandler { [weak self] in
                guard let self, self.isRunning, self.audioFD >= 0 else { return }
                let due = Int((CACurrentMediaTime() - t0) * rate) - Int(sent)
                guard due > 0 else { return }
                let samples = self.mixer.render(frames: due)
                let ok = samples.withUnsafeBytes { Self.writeAll(self.audioFD, $0.baseAddress!, $0.count) }
                if ok { sent += Int64(due) }
            }
            t.resume()
            self.audioTimer = t
        }
    }

    // MARK: logging

    private func mask(_ s: String) -> String {
        var out = s
        for secret in secrets { out = out.replacingOccurrences(of: secret, with: "••••") }
        return out
    }

    private func consumeStderr(_ d: Data) {
        stderrBuffer.append(d)
        while let idx = stderrBuffer.firstIndex(where: { $0 == 0x0A || $0 == 0x0D }) {
            let lineData = stderrBuffer[stderrBuffer.startIndex..<idx]
            stderrBuffer.removeSubrange(stderrBuffer.startIndex...idx)
            guard let line = String(data: lineData, encoding: .utf8)?.trimmingCharacters(in: .whitespaces),
                  !line.isEmpty else { continue }
            let masked = mask(line)
            if masked.hasPrefix("frame=") || masked.contains(" speed=") {
                onStats?(masked)
            } else {
                tailLog.append(masked)
                if tailLog.count > 50 { tailLog.removeFirst(tailLog.count - 50) }
                onLog?(masked)
            }
        }
    }
}
