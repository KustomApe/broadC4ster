import Foundation

// Microphone effect chain. All processing is on interleaved stereo Float32 at AudioFormat.sampleRate,
// runs on whichever thread drives AudioMixer.render (serialised there), and never allocates per block.
//
// Order: low cut → noise gate → compressor → pitch → robot → radio → echo → reverb → limiter.

private let fs = Float(AudioFormat.sampleRate)

/// One-pole smoothing coefficient for a time constant in seconds.
private func coef(_ seconds: Float) -> Float { seconds <= 0 ? 0 : expf(-1 / (seconds * fs)) }
private func dbToGain(_ db: Float) -> Float { powf(10, db / 20) }
private func gainToDb(_ g: Float) -> Float { 20 * log10f(max(g, 1e-9)) }

// MARK: - Building blocks

/// Power-of-two ring buffer for one channel with fractional reads.
private final class DelayLine {
    private let buf: UnsafeMutablePointer<Float>
    private let mask: Int
    private var w = 0

    init(capacity: Int) {
        var size = 1
        while size < capacity + 2 { size <<= 1 }
        mask = size - 1
        buf = .allocate(capacity: size)
        buf.initialize(repeating: 0, count: size)
    }
    deinit { buf.deallocate() }

    @inline(__always) func write(_ x: Float) { buf[w] = x; w = (w + 1) & mask }

    /// The sample written `delay` writes ago (1 = the latest), linearly interpolated.
    @inline(__always) func read(_ delay: Float) -> Float {
        let d = Int(delay)
        let frac = delay - Float(d)
        let a = buf[(w - d) & mask], b = buf[(w - d - 1) & mask]
        return a + (b - a) * frac
    }

    func clear() { buf.update(repeating: 0, count: mask + 1) }
}

/// RBJ biquad, transposed direct form II, independent state per channel.
private struct Biquad {
    private var b0: Float = 1, b1: Float = 0, b2: Float = 0, a1: Float = 0, a2: Float = 0
    private var z1 = (Float(0), Float(0)), z2 = (Float(0), Float(0))

    enum Kind { case lowPass, highPass }

    mutating func set(_ kind: Kind, hz: Float, q: Float = 0.7071) {
        let w0 = 2 * Float.pi * min(max(hz, 10), fs * 0.45) / fs
        let c = cosf(w0), alpha = sinf(w0) / (2 * q)
        let a0 = 1 + alpha
        switch kind {
        case .lowPass:
            b0 = (1 - c) / 2 / a0; b1 = (1 - c) / a0; b2 = b0
        case .highPass:
            b0 = (1 + c) / 2 / a0; b1 = -(1 + c) / a0; b2 = b0
        }
        a1 = -2 * c / a0
        a2 = (1 - alpha) / a0
    }

    mutating func reset() { z1 = (0, 0); z2 = (0, 0) }

    @inline(__always) mutating func process(_ l: inout Float, _ r: inout Float) {
        let yl = b0 * l + z1.0
        z1.0 = b1 * l - a1 * yl + z2.0
        z2.0 = b2 * l - a2 * yl
        let yr = b0 * r + z1.1
        z1.1 = b1 * r - a1 * yr + z2.1
        z2.1 = b2 * r - a2 * yr
        l = yl; r = yr
    }
}

/// Fixed-length buffer used by the reverb's comb and allpass filters.
private final class FixedBuffer {
    let buf: UnsafeMutablePointer<Float>
    let count: Int
    var idx = 0
    init(_ n: Int) {
        count = max(1, n)
        buf = .allocate(capacity: count)
        buf.initialize(repeating: 0, count: count)
    }
    deinit { buf.deallocate() }
    func clear() { buf.update(repeating: 0, count: count); idx = 0 }
}

/// Freeverb-style reverb (8 lowpass-feedback combs + 4 allpasses per channel).
private final class Reverb {
    private static let combTuning = [1116, 1188, 1277, 1356, 1422, 1491, 1557, 1617]
    private static let allpassTuning = [556, 441, 341, 225]
    private static let spread = 23

    private var combs: [[FixedBuffer]] = []     // [channel][i]
    private var combStore: [[Float]] = []
    private var allpasses: [[FixedBuffer]] = []
    var feedback: Float = 0.84
    var damp: Float = 0.3

    init() {
        let scale = fs / 44_100
        for ch in 0..<2 {
            let off = ch * Self.spread
            combs.append(Self.combTuning.map { FixedBuffer(Int(Float($0 + off) * scale)) })
            allpasses.append(Self.allpassTuning.map { FixedBuffer(Int(Float($0 + off) * scale)) })
            combStore.append([Float](repeating: 0, count: Self.combTuning.count))
        }
    }

    func clear() {
        combs.joined().forEach { $0.clear() }
        allpasses.joined().forEach { $0.clear() }
        for c in combStore.indices { combStore[c] = combStore[c].map { _ in 0 } }
    }

    /// Wet signal for one channel.
    @inline(__always) func wet(_ input: Float, channel ch: Int) -> Float {
        let x = input * 0.015
        var out: Float = 0
        let d1 = damp, d2 = 1 - damp
        for i in 0..<combs[ch].count {
            let c = combs[ch][i]
            let y = c.buf[c.idx]
            combStore[ch][i] = y * d2 + combStore[ch][i] * d1
            c.buf[c.idx] = x + combStore[ch][i] * feedback
            c.idx += 1; if c.idx == c.count { c.idx = 0 }
            out += y
        }
        for a in allpasses[ch] {
            let b = a.buf[a.idx]
            a.buf[a.idx] = out + b * 0.5
            a.idx += 1; if a.idx == a.count { a.idx = 0 }
            out = b - out
        }
        return out * 3
    }
}

// MARK: - Chain

final class VoiceEffectChain: @unchecked Sendable {
    private let lock = NSLock()
    private var pending = VoiceEffectsConfig()
    private var dirty = true
    private var cfg = VoiceEffectsConfig()

    // Low cut
    private var hpf = Biquad()
    // Gate
    private var gateEnv: Float = 0, gateGain: Float = 0, gateHold = 0, gateOpen = false
    private let gateAtk = coef(0.001), gateRel = coef(0.1), gateEnvRel = coef(0.03)
    // Compressor
    private var compEnv: Float = 0
    private let compAtk = coef(0.005), compRel = coef(0.12)
    // Pitch
    private let pitchLines = [DelayLine(capacity: 4096), DelayLine(capacity: 4096)]
    private var pitchPhase: Float = 0
    private let pitchWindow: Float = 2048            // ≈43 ms grains
    // Robot
    private var robotPhase: Float = 0
    private let robotComb = [DelayLine(capacity: 1024), DelayLine(capacity: 1024)]
    // Radio
    private var radioLow = Biquad(), radioHigh = Biquad()
    // Echo
    private let echoLines = [DelayLine(capacity: 64_000), DelayLine(capacity: 64_000)]
    private var echoDelay: Float = 14_400
    private var echoDamp = (Float(0), Float(0))
    // Reverb
    private let reverb = Reverb()
    // Limiter
    private var limGain: Float = 1
    private let limRel = coef(0.08)

    func configure(_ c: VoiceEffectsConfig) {
        lock.lock()
        if c != pending { pending = c; dirty = true }
        lock.unlock()
    }

    private func applyPending() {
        lock.lock()
        guard dirty else { lock.unlock(); return }
        let new = pending
        dirty = false
        lock.unlock()

        let old = cfg
        cfg = new
        hpf.set(.highPass, hz: Float(new.highPassHz))
        radioHigh.set(.highPass, hz: 500, q: 0.9)
        radioLow.set(.lowPass, hz: 3_000, q: 0.9)
        reverb.feedback = 0.7 + 0.28 * Float(min(max(new.reverbRoomSize, 0), 1))
        reverb.damp = 0.2 + 0.3 * (1 - Float(min(max(new.reverbRoomSize, 0), 1)))

        // Effects that hold old sound start clean when switched on, so no stale tail plays.
        let wasOn = { (k: KeyPath<VoiceEffectsConfig, Bool>) in old.enabled && old[keyPath: k] }
        if !wasOn(\.highPassEnabled) { hpf.reset() }
        if !wasOn(\.pitchEnabled) { pitchLines.forEach { $0.clear() } }
        if !wasOn(\.robotEnabled) { robotComb.forEach { $0.clear() } }
        if !wasOn(\.radioEnabled) { radioLow.reset(); radioHigh.reset() }
        if !wasOn(\.echoEnabled) {
            echoLines.forEach { $0.clear() }
            echoDelay = Float(new.echoDelayMs) / 1000 * fs
            echoDamp = (0, 0)
        }
        if !wasOn(\.reverbEnabled) { reverb.clear() }
        if !wasOn(\.noiseGateEnabled) { gateGain = 1; gateOpen = true; gateHold = 0 }
    }

    /// Processes interleaved stereo samples in place.
    func process(_ samples: inout [Float]) {
        applyPending()
        let c = cfg
        guard c.enabled, !samples.isEmpty else { return }
        let frames = samples.count / 2

        let gateThr = dbToGain(Float(c.noiseGateThresholdDb))
        let gateClose = gateThr * 0.5                          // 6 dB hysteresis
        let holdSamples = Int(0.15 * fs)
        let compThr = Float(c.compressorThresholdDb)
        let compSlope = 1 - 1 / max(1, Float(c.compressorRatio))
        let makeup = Float(c.compressorMakeupDb)
        let pitchRatio = powf(2, Float(c.pitchSemitones) / 12)
        let pitchStep = (1 - pitchRatio) / pitchWindow
        let robotInc = Float(c.robotHz) / fs
        let echoTarget = min(Float(c.echoDelayMs) / 1000 * fs, 60_000)
        let echoFb = Float(min(max(c.echoFeedback, 0), 0.95))
        let echoMix = Float(c.echoMix)
        let revMix = Float(c.reverbMix)
        let ceiling = dbToGain(-1)

        samples.withUnsafeMutableBufferPointer { buf in
            for f in 0..<frames {
                var l = buf[f * 2], r = buf[f * 2 + 1]

                if c.highPassEnabled { hpf.process(&l, &r) }

                if c.noiseGateEnabled {
                    let level = max(abs(l), abs(r))
                    gateEnv = level > gateEnv ? level : gateEnv * gateEnvRel + level * (1 - gateEnvRel)
                    if gateEnv >= gateThr {
                        gateOpen = true; gateHold = holdSamples
                    } else if gateEnv < gateClose {
                        if gateHold > 0 { gateHold -= 1 } else { gateOpen = false }
                    }
                    let target: Float = gateOpen ? 1 : 0
                    let k = target > gateGain ? gateAtk : gateRel
                    gateGain = target + (gateGain - target) * k
                    l *= gateGain; r *= gateGain
                }

                if c.compressorEnabled {
                    let level = max(abs(l), abs(r))
                    let k = level > compEnv ? compAtk : compRel
                    compEnv = level + (compEnv - level) * k
                    let over = gainToDb(compEnv) - compThr
                    let g = dbToGain((over > 0 ? -over * compSlope : 0) + makeup)
                    l *= g; r *= g
                }

                if c.pitchEnabled && pitchRatio != 1 {
                    pitchLines[0].write(l); pitchLines[1].write(r)
                    let p1 = pitchPhase
                    var p2 = p1 + 0.5; if p2 >= 1 { p2 -= 1 }
                    let s1 = sinf(.pi * p1), s2 = sinf(.pi * p2)
                    let g1 = s1 * s1, g2 = s2 * s2              // g1 + g2 == 1
                    let d1 = 1 + p1 * pitchWindow, d2 = 1 + p2 * pitchWindow
                    l = pitchLines[0].read(d1) * g1 + pitchLines[0].read(d2) * g2
                    r = pitchLines[1].read(d1) * g1 + pitchLines[1].read(d2) * g2
                    pitchPhase += pitchStep
                    if pitchPhase >= 1 { pitchPhase -= 1 } else if pitchPhase < 0 { pitchPhase += 1 }
                }

                if c.robotEnabled {
                    let m = sinf(2 * .pi * robotPhase)
                    robotPhase += robotInc; if robotPhase >= 1 { robotPhase -= 1 }
                    // Ring modulation plus a short metallic comb.
                    let rl = l * m + robotComb[0].read(360) * 0.55
                    let rr = r * m + robotComb[1].read(360) * 0.55
                    robotComb[0].write(rl); robotComb[1].write(rr)
                    l = rl; r = rr
                }

                if c.radioEnabled {
                    radioHigh.process(&l, &r)
                    radioLow.process(&l, &r)
                    l = tanhf(l * 4) * 0.5; r = tanhf(r * 4) * 0.5
                }

                if c.echoEnabled {
                    // Glide toward a changed delay time instead of clicking.
                    echoDelay += (echoTarget - echoDelay) * 0.0005
                    let el = echoLines[0].read(echoDelay), er = echoLines[1].read(echoDelay)
                    echoDamp.0 += (el - echoDamp.0) * 0.35
                    echoDamp.1 += (er - echoDamp.1) * 0.35
                    echoLines[0].write(l + echoDamp.0 * echoFb)
                    echoLines[1].write(r + echoDamp.1 * echoFb)
                    l += el * echoMix; r += er * echoMix
                }

                if c.reverbEnabled {
                    let mono = (l + r) * 0.5
                    let wl = reverb.wet(mono, channel: 0), wr = reverb.wet(mono, channel: 1)
                    l = l * (1 - revMix * 0.4) + wl * revMix
                    r = r * (1 - revMix * 0.4) + wr * revMix
                }

                if c.limiterEnabled {
                    let peak = max(abs(l), abs(r))
                    if peak * limGain > ceiling { limGain = ceiling / peak } else { limGain = 1 - (1 - limGain) * limRel }
                    l *= limGain; r *= limGain
                }

                buf[f * 2] = l; buf[f * 2 + 1] = r
            }
        }
    }
}
