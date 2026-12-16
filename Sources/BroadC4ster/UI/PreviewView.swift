import AVFoundation
import SwiftUI

/// Receives frames from the render queue and shows them in an AVSampleBufferDisplayLayer.
final class PreviewSink: @unchecked Sendable {
    let layer = AVSampleBufferDisplayLayer()
    private var formatDescription: CMVideoFormatDescription?
    private var formatSize = (0, 0)

    init() {
        layer.videoGravity = .resizeAspect
        layer.backgroundColor = NSColor.black.cgColor
    }

    func enqueue(_ pb: CVPixelBuffer) {
        let w = CVPixelBufferGetWidth(pb), h = CVPixelBufferGetHeight(pb)
        if formatDescription == nil || formatSize != (w, h) {
            CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pb, formatDescriptionOut: &formatDescription)
            formatSize = (w, h)
        }
        guard let fd = formatDescription else { return }
        var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: CMClockGetTime(CMClockGetHostTimeClock()), decodeTimeStamp: .invalid)
        var sb: CMSampleBuffer?
        CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: pb, formatDescription: fd, sampleTiming: &timing, sampleBufferOut: &sb)
        guard let sb else { return }
        if let attachments = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: true) as? [NSMutableDictionary] {
            attachments.first?[kCMSampleAttachmentKey_DisplayImmediately] = true
        }
        let renderer = layer.sampleBufferRenderer
        if renderer.status == .failed { renderer.flush() }
        renderer.enqueue(sb)
    }
}

struct PreviewLayerView: NSViewRepresentable {
    let sink: PreviewSink

    func makeNSView(context: Context) -> NSView {
        let v = LayerHostView()
        v.hosted = sink.layer
        return v
    }

    func updateNSView(_ nsView: NSView, context: Context) {}

    final class LayerHostView: NSView {
        var hosted: CALayer? {
            didSet {
                wantsLayer = true
                layer?.backgroundColor = NSColor.black.cgColor
                if let hosted { layer?.addSublayer(hosted) }
                needsLayout = true
            }
        }
        // Let SwiftUI handle the drag gesture.
        override func hitTest(_ point: NSPoint) -> NSView? { nil }

        override func layout() {
            super.layout()
            CATransaction.begin()
            CATransaction.setDisableActions(true)
            hosted?.frame = bounds
            CATransaction.commit()
        }
    }
}

/// Preview with the camera bubble draggable directly on the canvas.
struct PreviewPane: View {
    @EnvironmentObject var engine: StudioEngine
    @EnvironmentObject var settings: SettingsStore
    @State private var dragOffset: CGSize?
    @State private var hovering = false

    var body: some View {
        GeometryReader { geo in
            let v = settings.config.video
            let aspect = CGFloat(v.width) / CGFloat(v.height)
            let fitW = min(geo.size.width, geo.size.height * aspect)
            let fitH = fitW / aspect
            let origin = CGPoint(x: (geo.size.width - fitW) / 2, y: (geo.size.height - fitH) / 2)
            let cam = settings.config.camera
            let showHandle = cam.enabled && v.background != .camera
            let r = Compositor.bubbleRect(cfg: cam, video: v, cameraAspect: engine.cameraAspect)
            let handle = CGRect(x: origin.x + r.minX * fitW, y: origin.y + r.minY * fitH,
                                width: r.width * fitW, height: r.height * fitH)

            ZStack(alignment: .topLeading) {
                PreviewLayerView(sink: engine.preview)
                if showHandle && (hovering || dragOffset != nil) {
                    Group {
                        if cam.shape == .circle {
                            Circle().strokeBorder(style: StrokeStyle(lineWidth: 2, dash: [6, 4]))
                        } else if cam.shape == .free {
                            Rectangle().strokeBorder(style: StrokeStyle(lineWidth: 2, dash: [6, 4]))
                        } else {
                            RoundedRectangle(cornerRadius: cam.shape == .roundedRect ? handle.width * cam.cornerRadius : 0)
                                .strokeBorder(style: StrokeStyle(lineWidth: 2, dash: [6, 4]))
                        }
                    }
                    .foregroundStyle(.yellow)
                    .frame(width: handle.width, height: handle.height)
                    .offset(x: handle.minX, y: handle.minY)
                    .allowsHitTesting(false)
                }
            }
            .contentShape(Rectangle())
            .onHover { hovering = $0 }
            .gesture(
                DragGesture(minimumDistance: 1)
                    .onChanged { g in
                        guard showHandle else { return }
                        if dragOffset == nil {
                            guard handle.insetBy(dx: -8, dy: -8).contains(g.startLocation) else { return }
                            dragOffset = CGSize(width: g.startLocation.x - handle.midX, height: g.startLocation.y - handle.midY)
                        }
                        guard let off = dragOffset else { return }
                        let p = CGPoint(x: (g.location.x - off.width - origin.x) / fitW,
                                        y: (g.location.y - off.height - origin.y) / fitH)
                        engine.moveCamera(toNormalized: p)
                    }
                    .onEnded { _ in dragOffset = nil }
            )
        }
        .background(Color.black)
    }
}
