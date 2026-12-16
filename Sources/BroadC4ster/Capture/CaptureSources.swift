import AVFoundation
import CoreImage
import ScreenCaptureKit
import Vision

struct DeviceInfo: Identifiable, Hashable {
    let id: String
    let name: String
}

struct DisplayInfo: Identifiable, Hashable {
    let id: UInt32
    let name: String
}

enum Devices {
    static func cameras() -> [DeviceInfo] {
        AVCaptureDevice.DiscoverySession(
            deviceTypes: [.builtInWideAngleCamera, .external, .continuityCamera, .deskViewCamera],
            mediaType: .video, position: .unspecified
        ).devices.map { DeviceInfo(id: $0.uniqueID, name: $0.localizedName) }
    }

    static func microphones() -> [DeviceInfo] {
        AVCaptureDevice.DiscoverySession(
            deviceTypes: [.microphone, .external], mediaType: .audio, position: .unspecified
        ).devices.map { DeviceInfo(id: $0.uniqueID, name: $0.localizedName) }
    }

    @MainActor
    static func displays() -> [DisplayInfo] {
        NSScreen.screens.compactMap { screen in
            guard let n = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber else { return nil }
            return DisplayInfo(id: n.uint32Value, name: screen.localizedName)
        }
    }
}

/// Holds the most recent frame of a video source.
final class LatestImage: @unchecked Sendable {
    private let lock = NSLock()
    private var image: CIImage?
    func set(_ i: CIImage?) { lock.lock(); image = i; lock.unlock() }
    func get() -> CIImage? { lock.lock(); defer { lock.unlock() }; return image }
}

// MARK: - Camera

/// A camera frame and, when background removal is on, the person mask made from that same frame.
struct CameraFrame {
    let image: CIImage
    /// Grayscale mask (white = person) at its own resolution; nil when segmentation is off or failed.
    let mask: CIImage?
}

final class LatestCameraFrame: @unchecked Sendable {
    private let lock = NSLock()
    private var frame: CameraFrame?
    func set(_ f: CameraFrame?) { lock.lock(); frame = f; lock.unlock() }
    func get() -> CameraFrame? { lock.lock(); defer { lock.unlock() }; return frame }
}

final class CameraSource: NSObject, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
    let latest = LatestCameraFrame()
    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "broadc4ster.camera")
    private(set) var activeDeviceID: String?
    var onError: ((String) -> Void)?

    private let segLock = NSLock()
    private var segmentation: SegmentationQuality?
    // Used only on `queue`. The sequence handler smooths the mask across frames.
    private var sequenceHandler = VNSequenceRequestHandler()
    private var request: VNGeneratePersonSegmentationRequest?

    /// Turns person segmentation on (with a quality) or off (nil).
    func setSegmentation(_ quality: SegmentationQuality?) {
        segLock.lock(); segmentation = quality; segLock.unlock()
    }

    /// Width / height of the latest camera frame.
    var aspect: CGFloat? {
        guard let e = latest.get()?.image.extent, e.height > 0 else { return nil }
        return e.width / e.height
    }

    /// Starts (or switches) the camera. An empty id selects the default camera.
    func start(deviceID: String) {
        queue.async { [self] in
            let device = AVCaptureDevice(uniqueID: deviceID) ?? AVCaptureDevice.default(for: .video)
            guard let device else { onError?("カメラが見つかりません"); return }
            if activeDeviceID == device.uniqueID && session.isRunning { return }

            session.beginConfiguration()
            session.inputs.forEach { session.removeInput($0) }
            session.outputs.forEach { session.removeOutput($0) }
            session.sessionPreset = .high
            do {
                let input = try AVCaptureDeviceInput(device: device)
                if session.canAddInput(input) { session.addInput(input) }
            } catch {
                session.commitConfiguration()
                onError?("カメラを開けません: \(error.localizedDescription)")
                return
            }
            let output = AVCaptureVideoDataOutput()
            output.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
            output.alwaysDiscardsLateVideoFrames = true
            output.setSampleBufferDelegate(self, queue: queue)
            if session.canAddOutput(output) { session.addOutput(output) }
            session.commitConfiguration()
            activeDeviceID = device.uniqueID
            if !session.isRunning { session.startRunning() }
        }
    }

    func stop() {
        queue.async { [self] in
            if session.isRunning { session.stopRunning() }
            activeDeviceID = nil
            latest.set(nil)
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        guard let pb = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
        segLock.lock(); let quality = segmentation; segLock.unlock()
        let mask = quality.flatMap { personMask(pb, quality: $0) }
        latest.set(CameraFrame(image: CIImage(cvPixelBuffer: pb), mask: mask))
    }

    private func personMask(_ pb: CVPixelBuffer, quality: SegmentationQuality) -> CIImage? {
        let level: VNGeneratePersonSegmentationRequest.QualityLevel
        switch quality {
        case .fast: level = .fast
        case .balanced: level = .balanced
        case .accurate: level = .accurate
        }
        if request == nil || request?.qualityLevel != level {
            let r = VNGeneratePersonSegmentationRequest()
            r.qualityLevel = level
            r.outputPixelFormat = kCVPixelFormatType_OneComponent8
            request = r
            sequenceHandler = VNSequenceRequestHandler()
        }
        guard let request else { return nil }
        do {
            try sequenceHandler.perform([request], on: pb)
        } catch {
            return nil
        }
        guard let out = request.results?.first?.pixelBuffer, let copy = Self.copy(out) else { return nil }
        return CIImage(cvPixelBuffer: copy)
    }

    /// Vision may reuse its output buffer, so the mask is copied to stay paired with its frame.
    private static func copy(_ src: CVPixelBuffer) -> CVPixelBuffer? {
        let w = CVPixelBufferGetWidth(src), h = CVPixelBufferGetHeight(src)
        var dst: CVPixelBuffer?
        let attrs = [kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any]] as CFDictionary
        guard CVPixelBufferCreate(nil, w, h, CVPixelBufferGetPixelFormatType(src), attrs, &dst) == kCVReturnSuccess,
              let dst else { return nil }
        CVPixelBufferLockBaseAddress(src, .readOnly)
        CVPixelBufferLockBaseAddress(dst, [])
        defer {
            CVPixelBufferUnlockBaseAddress(dst, [])
            CVPixelBufferUnlockBaseAddress(src, .readOnly)
        }
        guard let s = CVPixelBufferGetBaseAddress(src), let d = CVPixelBufferGetBaseAddress(dst) else { return nil }
        let sRow = CVPixelBufferGetBytesPerRow(src), dRow = CVPixelBufferGetBytesPerRow(dst)
        let n = min(sRow, dRow)
        for y in 0..<h { memcpy(d + y * dRow, s + y * sRow, n) }
        return dst
    }
}

// MARK: - Microphone

final class MicSource: NSObject, AVCaptureAudioDataOutputSampleBufferDelegate, @unchecked Sendable {
    private let session = AVCaptureSession()
    private let queue = DispatchQueue(label: "broadc4ster.mic")
    private let sink: AudioRingBuffer
    private(set) var activeDeviceID: String?
    var onError: ((String) -> Void)?

    init(sink: AudioRingBuffer) {
        self.sink = sink
    }

    func start(deviceID: String) {
        queue.async { [self] in
            let device = AVCaptureDevice(uniqueID: deviceID) ?? AVCaptureDevice.default(for: .audio)
            guard let device else { onError?("マイクが見つかりません"); return }
            if activeDeviceID == device.uniqueID && session.isRunning { return }

            session.beginConfiguration()
            session.inputs.forEach { session.removeInput($0) }
            session.outputs.forEach { session.removeOutput($0) }
            do {
                let input = try AVCaptureDeviceInput(device: device)
                if session.canAddInput(input) { session.addInput(input) }
            } catch {
                session.commitConfiguration()
                onError?("マイクを開けません: \(error.localizedDescription)")
                return
            }
            let output = AVCaptureAudioDataOutput()
            output.audioSettings = [
                AVFormatIDKey: kAudioFormatLinearPCM,
                AVSampleRateKey: AudioFormat.sampleRate,
                AVNumberOfChannelsKey: AudioFormat.channels,
                AVLinearPCMBitDepthKey: 32,
                AVLinearPCMIsFloatKey: true,
                AVLinearPCMIsNonInterleaved: false,
                AVLinearPCMIsBigEndianKey: false,
            ]
            output.setSampleBufferDelegate(self, queue: queue)
            if session.canAddOutput(output) { session.addOutput(output) }
            session.commitConfiguration()
            activeDeviceID = device.uniqueID
            sink.reset()
            if !session.isRunning { session.startRunning() }
        }
    }

    func stop() {
        queue.async { [self] in
            if session.isRunning { session.stopRunning() }
            activeDeviceID = nil
            sink.reset()
        }
    }

    func captureOutput(_ output: AVCaptureOutput, didOutput sampleBuffer: CMSampleBuffer, from connection: AVCaptureConnection) {
        if let samples = AudioExtract.stereoFloats(from: sampleBuffer) {
            sink.write(samples)
        }
    }
}

// MARK: - Screen + system audio (ScreenCaptureKit)

final class ScreenSource: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    struct Settings: Equatable {
        var displayID: UInt32
        var width: Int
        var height: Int
        var fps: Int
        var showCursor: Bool
        var captureVideo: Bool
        var captureAudio: Bool
    }

    let latest = LatestImage()
    private let audioSink: AudioRingBuffer
    private var stream: SCStream?
    private let videoQueue = DispatchQueue(label: "broadc4ster.screen.video")
    private let audioQueue = DispatchQueue(label: "broadc4ster.screen.audio")
    private(set) var current: Settings?
    var onError: ((String) -> Void)?

    init(audioSink: AudioRingBuffer) {
        self.audioSink = audioSink
    }

    func start(_ s: Settings) async {
        await stop()
        do {
            let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
            let display = content.displays.first { s.displayID != 0 && $0.displayID == s.displayID }
                ?? content.displays.first { $0.displayID == CGMainDisplayID() }
                ?? content.displays.first
            guard let display else { onError?("ディスプレイが見つかりません"); return }

            // Exclude this app so the preview window does not appear inside the stream (mirror tunnel).
            let me = content.applications.filter { $0.processID == ProcessInfo.processInfo.processIdentifier }
            let filter = SCContentFilter(display: display, excludingApplications: me, exceptingWindows: [])

            let config = SCStreamConfiguration()
            if s.captureVideo {
                // Capture at a resolution that matches the output aspect-fit size of the display.
                let scale = min(Double(s.width) / Double(display.width), Double(s.height) / Double(display.height))
                config.width = max(2, Int((Double(display.width) * scale).rounded()) & ~1)
                config.height = max(2, Int((Double(display.height) * scale).rounded()) & ~1)
                config.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(s.fps))
            } else {
                config.width = 64
                config.height = 64
                config.minimumFrameInterval = CMTime(value: 1, timescale: 2)
            }
            config.pixelFormat = kCVPixelFormatType_32BGRA
            config.queueDepth = 5
            config.showsCursor = s.showCursor
            config.capturesAudio = s.captureAudio
            config.sampleRate = AudioFormat.sampleRate
            config.channelCount = AudioFormat.channels
            config.excludesCurrentProcessAudio = true

            let stream = SCStream(filter: filter, configuration: config, delegate: self)
            try stream.addStreamOutput(self, type: .screen, sampleHandlerQueue: videoQueue)
            if s.captureAudio {
                try stream.addStreamOutput(self, type: .audio, sampleHandlerQueue: audioQueue)
            }
            try await stream.startCapture()
            self.stream = stream
            self.current = s
            audioSink.reset()
        } catch {
            onError?("画面キャプチャを開始できません（システム設定 → プライバシーとセキュリティ → 画面収録を確認）: \(error.localizedDescription)")
        }
    }

    func stop() async {
        if let stream {
            try? await stream.stopCapture()
        }
        stream = nil
        current = nil
        latest.set(nil)
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer sampleBuffer: CMSampleBuffer, of type: SCStreamOutputType) {
        switch type {
        case .screen:
            guard current?.captureVideo == true else { return }
            guard let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
                  let statusRaw = attachments.first?[.status] as? Int,
                  let status = SCFrameStatus(rawValue: statusRaw), status == .complete,
                  let pb = CMSampleBufferGetImageBuffer(sampleBuffer) else { return }
            latest.set(CIImage(cvPixelBuffer: pb))
        case .audio:
            if let samples = AudioExtract.stereoFloats(from: sampleBuffer) {
                audioSink.write(samples)
            }
        default:
            break
        }
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        self.stream = nil
        current = nil
        onError?("画面キャプチャが停止しました: \(error.localizedDescription)")
    }
}
