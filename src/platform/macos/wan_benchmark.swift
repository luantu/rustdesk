import AppKit
import ApplicationServices
import CoreMedia
import CoreText
import CoreVideo
import ScreenCaptureKit

let markerCells = 48
var markerChallenge: UInt64 = 0

func stop(_ message: String, _ code: Int32 = 1) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(code)
}

func writeJSON(_ value: [String: Any], to path: String) throws {
    let data = try JSONSerialization.data(withJSONObject: value, options: [.sortedKeys, .prettyPrinted])
    try data.write(to: URL(fileURLWithPath: path), options: .atomic)
}

func nowMs() -> Double {
    Double(DispatchTime.now().uptimeNanoseconds) / 1_000_000
}

final class SceneView: NSView {
    private static let lineImage: NSImage? = {
        let width = 1792
        let height = 56
        guard let context = CGContext(
            data: nil, width: width, height: height, bitsPerComponent: 8,
            bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ) else { return nil }
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): CTFontCreateWithName("Menlo" as CFString, 30, nil),
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): CGColor(red: 0.82, green: 0.87, blue: 0.94, alpha: 1)
        ]
        let text = NSAttributedString(
            string: "RustDesk WAN session  •  Scrolling document  •  Input response  •  Frame presentation",
            attributes: attributes
        )
        context.textPosition = CGPoint(x: 0, y: 18)
        CTLineDraw(CTLineCreateWithAttributedString(text), context)
        guard let image = context.makeImage() else { return nil }
        return NSImage(cgImage: image, size: NSSize(width: width / 2, height: height / 2))
    }()
    var frameNumber: UInt16 = 0
    var clickNumber: UInt8 = 0
    override var isFlipped: Bool { true }

    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func mouseDown(with event: NSEvent) {
        let point = convert(event.locationInWindow, from: nil)
        guard abs(point.x - bounds.midX) < bounds.width * 0.24,
              abs(point.y - bounds.midY) < bounds.height * 0.13 else { return }
        clickNumber &+= 1
        needsDisplay = true
    }

    override func draw(_ dirtyRect: NSRect) {
        NSColor(srgbRed: 0.09, green: 0.11, blue: 0.15, alpha: 1).setFill()
        bounds.fill()
        let scale = max(0.58, min(1.8, bounds.width / 1300))
        let rowStep = 27 * scale
        let phase = Int(frameNumber) % 650
        for row in 0..<(Int(bounds.height / rowStep) + 2) {
            let y = CGFloat(row) * rowStep - CGFloat(phase % 13) / 13 * rowStep
            let documentRow = row + phase / 13
            if documentRow.isMultiple(of: 2) {
                NSColor(srgbRed: 0.15, green: 0.18, blue: 0.23, alpha: 1).setFill()
                NSRect(x: 0, y: y, width: bounds.width, height: rowStep).fill()
            }
            if let image = Self.lineImage {
                let rect = NSRect(x: (25 + CGFloat(documentRow % 7) * 12) * scale, y: y,
                                  width: image.size.width * scale, height: image.size.height * scale)
                image.draw(in: rect, from: .zero, operation: .sourceOver, fraction: 1, respectFlipped: true, hints: nil)
            }
        }

        let cell = bounds.width * 0.009
        let width = cell * CGFloat(markerCells)
        let top = bounds.midY - 20 * scale
        let left = bounds.midX - width / 2
        let markerHeight = 40 * scale
        let payload = markerChallenge << 24 | UInt64(frameNumber) << 8 | UInt64(clickNumber)
        for index in 0..<markerCells {
            let color: NSColor
            switch index {
            case 0, 1: color = NSColor(srgbRed: 0, green: 1, blue: 1, alpha: 1)
            case 46, 47: color = NSColor(srgbRed: 1, green: 0, blue: 1, alpha: 1)
            default: color = ((payload >> (45 - index)) & 1) == 1 ? .white : .black
            }
            color.setFill()
            NSRect(x: left + CGFloat(index) * cell, y: top, width: cell, height: markerHeight).fill()
        }
    }
}

struct Marker {
    let left: Int
    let right: Int
    let y: Int
    let frame: UInt16
    let click: UInt8
}

func marker(in pixels: CVPixelBuffer, around previous: Marker?) -> Marker? {
    CVPixelBufferLockBaseAddress(pixels, .readOnly)
    defer { CVPixelBufferUnlockBaseAddress(pixels, .readOnly) }
    guard let memory = CVPixelBufferGetBaseAddress(pixels) else { return nil }
    let bytes = memory.assumingMemoryBound(to: UInt8.self)
    let width = CVPixelBufferGetWidth(pixels)
    let height = CVPixelBufferGetHeight(pixels)
    let stride = CVPixelBufferGetBytesPerRow(pixels)

    func edgeColor(_ x: Int, _ y: Int) -> Int {
        let pixel = bytes + (y * stride + x * 4)
        if pixel[0] > 155 && pixel[1] > 155 && pixel[2] < 85 { return 1 }
        if pixel[0] > 155 && pixel[1] < 85 && pixel[2] > 155 { return 2 }
        return 0
    }

    func read(_ left: Int, _ right: Int, _ y: Int) -> Marker? {
        guard left >= 0, right < width, y >= 0, y < height, right - left >= markerCells * 3 else { return nil }
        let cell = Double(right - left + 1) / Double(markerCells)
        func sample(_ index: Int) -> Int {
            left + Int((Double(index) + 0.5) * cell)
        }
        guard edgeColor(sample(1), y) == 1, edgeColor(sample(46), y) == 2 else { return nil }
        var payload: UInt64 = 0
        for index in 2..<46 {
            let pixel = bytes + (y * stride + sample(index) * 4)
            let luminance = (Int(pixel[0]) + Int(pixel[1]) + Int(pixel[2])) / 3
            if luminance > 85 && luminance < 165 { return nil }
            payload = payload << 1 | (luminance >= 165 ? 1 : 0)
        }
        guard payload >> 24 == markerChallenge else { return nil }
        return Marker(left: left, right: right, y: y,
                      frame: UInt16((payload >> 8) & 65535), click: UInt8(payload & 255))
    }

    if let previous, let decoded = read(previous.left, previous.right, previous.y) { return decoded }
    for y in strideFromCenter(0, height) {
        var left = -1
        var cyanWidth = 0
        var x = 0
        while x < width {
            let color = edgeColor(x, y)
            if color == 0 { x += 3; continue }
            let start = x
            while x < width && edgeColor(x, y) == color { x += 1 }
            let length = x - start
            if length < 7 { continue }
            if color == 1 {
                left = start
                cyanWidth = length
                continue
            }
            guard left >= 0, x - left >= cyanWidth * 17, x - left <= cyanWidth * 34,
                  abs(length - cyanWidth) <= max(5, cyanWidth / 2) else { continue }
            if let decoded = read(left, x - 1, y) { return decoded }
        }
    }
    return nil
}

func strideFromCenter(_ start: Int, _ end: Int) -> [Int] {
    let middle = (start + end) / 2
    return Array(stride(from: middle, to: end, by: 12)) + Array(stride(from: middle - 12, to: start, by: -12))
}

final class Observer: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
    let target: SCWindow
    let output: String
    let seconds: Double
    let sendClick: @convention(c) () -> Bool
    let queue = DispatchQueue(label: "local.rustdesk.abprobe.capture")
    var stream: SCStream?
    var timer: DispatchSourceTimer?
    private var latest: Marker?
    private var startAt: Double?
    private var lastChange: Double?
    private var warmupSince: Double?
    private var discardedBeforeStart = 0
    private var displayed = 0
    private var gaps: [Double] = []
    private var latencies: [Double] = []
    private var pending: (sent: Double, expected: UInt8)?
    private var lastClick = -Double.infinity
    private var clicksSent = 0
    private var clickTimeouts = 0
    private var inputBlocked = 0
    private var inputStopped = false
    private var streamError: String?

    init(target: SCWindow, output: String, seconds: Double, sendClick: @escaping @convention(c) () -> Bool) {
        self.target = target
        self.output = output
        self.seconds = seconds
        self.sendClick = sendClick
    }

    func stream(_ stream: SCStream, didStopWithError error: Error) {
        queue.async { self.streamError = String((error as NSError).code) }
    }

    func stream(_ stream: SCStream, didOutputSampleBuffer buffer: CMSampleBuffer, of type: SCStreamOutputType) {
        guard type == .screen, let pixels = buffer.imageBuffer,
              let decoded = marker(in: pixels, around: latest) else { return }
        let time = nowMs()
        if warmupSince == nil { warmupSince = time }
        guard let warmupSince, time - warmupSince >= 3000 else {
            discardedBeforeStart += 1
            latest = decoded
            return
        }
        if startAt == nil {
            startAt = time
            lastChange = time
        }
        if latest?.frame != decoded.frame {
            displayed += 1
            if let lastChange, time - lastChange > 200 { gaps.append(time - lastChange) }
            lastChange = time
        }
        if let pending, decoded.click == pending.expected {
            latencies.append(time - pending.sent)
            self.pending = nil
        }
        latest = decoded
    }

    func tick(deadline: Double) {
        let time = nowMs()
        guard let startAt else {
            if time >= deadline { finish(time, noMarker: true) }
            return
        }
        if time - startAt >= seconds * 1000 { finish(time, noMarker: false); return }
        guard !inputStopped, let latest, let lastChange,
              time - lastChange <= 200, time - startAt >= 250, time - lastClick >= 550 else { return }
        if let pending {
            if time - pending.sent < 1300 { return }
            clickTimeouts += 1
            self.pending = nil
            inputStopped = true
            return
        }
        lastClick = time
        let sent = nowMs()
        guard sendClick() else { inputBlocked += 1; return }
        pending = (sent, latest.click &+ 1)
        clicksSent += 1
    }

    func finish(_ time: Double, noMarker: Bool) {
        if let lastChange, time - lastChange > 200 { gaps.append(time - lastChange) }
        let result: [String: Any] = [
            "sceneFound": !noMarker,
            "effectiveSeconds": startAt.map { (time - $0) / 1000 } ?? 0,
            "framesPresented": displayed,
            "warmupSamples": discardedBeforeStart,
            "freezeGapsMs": gaps,
            "clickSamplesMs": latencies,
            "clicksSent": clicksSent,
            "clickTimeouts": clickTimeouts + (pending == nil ? 0 : 1),
            "inputBlocked": inputBlocked,
            "streamErrorCode": streamError ?? ""
        ]
        timer?.cancel()
        timer = nil
        if let stream {
            self.stream = nil
            Task { try? await stream.stopCapture() }
        }
        do { try writeJSON(result, to: output) }
        catch { NSLog("RustDesk WAN benchmark could not write result") }
    }
}

#if !RUSTDESK_WAN_BENCHMARK
final class SceneWindow: NSWindow {
    override var canBecomeKey: Bool { true }
}

func startScene(output: String, display: UInt32?) {
    guard let screen = NSScreen.screens.first(where: {
        display == nil || ($0.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? UInt32) == display
    }) else { stop("test display unavailable") }
    let window = SceneWindow(contentRect: screen.frame, styleMask: [.borderless], backing: .buffered, defer: false, screen: screen)
    window.title = "RustDesk WAN Test Scene"
    window.isReleasedWhenClosed = false
    window.isOpaque = true
    window.level = .floating
    window.setFrame(screen.frame, display: true)
    let scene = SceneView(frame: screen.frame)
    window.contentView = scene
    app.setActivationPolicy(.accessory)
    window.orderFrontRegardless()
    try? writeJSON(["ready": true, "pid": ProcessInfo.processInfo.processIdentifier], to: output)
    Timer.scheduledTimer(withTimeInterval: 1.0 / 60, repeats: true) { [weak scene] _ in
        scene?.frameNumber &+= 1
        scene?.needsDisplay = true
    }
    withExtendedLifetime(window) {
        app.run()
    }
}


#endif

#if RUSTDESK_WAN_BENCHMARK
@_cdecl("rustdesk_wan_benchmark_start")
public func startBenchmark(
    _ outputPath: UnsafePointer<CChar>,
    _ challenge: UInt32,
    _ seconds: UInt32,
    _ sendClick: @escaping @convention(c) () -> Bool
) {
    let output = String(cString: outputPath)
    Task { @MainActor in
        markerChallenge = UInt64(challenge)
        do {
            try await runBenchmark(output: output, seconds: Double(seconds), sendClick: sendClick)
        } catch {
            try? writeJSON(["sceneFound": false, "error": String(describing: error)], to: output)
        }
    }
}

enum BenchmarkError: Error { case screenRecordingUnavailable, noViewerWindow }

@MainActor
func runBenchmark(output: String, seconds: Double, sendClick: @escaping @convention(c) () -> Bool) async throws {
    guard CGPreflightScreenCaptureAccess() else { throw BenchmarkError.screenRecordingUnavailable }
    let pid = ProcessInfo.processInfo.processIdentifier
    var target: SCWindow?
    for _ in 0..<30 {
        let content = try await SCShareableContent.excludingDesktopWindows(true, onScreenWindowsOnly: true)
        target = content.windows.first {
            $0.owningApplication?.processID == pid && $0.windowLayer == 0
                && $0.frame.width >= 650 && $0.frame.height >= 380
        }
        if target != nil { break }
        try await Task.sleep(nanoseconds: 500_000_000)
    }
    guard let target else { throw BenchmarkError.noViewerWindow }
    let observer = Observer(target: target, output: output, seconds: seconds, sendClick: sendClick)
    let config = SCStreamConfiguration()
    config.width = min(1280, Int(target.frame.width * 2))
    config.height = Int(Double(config.width) * target.frame.height / target.frame.width)
    config.minimumFrameInterval = CMTime(value: 1, timescale: 90)
    config.pixelFormat = kCVPixelFormatType_32BGRA
    config.showsCursor = false
    config.ignoreShadowsSingleWindow = true
    config.queueDepth = 3
    let stream = SCStream(filter: SCContentFilter(desktopIndependentWindow: target), configuration: config, delegate: observer)
    try stream.addStreamOutput(observer, type: .screen, sampleHandlerQueue: observer.queue)
    try await stream.startCapture()
    let deadline = nowMs() + 40_000
    let timer = DispatchSource.makeTimerSource(queue: observer.queue)
    observer.stream = stream
    observer.timer = timer
    timer.schedule(deadline: .now(), repeating: .milliseconds(30))
    timer.setEventHandler { observer.tick(deadline: deadline) }
    timer.activate()
}
#else
let app = NSApplication.shared
@main
struct BenchmarkScene {
    static func main() {
        let args = CommandLine.arguments
        guard args.count == 4, let challenge = UInt64(args[2]), challenge > 0, challenge < 1 << 20,
              let display = UInt32(args[3]) else { stop("usage: Scene output-path challenge display-id") }
        markerChallenge = challenge
        startScene(output: args[1], display: display)
    }
}
#endif
