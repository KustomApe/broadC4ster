import AppKit
import CoreImage
import SwiftUI

// MARK: - Platforms

enum Platform: String, Codable, CaseIterable, Identifiable {
    case youtube, twitch, kick

    var id: String { rawValue }

    var displayName: String {
        switch self {
        case .youtube: return "YouTube"
        case .twitch: return "Twitch"
        case .kick: return "Kick"
        }
    }

    /// Default ingest server. Kick gives every streamer their own URL in the dashboard,
    /// so the value shown here is only a starting point.
    var defaultServer: String {
        switch self {
        case .youtube: return "rtmp://a.rtmp.youtube.com/live2"
        case .twitch: return "rtmp://live.twitch.tv/app"
        case .kick: return "rtmps://fa723fc1b171.global-contribute.live-video.net:443/app"
        }
    }

    var keyHelp: String {
        switch self {
        case .youtube: return "YouTube Studio → ライブ配信を開始 → 「ストリームキー」"
        case .twitch: return "Twitch クリエイターダッシュボード → 設定 → 配信 → 「プライマリストリームキー」"
        case .kick: return "Kick ダッシュボード → 設定 → ストリームキー（「Stream URL」もここからコピー）"
        }
    }

    var brandColor: RGBAColor {
        switch self {
        case .youtube: return RGBAColor(r: 1.0, g: 0.0, b: 0.0)
        case .twitch: return RGBAColor(r: 0.57, g: 0.27, b: 1.0)
        case .kick: return RGBAColor(r: 0.33, g: 0.99, b: 0.09)
        }
    }

    var shortLabel: String {
        switch self {
        case .youtube: return "YT"
        case .twitch: return "TW"
        case .kick: return "KK"
        }
    }
}

// MARK: - Color

struct RGBAColor: Codable, Equatable, Hashable {
    var r: Double
    var g: Double
    var b: Double
    var a: Double = 1

    static let white = RGBAColor(r: 1, g: 1, b: 1)
    static let black = RGBAColor(r: 0, g: 0, b: 0)

    var nsColor: NSColor { NSColor(srgbRed: r, green: g, blue: b, alpha: a) }
    var color: Color { Color(.sRGB, red: r, green: g, blue: b, opacity: a) }
    var ciColor: CIColor {
        CIColor(red: r, green: g, blue: b, alpha: a, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!)
            ?? CIColor(red: r, green: g, blue: b, alpha: a)
    }

    init(r: Double, g: Double, b: Double, a: Double = 1) {
        self.r = r; self.g = g; self.b = b; self.a = a
    }

    init(_ color: Color) {
        let ns = NSColor(color).usingColorSpace(.sRGB) ?? .white
        self.init(r: ns.redComponent, g: ns.greenComponent, b: ns.blueComponent, a: ns.alphaComponent)
    }

    /// Parses "#RRGGBB" (Twitch / Kick user colors).
    init?(hex: String) {
        var s = hex.trimmingCharacters(in: .whitespaces)
        if s.hasPrefix("#") { s.removeFirst() }
        guard s.count == 6, let v = UInt32(s, radix: 16) else { return nil }
        self.init(r: Double((v >> 16) & 0xFF) / 255, g: Double((v >> 8) & 0xFF) / 255, b: Double(v & 0xFF) / 255)
    }
}

// MARK: - Config sections

struct DestinationConfig: Codable, Equatable {
    var enabled: Bool = false
    var serverURL: String
}

enum BackgroundSource: String, Codable, CaseIterable, Identifiable {
    case screen, camera, image, color
    var id: String { rawValue }
    var label: String {
        switch self {
        case .screen: return "画面キャプチャ"
        case .camera: return "カメラ（全画面）"
        case .image: return "画像"
        case .color: return "単色"
        }
    }
}

enum CameraShape: String, Codable, CaseIterable, Identifiable {
    case circle, roundedRect, square
    /// No frame: the whole camera picture, so a person cut out by background removal stands free.
    case free
    var id: String { rawValue }
    var label: String {
        switch self {
        case .circle: return "円"
        case .roundedRect: return "角丸"
        case .square: return "四角"
        case .free: return "枠なし"
        }
    }
}

/// Vision person segmentation quality. Higher is sharper but slower.
enum SegmentationQuality: String, Codable, CaseIterable, Identifiable {
    case fast, balanced, accurate
    var id: String { rawValue }
    var label: String {
        switch self {
        case .fast: return "速度優先"
        case .balanced: return "標準"
        case .accurate: return "高精度"
        }
    }
}

struct CameraOverlayConfig: Codable, Equatable {
    var enabled = true
    var deviceID = ""
    var shape: CameraShape = .circle
    /// Bubble size as a fraction of the output height.
    var size = 0.32
    /// Bubble center, normalized; y is measured from the top.
    var centerX = 0.87
    var centerY = 0.76
    /// Crop zoom (1 = the largest centered square).
    var zoom = 1.0
    /// Crop pan within the camera image, -1...1 (y positive = down).
    var panX = 0.0
    var panY = 0.0
    var mirror = true
    /// Border width in pixels at 1080p (scaled for other resolutions).
    var borderWidth = 6.0
    var borderColor = RGBAColor.white
    /// Corner radius for the rounded shape, as a fraction of the side (0...0.5).
    var cornerRadius = 0.18
    var shadow = true
    /// Cut the person out of the camera picture (Vision person segmentation).
    var removeBackground = false
    var segmentationQuality: SegmentationQuality = .balanced
    /// Blur of the cut-out edge in pixels at 1080p.
    var edgeSoftness = 2.0
    /// Image shown behind the cut-out person; empty leaves the background transparent.
    var backgroundImagePath = ""
}

extension CameraOverlayConfig {
    // Decodes settings saved by older versions, which lack the newer keys.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = CameraOverlayConfig()
        enabled = c.value(.enabled, d.enabled)
        deviceID = c.value(.deviceID, d.deviceID)
        shape = c.value(.shape, d.shape)
        size = c.value(.size, d.size)
        centerX = c.value(.centerX, d.centerX)
        centerY = c.value(.centerY, d.centerY)
        zoom = c.value(.zoom, d.zoom)
        panX = c.value(.panX, d.panX)
        panY = c.value(.panY, d.panY)
        mirror = c.value(.mirror, d.mirror)
        borderWidth = c.value(.borderWidth, d.borderWidth)
        borderColor = c.value(.borderColor, d.borderColor)
        cornerRadius = c.value(.cornerRadius, d.cornerRadius)
        shadow = c.value(.shadow, d.shadow)
        removeBackground = c.value(.removeBackground, d.removeBackground)
        segmentationQuality = c.value(.segmentationQuality, d.segmentationQuality)
        edgeSoftness = c.value(.edgeSoftness, d.edgeSoftness)
        backgroundImagePath = c.value(.backgroundImagePath, d.backgroundImagePath)
    }
}

extension KeyedDecodingContainer {
    /// The value for `key`, or `fallback` when it is missing or unreadable.
    func value<T: Decodable>(_ key: Key, _ fallback: T) -> T {
        (try? decodeIfPresent(T.self, forKey: key)) ?? fallback
    }
}

struct CommentOverlayConfig: Codable, Equatable {
    var enabled = true
    var originX = 0.015
    var widthFraction = 0.30
    var bottomMargin = 0.03
    var maxHeightFraction = 0.62
    /// Font size in points at 1080p.
    var fontSize = 26.0
    var maxMessages = 8
    /// Seconds before a comment fades out; 0 keeps it on screen.
    var lifetime = 45.0
    var backgroundOpacity = 0.55
    var showPlatformBadge = true
    var textColor = RGBAColor.white
    /// Seconds a "spotlight" comment stays on screen.
    var spotlightDuration = 12.0
}

struct VideoConfig: Codable, Equatable {
    var width = 1920
    var height = 1080
    var fps = 30
    var bitrateKbps = 6000
    var audioBitrateKbps = 160
    var encoder = "h264_videotoolbox"
    var background: BackgroundSource = .screen
    /// CGDirectDisplayID; 0 = main display.
    var displayID: UInt32 = 0
    var showCursor = true
    var backgroundColor = RGBAColor(r: 0.08, g: 0.09, b: 0.12)
    /// Image used when `background == .image`.
    var backgroundImagePath = ""
    /// true: fill the frame (cropping the image); false: fit the whole image.
    var backgroundImageFill = true
}

extension VideoConfig {
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = VideoConfig()
        width = c.value(.width, d.width)
        height = c.value(.height, d.height)
        fps = c.value(.fps, d.fps)
        bitrateKbps = c.value(.bitrateKbps, d.bitrateKbps)
        audioBitrateKbps = c.value(.audioBitrateKbps, d.audioBitrateKbps)
        encoder = c.value(.encoder, d.encoder)
        background = c.value(.background, d.background)
        displayID = c.value(.displayID, d.displayID)
        showCursor = c.value(.showCursor, d.showCursor)
        backgroundColor = c.value(.backgroundColor, d.backgroundColor)
        backgroundImagePath = c.value(.backgroundImagePath, d.backgroundImagePath)
        backgroundImageFill = c.value(.backgroundImageFill, d.backgroundImageFill)
    }
}

struct AudioConfig: Codable, Equatable {
    var micEnabled = true
    var micDeviceID = ""
    var micGain = 1.0
    var systemAudioEnabled = false
    var systemGain = 0.8
    var effects = VoiceEffectsConfig()

    init() {}

    // Missing keys fall back to defaults, so adding a field never resets saved settings.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = AudioConfig()
        micEnabled = try c.decodeIfPresent(Bool.self, forKey: .micEnabled) ?? d.micEnabled
        micDeviceID = try c.decodeIfPresent(String.self, forKey: .micDeviceID) ?? d.micDeviceID
        micGain = try c.decodeIfPresent(Double.self, forKey: .micGain) ?? d.micGain
        systemAudioEnabled = try c.decodeIfPresent(Bool.self, forKey: .systemAudioEnabled) ?? d.systemAudioEnabled
        systemGain = try c.decodeIfPresent(Double.self, forKey: .systemGain) ?? d.systemGain
        effects = try c.decodeIfPresent(VoiceEffectsConfig.self, forKey: .effects) ?? d.effects
    }
}

/// Effects applied to the microphone before it is mixed.
struct VoiceEffectsConfig: Codable, Equatable {
    var enabled = false

    // Clean-up
    var highPassEnabled = true
    var highPassHz = 90.0
    var noiseGateEnabled = false
    var noiseGateThresholdDb = -45.0
    var compressorEnabled = false
    var compressorThresholdDb = -20.0
    var compressorRatio = 3.0
    var compressorMakeupDb = 4.0
    var limiterEnabled = true

    // Voice changer / space
    var pitchEnabled = false
    var pitchSemitones = 0.0
    var robotEnabled = false
    var robotHz = 50.0
    var radioEnabled = false
    var echoEnabled = false
    var echoDelayMs = 280.0
    var echoFeedback = 0.35
    var echoMix = 0.35
    var reverbEnabled = false
    var reverbRoomSize = 0.6
    var reverbMix = 0.3

    init() {}

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = VoiceEffectsConfig()
        func v<T: Decodable>(_ k: CodingKeys, _ fallback: T) throws -> T {
            try c.decodeIfPresent(T.self, forKey: k) ?? fallback
        }
        enabled = try v(.enabled, d.enabled)
        highPassEnabled = try v(.highPassEnabled, d.highPassEnabled)
        highPassHz = try v(.highPassHz, d.highPassHz)
        noiseGateEnabled = try v(.noiseGateEnabled, d.noiseGateEnabled)
        noiseGateThresholdDb = try v(.noiseGateThresholdDb, d.noiseGateThresholdDb)
        compressorEnabled = try v(.compressorEnabled, d.compressorEnabled)
        compressorThresholdDb = try v(.compressorThresholdDb, d.compressorThresholdDb)
        compressorRatio = try v(.compressorRatio, d.compressorRatio)
        compressorMakeupDb = try v(.compressorMakeupDb, d.compressorMakeupDb)
        limiterEnabled = try v(.limiterEnabled, d.limiterEnabled)
        pitchEnabled = try v(.pitchEnabled, d.pitchEnabled)
        pitchSemitones = try v(.pitchSemitones, d.pitchSemitones)
        robotEnabled = try v(.robotEnabled, d.robotEnabled)
        robotHz = try v(.robotHz, d.robotHz)
        radioEnabled = try v(.radioEnabled, d.radioEnabled)
        echoEnabled = try v(.echoEnabled, d.echoEnabled)
        echoDelayMs = try v(.echoDelayMs, d.echoDelayMs)
        echoFeedback = try v(.echoFeedback, d.echoFeedback)
        echoMix = try v(.echoMix, d.echoMix)
        reverbEnabled = try v(.reverbEnabled, d.reverbEnabled)
        reverbRoomSize = try v(.reverbRoomSize, d.reverbRoomSize)
        reverbMix = try v(.reverbMix, d.reverbMix)
    }
}

/// One-click starting points. They change only the voice-changer / space effects
/// (except `clean`, which sets up the clean-up stages) and turn the chain on.
enum VoicePreset: String, CaseIterable, Identifiable {
    case clean, natural, high, low, robot, radio, echo, hall

    var id: String { rawValue }

    var label: String {
        switch self {
        case .clean: "配信向けクリーン"
        case .natural: "地声"
        case .high: "高い声"
        case .low: "低い声"
        case .robot: "ロボット"
        case .radio: "無線・電話"
        case .echo: "エコー"
        case .hall: "ホール"
        }
    }

    func apply(to e: inout VoiceEffectsConfig) {
        e.enabled = true
        if self == .clean {
            e.highPassEnabled = true; e.highPassHz = 90
            e.noiseGateEnabled = true; e.noiseGateThresholdDb = -45
            e.compressorEnabled = true; e.compressorThresholdDb = -20; e.compressorRatio = 3; e.compressorMakeupDb = 4
            e.limiterEnabled = true
            return
        }
        e.pitchEnabled = false; e.robotEnabled = false; e.radioEnabled = false
        e.echoEnabled = false; e.reverbEnabled = false
        switch self {
        case .clean, .natural: break
        case .high: e.pitchEnabled = true; e.pitchSemitones = 5
        case .low: e.pitchEnabled = true; e.pitchSemitones = -5
        case .robot: e.robotEnabled = true; e.robotHz = 50
        case .radio: e.radioEnabled = true
        case .echo: e.echoEnabled = true; e.echoDelayMs = 280; e.echoFeedback = 0.35; e.echoMix = 0.35
        case .hall: e.reverbEnabled = true; e.reverbRoomSize = 0.8; e.reverbMix = 0.35
        }
    }
}

struct ChatConfig: Codable, Equatable {
    var youtubeVideo = ""
    var youtubeMinPollSeconds = 5.0
    var twitchChannel = ""
    var kickChannel = ""
    var kickChatroomID = ""
    var kickPusherKey = "34bf7a0ff419a2a775b9"
    var kickPusherCluster = "us2"
    var autoConnect = false
    var youtubeMode: YouTubeChatMode = .auto

    init() {}

    // Missing keys fall back to defaults, so adding a field never resets saved settings.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = ChatConfig()
        youtubeVideo = try c.decodeIfPresent(String.self, forKey: .youtubeVideo) ?? d.youtubeVideo
        youtubeMinPollSeconds = try c.decodeIfPresent(Double.self, forKey: .youtubeMinPollSeconds) ?? d.youtubeMinPollSeconds
        twitchChannel = try c.decodeIfPresent(String.self, forKey: .twitchChannel) ?? d.twitchChannel
        kickChannel = try c.decodeIfPresent(String.self, forKey: .kickChannel) ?? d.kickChannel
        kickChatroomID = try c.decodeIfPresent(String.self, forKey: .kickChatroomID) ?? d.kickChatroomID
        kickPusherKey = try c.decodeIfPresent(String.self, forKey: .kickPusherKey) ?? d.kickPusherKey
        kickPusherCluster = try c.decodeIfPresent(String.self, forKey: .kickPusherCluster) ?? d.kickPusherCluster
        autoConnect = try c.decodeIfPresent(Bool.self, forKey: .autoConnect) ?? d.autoConnect
        youtubeMode = (try? c.decodeIfPresent(YouTubeChatMode.self, forKey: .youtubeMode)) ?? d.youtubeMode
    }
}

struct RecordingConfig: Codable, Equatable {
    var enabled = false
    var folder = FileManager.default.urls(for: .moviesDirectory, in: .userDomainMask).first?.path
        ?? NSHomeDirectory() + "/Movies"
}

enum BGMRepeat: String, Codable, CaseIterable, Identifiable {
    case all, one, off
    var id: String { rawValue }
    var label: String {
        switch self {
        case .all: return "全曲リピート"
        case .one: return "1曲リピート"
        case .off: return "リピートなし"
        }
    }
}

struct BGMConfig: Codable, Equatable {
    /// Audio file paths, in playlist order.
    var tracks: [String] = []
    /// BGM level in the stream.
    var volume = 0.35
    /// BGM level on this Mac's speakers / headphones (not in the stream).
    var monitorVolume = 0.5
    var repeatMode: BGMRepeat = .all
    var shuffle = false
    /// Lower the BGM in the stream while the mic picks up speech.
    var ducking = true
    /// BGM level while ducked, relative to `volume`.
    var duckLevel = 0.35
    /// Start playing when going live and stop when the stream ends.
    var followLive = false
}

extension BGMConfig {
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = BGMConfig()
        tracks = c.value(.tracks, d.tracks)
        volume = c.value(.volume, d.volume)
        monitorVolume = c.value(.monitorVolume, d.monitorVolume)
        repeatMode = c.value(.repeatMode, d.repeatMode)
        shuffle = c.value(.shuffle, d.shuffle)
        ducking = c.value(.ducking, d.ducking)
        duckLevel = c.value(.duckLevel, d.duckLevel)
        followLive = c.value(.followLive, d.followLive)
    }
}

struct StudioConfig: Codable, Equatable {
    var destinations: [Platform: DestinationConfig] = Dictionary(
        uniqueKeysWithValues: Platform.allCases.map { ($0, DestinationConfig(serverURL: $0.defaultServer)) }
    )
    var video = VideoConfig()
    var audio = AudioConfig()
    var camera = CameraOverlayConfig()
    var comments = CommentOverlayConfig()
    var chat = ChatConfig()
    var recording = RecordingConfig()
    var bgm = BGMConfig()
    var ffmpegPath = ""

    func destination(_ p: Platform) -> DestinationConfig {
        destinations[p] ?? DestinationConfig(serverURL: p.defaultServer)
    }
}

extension StudioConfig {
    // Sections missing from settings saved by older versions keep their defaults.
    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let d = StudioConfig()
        destinations = c.value(.destinations, d.destinations)
        video = c.value(.video, d.video)
        audio = c.value(.audio, d.audio)
        camera = c.value(.camera, d.camera)
        comments = c.value(.comments, d.comments)
        chat = c.value(.chat, d.chat)
        recording = c.value(.recording, d.recording)
        bgm = c.value(.bgm, d.bgm)
        ffmpegPath = c.value(.ffmpegPath, d.ffmpegPath)
    }
}

// MARK: - Store

@MainActor
final class SettingsStore: ObservableObject {
    private static let defaultsKey = "StudioConfig.v1"

    @Published var config: StudioConfig {
        didSet { scheduleSave() }
    }

    @Published var streamKeys: [Platform: String] = [:] {
        didSet {
            for p in Platform.allCases where streamKeys[p] != oldValue[p] {
                Keychain.set(streamKeys[p] ?? "", account: "streamkey.\(p.rawValue)")
            }
        }
    }

    @Published var youtubeAPIKey: String = "" {
        didSet { if youtubeAPIKey != oldValue { Keychain.set(youtubeAPIKey, account: "youtube.apikey") } }
    }

    private var saveWork: DispatchWorkItem?

    init() {
        if let data = UserDefaults.standard.data(forKey: Self.defaultsKey),
           let decoded = try? JSONDecoder().decode(StudioConfig.self, from: data) {
            config = decoded
        } else {
            config = StudioConfig()
        }
        var keys: [Platform: String] = [:]
        for p in Platform.allCases { keys[p] = Keychain.get(account: "streamkey.\(p.rawValue)") ?? "" }
        streamKeys = keys
        youtubeAPIKey = Keychain.get(account: "youtube.apikey") ?? ""
    }

    func key(for p: Platform) -> Binding<String> {
        Binding(get: { self.streamKeys[p] ?? "" }, set: { self.streamKeys[p] = $0 })
    }

    func destination(_ p: Platform) -> Binding<DestinationConfig> {
        Binding(get: { self.config.destination(p) }, set: { self.config.destinations[p] = $0 })
    }

    private func scheduleSave() {
        saveWork?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, let data = try? JSONEncoder().encode(self.config) else { return }
            UserDefaults.standard.set(data, forKey: Self.defaultsKey)
        }
        saveWork = work
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.5, execute: work)
    }
}
