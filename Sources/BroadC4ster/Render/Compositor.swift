import CoreImage
import CoreImage.CIFilterBuiltins
import Metal

/// Builds one output frame from the background, the camera bubble and the overlay.
/// All geometry is in output pixels with Core Image's bottom-left origin.
struct Compositor {
    static func compose(video: VideoConfig, camera camCfg: CameraOverlayConfig,
                        screen: CIImage?, camera: CIImage?, overlay: CIImage?) -> CIImage {
        let W = CGFloat(video.width), H = CGFloat(video.height)
        let canvas = CGRect(x: 0, y: 0, width: W, height: H)
        var image = CIImage(color: video.backgroundColor.ciColor).cropped(to: canvas)

        switch video.background {
        case .screen:
            if let s = screen { image = fit(s, in: canvas, fill: false).composited(over: image) }
        case .camera:
            if let c = camera {
                let src = camCfg.mirror ? mirrored(c) : c
                image = fit(src, in: canvas, fill: true).composited(over: image)
            }
        case .color:
            break
        }

        if camCfg.enabled, video.background != .camera, let c = camera {
            image = cameraBubble(c, cfg: camCfg, canvas: canvas).composited(over: image)
        }
        if let overlay {
            image = overlay.composited(over: image)
        }
        return image.cropped(to: canvas)
    }

    /// Frame of the camera bubble in normalized top-left coordinates (for hit testing in the preview).
    static func bubbleRect(cfg: CameraOverlayConfig, video: VideoConfig) -> CGRect {
        let H = Double(video.height), W = Double(video.width)
        let d = H * cfg.size
        return CGRect(x: cfg.centerX - d / W / 2, y: cfg.centerY - d / H / 2, width: d / W, height: d / H)
    }

    // MARK: helpers

    static func normalized(_ i: CIImage) -> CIImage {
        i.transformed(by: CGAffineTransform(translationX: -i.extent.minX, y: -i.extent.minY))
    }

    static func mirrored(_ i: CIImage) -> CIImage {
        normalized(i.transformed(by: CGAffineTransform(scaleX: -1, y: 1)))
    }

    static func fit(_ src: CIImage, in rect: CGRect, fill: Bool) -> CIImage {
        let i = normalized(src)
        let w = i.extent.width, h = i.extent.height
        guard w > 0, h > 0 else { return i }
        let s = fill ? max(rect.width / w, rect.height / h) : min(rect.width / w, rect.height / h)
        let tx = rect.midX - w * s / 2, ty = rect.midY - h * s / 2
        return i.transformed(by: CGAffineTransform(scaleX: s, y: s).concatenating(CGAffineTransform(translationX: tx, y: ty)))
            .cropped(to: rect)
    }

    static func cameraBubble(_ cam: CIImage, cfg: CameraOverlayConfig, canvas: CGRect) -> CIImage {
        let W = canvas.width, H = canvas.height
        let d = max(8, (H * cfg.size).rounded())
        let unit = H / 1080
        let bw = max(0, cfg.borderWidth * unit)

        // 1. Crop a square from the camera (zoom + pan), scale to d×d.
        var img = cfg.mirror ? mirrored(cam) : normalized(cam)
        let w = img.extent.width, h = img.extent.height
        let side = min(w, h) / max(1, cfg.zoom)
        let maxPanX = (w - side) / 2, maxPanY = (h - side) / 2
        let cx = w / 2 + cfg.panX * maxPanX
        let cy = h / 2 - cfg.panY * maxPanY
        let crop = CGRect(x: cx - side / 2, y: cy - side / 2, width: side, height: side)
        img = img.cropped(to: crop)
            .transformed(by: CGAffineTransform(translationX: -crop.minX, y: -crop.minY))
            .transformed(by: CGAffineTransform(scaleX: d / side, y: d / side))
            .cropped(to: CGRect(x: 0, y: 0, width: d, height: d))

        // 2. Cut out the shape.
        let mask = shape(cfg.shape, side: d, radiusFraction: cfg.cornerRadius, color: CIColor.white)
        var bubble = img.applyingFilter("CIBlendWithAlphaMask", parameters: [
            kCIInputBackgroundImageKey: CIImage.empty(),
            kCIInputMaskImageKey: mask,
        ])

        // 3. Border ring (a slightly larger shape behind the image).
        if bw > 0 {
            let ring = shape(cfg.shape, side: d + bw * 2, radiusFraction: cfg.cornerRadius, color: cfg.borderColor.ciColor)
                .transformed(by: CGAffineTransform(translationX: -bw, y: -bw))
            bubble = bubble.composited(over: ring)
        }

        // 4. Drop shadow.
        if cfg.shadow {
            let s = d + bw * 2
            let shadow = shape(cfg.shape, side: s, radiusFraction: cfg.cornerRadius, color: CIColor(red: 0, green: 0, blue: 0, alpha: 0.55))
                .transformed(by: CGAffineTransform(translationX: -bw, y: -bw - d * 0.025))
                .applyingGaussianBlur(sigma: Double(d) * 0.03)
            bubble = bubble.composited(over: shadow)
        }

        // 5. Position (config y is from the top).
        let px = W * cfg.centerX - d / 2
        let py = H * (1 - cfg.centerY) - d / 2
        return bubble.transformed(by: CGAffineTransform(translationX: px.rounded(), y: py.rounded()))
    }

    /// A filled shape of `side`×`side` at the origin with an anti-aliased edge.
    static func shape(_ kind: CameraShape, side: CGFloat, radiusFraction: Double, color: CIColor) -> CIImage {
        let rect = CGRect(x: 0, y: 0, width: side, height: side)
        switch kind {
        case .circle:
            let g = CIFilter.radialGradient()
            g.center = CGPoint(x: side / 2, y: side / 2)
            g.radius0 = Float(side / 2 - 1.2)
            g.radius1 = Float(side / 2)
            g.color0 = color
            g.color1 = CIColor(red: color.red, green: color.green, blue: color.blue, alpha: 0)
            return g.outputImage!.cropped(to: rect)
        case .roundedRect:
            let g = CIFilter.roundedRectangleGenerator()
            g.extent = rect
            g.radius = Float(side * min(0.5, max(0, radiusFraction)))
            g.color = color
            return g.outputImage!.cropped(to: rect)
        case .square:
            return CIImage(color: color).cropped(to: rect)
        }
    }
}

/// Renders frames at the output frame rate into IOSurface-backed pixel buffers.
/// The latest frame is handed to the preview and to the stream writer.
final class VideoPipeline: @unchecked Sendable {
    private let queue = DispatchQueue(label: "broadc4ster.render", qos: .userInteractive)
    private let lock = NSLock()
    private let context: CIContext
    private let colorSpace = CGColorSpace(name: CGColorSpace.sRGB)!
    private var pool: CVPixelBufferPool?
    private var poolSize = (0, 0)
    private var timer: DispatchSourceTimer?
    private var currentFPS = 0

    private var video = VideoConfig()
    private var camera = CameraOverlayConfig()
    private var latestFrame: CVPixelBuffer?

    let cameraSource: CameraSource
    let screenSource: ScreenSource
    let overlay: CommentOverlayRenderer
    /// Called on the render queue with each new frame (for the preview).
    var onFrame: ((CVPixelBuffer) -> Void)?

    init(camera: CameraSource, screen: ScreenSource, overlay: CommentOverlayRenderer) {
        self.cameraSource = camera
        self.screenSource = screen
        self.overlay = overlay
        if let device = MTLCreateSystemDefaultDevice() {
            context = CIContext(mtlDevice: device, options: [.cacheIntermediates: false, .name: "BroadC4ster"])
        } else {
            context = CIContext(options: [.cacheIntermediates: false])
        }
    }

    func update(video: VideoConfig, camera: CameraOverlayConfig) {
        lock.lock()
        self.video = video
        self.camera = camera
        lock.unlock()
        queue.async { self.restartTimerIfNeeded(fps: video.fps) }
    }

    func latest() -> CVPixelBuffer? {
        lock.lock(); defer { lock.unlock() }
        return latestFrame
    }

    func start() {
        queue.async { self.restartTimerIfNeeded(fps: self.snapshot().0.fps) }
    }

    private func snapshot() -> (VideoConfig, CameraOverlayConfig) {
        lock.lock(); defer { lock.unlock() }
        return (video, camera)
    }

    private func restartTimerIfNeeded(fps: Int) {
        guard fps != currentFPS || timer == nil else { return }
        timer?.cancel()
        currentFPS = fps
        let t = DispatchSource.makeTimerSource(flags: .strict, queue: queue)
        let interval = 1.0 / Double(max(1, fps))
        t.schedule(deadline: .now(), repeating: interval, leeway: .milliseconds(1))
        t.setEventHandler { [weak self] in self?.renderFrame() }
        t.resume()
        timer = t
    }

    private func makePool(width: Int, height: Int) {
        let attrs: [String: Any] = [
            kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA,
            kCVPixelBufferWidthKey as String: width,
            kCVPixelBufferHeightKey as String: height,
            kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any],
            kCVPixelBufferMetalCompatibilityKey as String: true,
        ]
        let poolAttrs: [String: Any] = [kCVPixelBufferPoolMinimumBufferCountKey as String: 6]
        var p: CVPixelBufferPool?
        CVPixelBufferPoolCreate(nil, poolAttrs as CFDictionary, attrs as CFDictionary, &p)
        pool = p
        poolSize = (width, height)
    }

    private func renderFrame() {
        autoreleasepool {
            let (video, cam) = snapshot()
            if poolSize != (video.width, video.height) || pool == nil {
                makePool(width: video.width, height: video.height)
            }
            guard let pool else { return }
            var pbOut: CVPixelBuffer?
            guard CVPixelBufferPoolCreatePixelBuffer(nil, pool, &pbOut) == kCVReturnSuccess, let pb = pbOut else { return }

            let image = Compositor.compose(
                video: video, camera: cam,
                screen: screenSource.latest.get(),
                camera: cameraSource.latest.get(),
                overlay: overlay.image)
            context.render(image, to: pb, bounds: CGRect(x: 0, y: 0, width: video.width, height: video.height), colorSpace: colorSpace)

            lock.lock(); latestFrame = pb; lock.unlock()
            onFrame?(pb)
        }
    }
}
