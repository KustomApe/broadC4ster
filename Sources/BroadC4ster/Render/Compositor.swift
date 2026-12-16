import CoreImage
import CoreImage.CIFilterBuiltins
import ImageIO
import Metal

/// Builds one output frame from the background, the camera bubble and the overlay.
/// All geometry is in output pixels with Core Image's bottom-left origin.
struct Compositor {
    static func compose(video: VideoConfig, camera camCfg: CameraOverlayConfig,
                        screen: CIImage?, camera: CameraFrame?, overlay: CIImage?) -> CIImage {
        let W = CGFloat(video.width), H = CGFloat(video.height)
        let canvas = CGRect(x: 0, y: 0, width: W, height: H)
        var image = CIImage(color: video.backgroundColor.ciColor).cropped(to: canvas)

        switch video.background {
        case .screen:
            if let s = screen { image = fit(s, in: canvas, fill: false).composited(over: image) }
        case .image:
            if let bg = ImageCache.shared.image(atPath: video.backgroundImagePath) {
                image = fit(bg, in: canvas, fill: video.backgroundImageFill).composited(over: image)
            }
        case .camera:
            if let c = camera {
                if isCutOut(c, camCfg), let bg = ImageCache.shared.image(atPath: camCfg.backgroundImagePath) {
                    image = fit(bg, in: canvas, fill: true).composited(over: image)
                }
                image = fit(cameraLayer(c, cfg: camCfg), in: canvas, fill: true).composited(over: image)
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
    /// `cameraAspect` (width / height of the camera picture) matters only for the frameless shape.
    static func bubbleRect(cfg: CameraOverlayConfig, video: VideoConfig, cameraAspect: CGFloat) -> CGRect {
        let H = Double(video.height), W = Double(video.width)
        let size = bubbleSize(cfg: cfg, height: H, cameraAspect: cameraAspect)
        let w = Double(size.width), h = Double(size.height)
        return CGRect(x: cfg.centerX - w / W / 2, y: cfg.centerY - h / H / 2, width: w / W, height: h / H)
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

    /// Whether this frame is shown with its background removed.
    static func isCutOut(_ frame: CameraFrame, _ cfg: CameraOverlayConfig) -> Bool {
        cfg.removeBackground && frame.mask != nil
    }

    /// The camera picture at its own resolution, mirrored if set, with the background
    /// made transparent when background removal is on.
    static func cameraLayer(_ frame: CameraFrame, cfg: CameraOverlayConfig) -> CIImage {
        let cam = normalized(frame.image)
        guard cfg.removeBackground, let rawMask = frame.mask else {
            return cfg.mirror ? mirrored(cam) : cam
        }
        let w = cam.extent.width, h = cam.extent.height
        var mask = normalized(rawMask)
        mask = mask.transformed(by: CGAffineTransform(scaleX: w / max(1, mask.extent.width),
                                                      y: h / max(1, mask.extent.height)))
        let sigma = cfg.edgeSoftness * Double(h) / 1080
        if sigma > 0.05 {
            mask = mask.clampedToExtent().applyingGaussianBlur(sigma: sigma).cropped(to: cam.extent)
        }
        let person = cam.applyingFilter("CIBlendWithMask", parameters: [
            kCIInputBackgroundImageKey: CIImage.empty(),
            kCIInputMaskImageKey: mask,
        ]).cropped(to: cam.extent)
        return cfg.mirror ? mirrored(person) : person
    }

    /// Size of the bubble in output pixels: a square, or the camera's aspect for the frameless shape.
    static func bubbleSize(cfg: CameraOverlayConfig, height H: Double, cameraAspect: CGFloat) -> CGSize {
        let d = max(8, (H * cfg.size).rounded())
        guard cfg.shape == .free else { return CGSize(width: d, height: d) }
        return CGSize(width: (d * Double(max(0.1, cameraAspect))).rounded(), height: d)
    }

    static func cameraBubble(_ frame: CameraFrame, cfg: CameraOverlayConfig, canvas: CGRect) -> CIImage {
        let W = canvas.width, H = canvas.height
        let unit = H / 1080
        let bw = max(0, cfg.borderWidth * unit)
        let free = cfg.shape == .free
        let cutOut = isCutOut(frame, cfg)

        // 1. Crop from the camera (zoom + pan): a square, or the whole frame's aspect when frameless.
        var img = cameraLayer(frame, cfg: cfg)
        let w = img.extent.width, h = img.extent.height
        let size = bubbleSize(cfg: cfg, height: Double(H), cameraAspect: w / max(1, h))
        let cropW = (free ? w : min(w, h)) / max(1, cfg.zoom)
        let cropH = (free ? h : min(w, h)) / max(1, cfg.zoom)
        let maxPanX = (w - cropW) / 2, maxPanY = (h - cropH) / 2
        let cx = w / 2 + cfg.panX * maxPanX
        let cy = h / 2 - cfg.panY * maxPanY
        let crop = CGRect(x: cx - cropW / 2, y: cy - cropH / 2, width: cropW, height: cropH)
        let rect = CGRect(origin: .zero, size: size)
        img = img.cropped(to: crop)
            .transformed(by: CGAffineTransform(translationX: -crop.minX, y: -crop.minY))
            .transformed(by: CGAffineTransform(scaleX: size.width / cropW, y: size.height / cropH))
            .cropped(to: rect)

        // 2. Image inserted behind the cut-out person.
        var seeThrough = cutOut
        if cutOut, let bg = ImageCache.shared.image(atPath: cfg.backgroundImagePath) {
            img = img.composited(over: fit(bg, in: rect, fill: true))
            seeThrough = false
        }

        var bubble: CIImage
        if free {
            // 3a. Frameless: the outline and shadow follow the picture's own outline (the person when cut out).
            bubble = img
            if bw > 0 {
                bubble = bubble.composited(over: silhouette(of: img, color: cfg.borderColor.ciColor, grow: bw))
            }
            if cfg.shadow {
                let d = size.height
                let shadow = silhouette(of: img, color: CIColor(red: 0, green: 0, blue: 0, alpha: 0.55), grow: bw)
                    .transformed(by: CGAffineTransform(translationX: 0, y: -d * 0.025))
                    .applyingGaussianBlur(sigma: Double(d) * 0.03)
                bubble = bubble.composited(over: shadow)
            }
        } else {
            let d = size.width
            // 3b. Cut out the shape.
            let mask = shape(cfg.shape, side: d, radiusFraction: cfg.cornerRadius, color: CIColor.white)
            bubble = img.applyingFilter("CIBlendWithAlphaMask", parameters: [
                kCIInputBackgroundImageKey: CIImage.empty(),
                kCIInputMaskImageKey: mask,
            ])

            // Border ring (a slightly larger shape behind the image).
            if bw > 0 {
                var ring = shape(cfg.shape, side: d + bw * 2, radiusFraction: cfg.cornerRadius, color: cfg.borderColor.ciColor)
                    .transformed(by: CGAffineTransform(translationX: -bw, y: -bw))
                if seeThrough {
                    // The inside is transparent, so leave only the ring itself.
                    ring = ring.applyingFilter("CISourceOutCompositing", parameters: [kCIInputBackgroundImageKey: mask])
                }
                bubble = bubble.composited(over: ring)
            }

            // Drop shadow: of the person when the inside is transparent, else of the whole shape.
            if cfg.shadow && seeThrough {
                let shadow = silhouette(of: bubble, color: CIColor(red: 0, green: 0, blue: 0, alpha: 0.55), grow: 0)
                    .transformed(by: CGAffineTransform(translationX: 0, y: -d * 0.025))
                    .applyingGaussianBlur(sigma: Double(d) * 0.03)
                bubble = bubble.composited(over: shadow)
            } else if cfg.shadow {
                let s = d + bw * 2
                let shadow = shape(cfg.shape, side: s, radiusFraction: cfg.cornerRadius, color: CIColor(red: 0, green: 0, blue: 0, alpha: 0.55))
                    .transformed(by: CGAffineTransform(translationX: -bw, y: -bw - d * 0.025))
                    .applyingGaussianBlur(sigma: Double(d) * 0.03)
                bubble = bubble.composited(over: shadow)
            }
        }

        // 4. Position (config y is from the top).
        let px = W * cfg.centerX - size.width / 2
        let py = H * (1 - cfg.centerY) - size.height / 2
        return bubble.transformed(by: CGAffineTransform(translationX: px.rounded(), y: py.rounded()))
    }

    /// A solid `color` in the shape of `image`'s alpha, grown outward by `grow` pixels.
    static func silhouette(of image: CIImage, color: CIColor, grow: CGFloat) -> CIImage {
        let area = image.extent.insetBy(dx: -grow - 1, dy: -grow - 1)
        var mask = image
        if grow >= 0.5 {
            let f = CIFilter.morphologyMaximum()
            f.inputImage = image
            f.radius = Float(grow)
            mask = f.outputImage ?? image
        }
        return CIImage(color: color).cropped(to: area).applyingFilter("CIBlendWithAlphaMask", parameters: [
            kCIInputBackgroundImageKey: CIImage.empty(),
            kCIInputMaskImageKey: mask.cropped(to: area),
        ])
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
        case .square, .free:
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
        let cameraShown = camera.enabled || video.background == .camera
        cameraSource.setSegmentation(cameraShown && camera.removeBackground ? camera.segmentationQuality : nil)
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

/// Decoded still images for backgrounds, keyed by file path. Decoding happens once per path.
final class ImageCache: @unchecked Sendable {
    static let shared = ImageCache()
    private let lock = NSLock()
    private var images: [String: CIImage] = [:]
    private var failed: Set<String> = []

    func image(atPath path: String) -> CIImage? {
        guard !path.isEmpty else { return nil }
        lock.lock(); defer { lock.unlock() }
        if let i = images[path] { return i }
        if failed.contains(path) { return nil }
        guard let i = Self.load(path) else { failed.insert(path); return nil }
        if images.count >= 8 { images.removeAll() }
        images[path] = i
        return i
    }

    /// Forgets a path so the file is read again (e.g. after picking the same file anew).
    func invalidate(_ path: String) {
        lock.lock(); images[path] = nil; failed.remove(path); lock.unlock()
    }

    private static func load(_ path: String) -> CIImage? {
        let url = URL(fileURLWithPath: path) as CFURL
        guard let src = CGImageSourceCreateWithURL(url, nil) else { return nil }
        // Applies EXIF orientation, limits size to 4K and decodes now rather than on every frame.
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: 3840,
            kCGImageSourceShouldCacheImmediately: true,
        ]
        guard let cg = CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary) else { return nil }
        return CIImage(cgImage: cg)
    }
}
