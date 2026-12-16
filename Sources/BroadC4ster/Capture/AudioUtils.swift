import AVFoundation
import CoreMedia

/// Output audio format used for the whole pipeline: 48 kHz, stereo, interleaved Float32.
enum AudioFormat {
    static let sampleRate = 48_000
    static let channels = 2
}

enum AudioExtract {
    /// Converts any LPCM CMSampleBuffer into interleaved stereo Float32 at 48 kHz.
    static func stereoFloats(from sampleBuffer: CMSampleBuffer) -> [Float]? {
        guard let fmt = CMSampleBufferGetFormatDescription(sampleBuffer),
              let asbdPtr = CMAudioFormatDescriptionGetStreamBasicDescription(fmt) else { return nil }
        let asbd = asbdPtr.pointee
        guard asbd.mFormatID == kAudioFormatLinearPCM else { return nil }
        let frames = CMSampleBufferGetNumSamples(sampleBuffer)
        guard frames > 0 else { return nil }

        var sizeNeeded = 0
        CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer, bufferListSizeNeededOut: &sizeNeeded, bufferListOut: nil, bufferListSize: 0,
            blockBufferAllocator: nil, blockBufferMemoryAllocator: nil, flags: 0, blockBufferOut: nil)
        guard sizeNeeded > 0 else { return nil }

        let raw = UnsafeMutableRawPointer.allocate(byteCount: sizeNeeded, alignment: 16)
        defer { raw.deallocate() }
        let ablPtr = raw.bindMemory(to: AudioBufferList.self, capacity: 1)
        var block: CMBlockBuffer?
        let status = CMSampleBufferGetAudioBufferListWithRetainedBlockBuffer(
            sampleBuffer, bufferListSizeNeededOut: nil, bufferListOut: ablPtr, bufferListSize: sizeNeeded,
            blockBufferAllocator: nil, blockBufferMemoryAllocator: nil,
            flags: kCMSampleBufferFlag_AudioBufferList_Assure16ByteAlignment, blockBufferOut: &block)
        guard status == noErr else { return nil }

        let buffers = UnsafeMutableAudioBufferListPointer(ablPtr)
        let isFloat = asbd.mFormatFlags & kAudioFormatFlagIsFloat != 0
        let nonInterleaved = asbd.mFormatFlags & kAudioFormatFlagIsNonInterleaved != 0
        let channels = Int(asbd.mChannelsPerFrame)
        let bits = Int(asbd.mBitsPerChannel)
        guard channels > 0 else { return nil }

        func sample(_ buffer: AudioBuffer, _ index: Int) -> Float {
            guard let data = buffer.mData else { return 0 }
            if isFloat && bits == 32 {
                return data.assumingMemoryBound(to: Float.self)[index]
            } else if !isFloat && bits == 16 {
                return Float(data.assumingMemoryBound(to: Int16.self)[index]) / 32768
            } else if !isFloat && bits == 32 {
                return Float(data.assumingMemoryBound(to: Int32.self)[index]) / 2_147_483_648
            }
            return 0
        }

        var out = [Float](repeating: 0, count: frames * 2)
        for f in 0..<frames {
            var l: Float = 0, r: Float = 0
            if nonInterleaved {
                l = buffers.count > 0 ? sample(buffers[0], f) : 0
                r = buffers.count > 1 ? sample(buffers[1], f) : l
            } else if let first = buffers.first {
                l = sample(first, f * channels)
                r = channels > 1 ? sample(first, f * channels + 1) : l
            }
            out[f * 2] = l
            out[f * 2 + 1] = r
        }

        let rate = Int(asbd.mSampleRate.rounded())
        if rate != AudioFormat.sampleRate && rate > 0 {
            return resample(out, from: rate, to: AudioFormat.sampleRate)
        }
        return out
    }

    /// Simple linear resampler for interleaved stereo.
    static func resample(_ input: [Float], from: Int, to: Int) -> [Float] {
        let inFrames = input.count / 2
        let outFrames = Int(Double(inFrames) * Double(to) / Double(from))
        guard inFrames > 1, outFrames > 0 else { return [] }
        var out = [Float](repeating: 0, count: outFrames * 2)
        let step = Double(from) / Double(to)
        for i in 0..<outFrames {
            let pos = Double(i) * step
            let i0 = min(Int(pos), inFrames - 1)
            let i1 = min(i0 + 1, inFrames - 1)
            let t = Float(pos - Double(i0))
            out[i * 2] = input[i0 * 2] * (1 - t) + input[i1 * 2] * t
            out[i * 2 + 1] = input[i0 * 2 + 1] * (1 - t) + input[i1 * 2 + 1] * t
        }
        return out
    }
}

/// Jitter buffer for one audio source. Capture callbacks write in large chunks;
/// the mixer reads in small chunks at the output clock rate.
final class AudioRingBuffer: @unchecked Sendable {
    private let lock = NSLock()
    private var data: [Float] = []
    private var priming = true
    private let primeFrames = 2_400          // 50 ms
    private let maxFrames = 9_600            // 200 ms – drop beyond this to bound latency
    private(set) var peak: Float = 0

    func write(_ samples: [Float]) {
        var p: Float = 0
        for s in samples { p = max(p, abs(s)) }
        lock.lock()
        data.append(contentsOf: samples)
        if data.count > maxFrames * 2 {
            data.removeFirst(data.count - primeFrames * 2)
        }
        peak = max(peak * 0.8, p)
        lock.unlock()
    }

    /// Returns exactly `frames` stereo frames, padding with silence on underflow.
    func read(frames: Int) -> [Float] {
        lock.lock()
        defer { lock.unlock() }
        let want = frames * 2
        if priming {
            if data.count >= primeFrames * 2 { priming = false } else { return [Float](repeating: 0, count: want) }
        }
        if data.count >= want {
            let out = Array(data[0..<want])
            data.removeFirst(want)
            return out
        }
        var out = data
        data.removeAll(keepingCapacity: true)
        out.append(contentsOf: [Float](repeating: 0, count: want - out.count))
        priming = true
        return out
    }

    func takePeak() -> Float {
        lock.lock(); defer { lock.unlock() }
        let p = peak
        peak *= 0.5
        return p
    }

    func reset() {
        lock.lock(); data.removeAll(); priming = true; peak = 0; lock.unlock()
    }
}

final class AudioMixer: @unchecked Sendable {
    let mic = AudioRingBuffer()
    let system = AudioRingBuffer()
    /// Processed microphone (after effects and gain) for the headphone monitor.
    let monitor = AudioRingBuffer()
    let micEffects = VoiceEffectChain()
    private let lock = NSLock()
    /// Rendering is driven by the streamer while live and by an idle pump otherwise;
    /// this keeps the two from ever running the effect chain at the same time.
    private let renderLock = NSLock()
    private var _micGain: Float = 1
    private var _systemGain: Float = 1
    private var _micOn = true
    private var _systemOn = false
    private var _monitorOn = false
    private var micPeak: Float = 0

    func configure(_ c: AudioConfig) {
        lock.lock()
        _micGain = Float(c.micGain); _systemGain = Float(c.systemGain)
        _micOn = c.micEnabled; _systemOn = c.systemAudioEnabled
        lock.unlock()
        micEffects.configure(c.effects)
    }

    func setMonitoring(_ on: Bool) {
        lock.lock(); _monitorOn = on; lock.unlock()
        monitor.reset()
    }

    /// Peak of the microphone as it goes out (after effects and gain), decaying on each read.
    func takeMicPeak() -> Float {
        lock.lock(); defer { lock.unlock() }
        let p = micPeak
        micPeak *= 0.5
        return p
    }

    func render(frames: Int) -> [Float] {
        renderLock.lock(); defer { renderLock.unlock() }
        lock.lock()
        let mg = _micOn ? _micGain : 0, sg = _systemOn ? _systemGain : 0, monitorOn = _monitorOn
        lock.unlock()
        var a = mic.read(frames: frames)
        let b = system.read(frames: frames)
        var peak: Float = 0
        if mg > 0 {
            micEffects.process(&a)
            for i in 0..<a.count {
                a[i] *= mg
                peak = max(peak, abs(a[i]))
            }
        }
        if monitorOn { monitor.write(mg > 0 ? a : [Float](repeating: 0, count: a.count)) }
        lock.lock(); micPeak = max(micPeak * 0.8, peak); lock.unlock()

        var out = [Float](repeating: 0, count: frames * 2)
        for i in 0..<out.count {
            out[i] = max(-1, min(1, (mg > 0 ? a[i] : 0) + b[i] * sg))
        }
        return out
    }
}
