import AppKit
import CoreImage

/// Draws chat comments (and the spotlighted comment) into a transparent full-frame image.
/// It re-renders only when messages change or while comments are fading.
final class CommentOverlayRenderer: @unchecked Sendable {
    private let queue = DispatchQueue(label: "broadc4ster.overlay")
    private let lock = NSLock()
    private var _image: CIImage?
    private var timer: DispatchSourceTimer?

    // Accessed on `queue` only.
    private var messages: [ChatMessage] = []
    private var spotlight: ChatMessage?
    private var spotlightUntil = Date.distantPast
    private var config = CommentOverlayConfig()
    private var canvas = CGSize(width: 1920, height: 1080)
    private var dirty = true
    private var lastHadFading = false

    var image: CIImage? {
        lock.lock(); defer { lock.unlock() }
        return _image
    }

    func start() {
        let t = DispatchSource.makeTimerSource(queue: queue)
        t.schedule(deadline: .now(), repeating: .milliseconds(100))
        t.setEventHandler { [weak self] in self?.tick() }
        t.resume()
        timer = t
    }

    func update(messages: [ChatMessage]) {
        queue.async { self.messages = Array(messages.suffix(60)); self.dirty = true }
    }

    func update(spotlight: ChatMessage?, duration: Double) {
        queue.async {
            self.spotlight = spotlight
            self.spotlightUntil = spotlight == nil ? .distantPast : Date().addingTimeInterval(duration)
            self.dirty = true
        }
    }

    func update(config: CommentOverlayConfig, canvas: CGSize) {
        queue.async {
            if self.config != config || self.canvas != canvas {
                self.config = config
                self.canvas = canvas
                self.dirty = true
            }
        }
    }

    private func tick() {
        let now = Date()
        let spotlightActive = spotlight != nil && now < spotlightUntil
        if spotlight != nil && !spotlightActive { spotlight = nil; dirty = true }
        guard dirty || lastHadFading || spotlightActive else { return }
        dirty = false
        let img = render(now: now)
        lock.lock(); _image = img; lock.unlock()
    }

    private func render(now: Date) -> CIImage? {
        let W = Int(canvas.width), H = Int(canvas.height)
        let showComments = config.enabled && !messages.isEmpty
        let spot = spotlight.flatMap { now < spotlightUntil ? $0 : nil }
        lastHadFading = false
        guard showComments || spot != nil, W > 0, H > 0,
              let ctx = CGContext(data: nil, width: W, height: H, bitsPerComponent: 8, bytesPerRow: 0,
                                  space: CGColorSpace(name: CGColorSpace.sRGB)!,
                                  bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
        else { return nil }

        NSGraphicsContext.saveGraphicsState()
        NSGraphicsContext.current = NSGraphicsContext(cgContext: ctx, flipped: false)
        let unit = CGFloat(H) / 1080
        if showComments { drawComments(ctx: ctx, W: CGFloat(W), H: CGFloat(H), unit: unit, now: now) }
        if let spot { drawSpotlight(spot, ctx: ctx, W: CGFloat(W), H: CGFloat(H), unit: unit, now: now) }
        NSGraphicsContext.restoreGraphicsState()

        guard let cg = ctx.makeImage() else { return nil }
        return CIImage(cgImage: cg)
    }

    private func messageText(_ m: ChatMessage, fontSize: CGFloat, includeBadge: Bool) -> NSAttributedString {
        let s = NSMutableAttributedString()
        let nameFont = NSFont.systemFont(ofSize: fontSize * 0.86, weight: .bold)
        let bodyFont = NSFont.systemFont(ofSize: fontSize, weight: .semibold)
        let para = NSMutableParagraphStyle()
        para.lineBreakMode = .byWordWrapping
        para.lineSpacing = fontSize * 0.08

        if includeBadge {
            s.append(NSAttributedString(string: " \(m.platform.shortLabel) ", attributes: [
                .font: NSFont.monospacedSystemFont(ofSize: fontSize * 0.62, weight: .heavy),
                .foregroundColor: m.platform == .kick ? NSColor.black : NSColor.white,
                .backgroundColor: m.platform.brandColor.nsColor,
                .baselineOffset: fontSize * 0.12,
            ]))
            s.append(NSAttributedString(string: " ", attributes: [.font: nameFont]))
        }
        var nameColor = (m.authorColor ?? RGBAColor(r: 0.75, g: 0.85, b: 1)).nsColor
        if m.isOwner { nameColor = NSColor.systemYellow }
        var name = m.author
        if m.isModerator { name = "🔧" + name }
        s.append(NSAttributedString(string: name, attributes: [.font: nameFont, .foregroundColor: nameColor]))
        if let h = m.highlight {
            s.append(NSAttributedString(string: "  \(h)", attributes: [.font: nameFont, .foregroundColor: NSColor.systemYellow]))
        }
        s.append(NSAttributedString(string: "\n" + m.text, attributes: [.font: bodyFont, .foregroundColor: config.textColor.nsColor]))
        s.addAttribute(.paragraphStyle, value: para, range: NSRange(location: 0, length: s.length))

        let shadow = NSShadow()
        shadow.shadowColor = NSColor.black.withAlphaComponent(0.6)
        shadow.shadowOffset = NSSize(width: 0, height: -1.5 * fontSize / 26)
        shadow.shadowBlurRadius = 2
        s.addAttribute(.shadow, value: shadow, range: NSRange(location: 0, length: s.length))
        return s
    }

    private func drawComments(ctx: CGContext, W: CGFloat, H: CGFloat, unit: CGFloat, now: Date) {
        let c = config
        let fontSize = CGFloat(c.fontSize) * unit
        let pad = 10 * unit
        let gap = 7 * unit
        let stripe = 5 * unit
        let boxW = W * CGFloat(c.widthFraction)
        let x0 = W * CGFloat(c.originX)
        var y = H * CGFloat(c.bottomMargin)
        let maxY = y + H * CGFloat(c.maxHeightFraction)

        for m in messages.suffix(max(1, c.maxMessages)).reversed() {
            let age = now.timeIntervalSince(m.receivedAt)
            var alpha: CGFloat = 1
            if c.lifetime > 0 {
                if age > c.lifetime { break }
                alpha = CGFloat(min(1, max(0, (c.lifetime - age) / 1.5)))
                if alpha < 1 { lastHadFading = true }
            }
            // Slide-in for new comments.
            let appear = CGFloat(min(1, max(0, age / 0.25)))
            if appear < 1 { lastHadFading = true }

            let text = messageText(m, fontSize: fontSize, includeBadge: c.showPlatformBadge)
            let textW = boxW - pad * 2 - stripe
            let bounds = text.boundingRect(with: CGSize(width: textW, height: .greatestFiniteMagnitude),
                                           options: [.usesLineFragmentOrigin, .usesFontLeading])
            let cardH = ceil(bounds.height) + pad * 2
            if y + cardH > maxY { break }

            let dx = (1 - appear) * -boxW * 0.15
            let rect = CGRect(x: x0 + dx, y: y, width: boxW, height: cardH)
            ctx.saveGState()
            ctx.setAlpha(alpha * appear)
            let path = NSBezierPath(roundedRect: rect, xRadius: 10 * unit, yRadius: 10 * unit)
            NSColor.black.withAlphaComponent(CGFloat(c.backgroundOpacity)).setFill()
            path.fill()
            if m.highlight != nil {
                NSColor.systemYellow.withAlphaComponent(0.9).setStroke()
                path.lineWidth = 2 * unit
                path.stroke()
            }
            // Platform color stripe.
            NSGraphicsContext.saveGraphicsState()
            path.addClip()
            m.platform.brandColor.nsColor.setFill()
            NSRect(x: rect.minX, y: rect.minY, width: stripe, height: rect.height).fill()
            NSGraphicsContext.restoreGraphicsState()

            text.draw(with: CGRect(x: rect.minX + stripe + pad, y: rect.minY + pad, width: textW, height: ceil(bounds.height)),
                      options: [.usesLineFragmentOrigin, .usesFontLeading])
            ctx.restoreGState()
            y += cardH + gap
        }
    }

    private func drawSpotlight(_ m: ChatMessage, ctx: CGContext, W: CGFloat, H: CGFloat, unit: CGFloat, now: Date) {
        let fontSize = CGFloat(config.fontSize) * unit * 1.6
        let pad = 22 * unit
        let boxW = W * 0.62
        let text = messageText(m, fontSize: fontSize, includeBadge: true)
        let bounds = text.boundingRect(with: CGSize(width: boxW - pad * 2, height: H * 0.4),
                                       options: [.usesLineFragmentOrigin, .usesFontLeading])
        let cardH = ceil(bounds.height) + pad * 2
        let rect = CGRect(x: (W - boxW) / 2, y: H - cardH - H * 0.05, width: boxW, height: cardH)

        let remaining = spotlightUntil.timeIntervalSince(now)
        let shown = now.timeIntervalSince(spotlightUntil.addingTimeInterval(-config.spotlightDuration))
        let alpha = CGFloat(min(1, max(0, min(remaining / 0.6, shown / 0.3))))
        ctx.saveGState()
        ctx.setAlpha(alpha)
        let path = NSBezierPath(roundedRect: rect, xRadius: 18 * unit, yRadius: 18 * unit)
        NSColor(white: 0.06, alpha: 0.88).setFill()
        path.fill()
        m.platform.brandColor.nsColor.setStroke()
        path.lineWidth = 4 * unit
        path.stroke()
        text.draw(with: rect.insetBy(dx: pad, dy: pad), options: [.usesLineFragmentOrigin, .usesFontLeading])
        ctx.restoreGState()
    }
}
