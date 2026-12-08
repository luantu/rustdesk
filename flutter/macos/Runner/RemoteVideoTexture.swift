import CoreVideo
import FlutterMacOS

@objc(RustDeskRemoteVideoTexture)
final class RemoteVideoTexture: NSObject, FlutterTexture {
    private static let tokenBit = 1 << 62
    private static let texturesLock = NSLock()
    private static let textures = NSMapTable<NSNumber, RemoteVideoTexture>.strongToWeakObjects()
    private static let poolLimits = [kCVPixelBufferPoolAllocationThresholdKey as String: 4]

    private weak var registry: FlutterTextureRegistry?
    private let submissionLock = NSLock()
    private let lock = NSLock()
    private var textureID: Int64 = 0
    private var active = true
    private var notificationPending = false
    private var latest: CVPixelBuffer?
    private var pool: CVPixelBufferPool?
    private var poolSize = (width: 0, height: 0)
    private var poolFormat: OSType = 0

    private init(registry: FlutterTextureRegistry) {
        self.registry = registry
    }

    static func registerIfSupported(with registrar: FlutterPluginRegistrar) -> Bool {
        // A Runner paired with a library from an earlier build still uses the old plugin.
        guard dlsym(UnsafeMutableRawPointer(bitPattern: -2), "rustdesk_macos_native_texture_api") != nil else {
            return false
        }
        let registry = registrar.textures
        let channel = FlutterMethodChannel(name: "texture_rgba_renderer", binaryMessenger: registrar.messenger)
        channel.setMethodCallHandler { [weak registry] call, result in
            if call.method == "getPlatformVersion" {
                result("macOS " + ProcessInfo.processInfo.operatingSystemVersionString)
                return
            }
            guard let arguments = call.arguments as? [String: Any],
                  let key = (arguments["key"] as? NSNumber)?.intValue, key > 0 else {
                result(FlutterMethodNotImplemented)
                return
            }
            let token = key | tokenBit
            switch call.method {
            case "createTexture":
                guard let registry, texture(token) == nil else {
                    result(-1)
                    return
                }
                let texture = RemoteVideoTexture(registry: registry)
                texture.textureID = registry.register(texture)
                guard texture.textureID != 0 else {
                    result(-1)
                    return
                }
                texturesLock.lock()
                textures.setObject(texture, forKey: NSNumber(value: token))
                texturesLock.unlock()
                result(texture.textureID)
            case "getTexturePtr":
                result(texture(token) == nil ? 0 : token)
            case "closeTexture":
                texturesLock.lock()
                let texture = textures.object(forKey: NSNumber(value: token))
                textures.removeObject(forKey: NSNumber(value: token))
                texturesLock.unlock()
                texture?.close()
                result(texture != nil)
            case "onRgba":
                guard let data = arguments["data"] as? FlutterStandardTypedData,
                      let width = (arguments["width"] as? NSNumber)?.intValue,
                      let height = (arguments["height"] as? NSNumber)?.intValue,
                      let alignment = (arguments["stride_align"] as? NSNumber)?.intValue,
                      alignment > 0, alignment.nonzeroBitCount == 1,
                      width > 0, width <= (Int.max - alignment) / 4 else {
                    result(false)
                    return
                }
                let stride = (width * 4 + alignment - 1) & ~(alignment - 1)
                let accepted = data.data.withUnsafeBytes { buffer in
                    guard let base = buffer.baseAddress else { return false }
                    return submitBgra(token: token, buffer: base, length: buffer.count,
                                      stride: stride, width: width, height: height)
                }
                result(accepted)
            default:
                result(FlutterMethodNotImplemented)
            }
        }
        return true
    }

    private static func texture(_ token: Int) -> RemoteVideoTexture? {
        texturesLock.lock()
        defer { texturesLock.unlock() }
        return textures.object(forKey: NSNumber(value: token))
    }

    func copyPixelBuffer() -> Unmanaged<CVPixelBuffer>? {
        lock.lock()
        defer { lock.unlock() }
        return latest.map { Unmanaged.passRetained($0) }
    }

    private func close() {
        submissionLock.lock()
        lock.lock()
        active = false
        latest = nil
        lock.unlock()
        pool = nil
        submissionLock.unlock()
        registry?.unregisterTexture(textureID)
    }

    @objc(submitBgraFor:buffer:length:stride:width:height:)
    static func submitBgra(
        token: Int, buffer: UnsafeRawPointer, length: Int, stride: Int, width: Int, height: Int
    ) -> Bool {
        guard width > 0 && width <= Int.max / 4, height > 0, stride >= width * 4,
              height <= length / stride, let texture = texture(token) else { return false }
        return texture.submit(width: width, height: height, format: kCVPixelFormatType_32BGRA) { destination in
            guard let address = CVPixelBufferGetBaseAddress(destination) else { return false }
            copyRows(from: buffer, sourceStride: stride, to: address,
                     destinationStride: CVPixelBufferGetBytesPerRow(destination),
                     bytes: width * 4, rows: height)
            return true
        }
    }

    @objc(submitNv12For:y:uv:yStride:uvStride:width:height:)
    static func submitNv12(
        token: Int, y: UnsafeRawPointer, uv: UnsafeRawPointer, yStride: Int, uvStride: Int,
        width: Int, height: Int
    ) -> Bool {
        guard width > 0, height > 0, width.isMultiple(of: 2), height.isMultiple(of: 2),
              yStride >= width, uvStride >= width, let texture = texture(token) else { return false }
        return texture.submit(
            width: width, height: height, format: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange
        ) { destination in
            guard let yAddress = CVPixelBufferGetBaseAddressOfPlane(destination, 0),
                  let uvAddress = CVPixelBufferGetBaseAddressOfPlane(destination, 1) else { return false }
            copyRows(from: y, sourceStride: yStride, to: yAddress,
                     destinationStride: CVPixelBufferGetBytesPerRowOfPlane(destination, 0),
                     bytes: width, rows: height)
            copyRows(from: uv, sourceStride: uvStride, to: uvAddress,
                     destinationStride: CVPixelBufferGetBytesPerRowOfPlane(destination, 1),
                     bytes: width, rows: height / 2)
            return true
        }
    }

    private func submit(
        width: Int, height: Int, format: OSType, fill: (CVPixelBuffer) -> Bool
    ) -> Bool {
        submissionLock.lock()
        defer { submissionLock.unlock() }
        lock.lock()
        let isActive = active
        lock.unlock()
        guard isActive else { return false }
        if pool == nil || poolSize != (width, height) || poolFormat != format {
            let attributes: [String: Any] = [
                kCVPixelBufferPixelFormatTypeKey as String: format,
                kCVPixelBufferWidthKey as String: width,
                kCVPixelBufferHeightKey as String: height,
                kCVPixelBufferMetalCompatibilityKey as String: true,
                kCVPixelBufferIOSurfacePropertiesKey as String: [:] as [String: Any],
            ]
            var newPool: CVPixelBufferPool?
            guard CVPixelBufferPoolCreate(nil, nil, attributes as CFDictionary, &newPool) == kCVReturnSuccess else {
                return false
            }
            pool = newPool
            poolSize = (width, height)
            poolFormat = format
        }
        guard let pool else { return false }
        var buffer: CVPixelBuffer?
        let status = CVPixelBufferPoolCreatePixelBufferWithAuxAttributes(
            nil, pool, Self.poolLimits as CFDictionary, &buffer
        )
        // Flutter may still hold the previous buffers. Keep that image rather than growing the pool.
        if status == kCVReturnWouldExceedAllocationThreshold { return true }
        guard status == kCVReturnSuccess, let buffer,
              CVPixelBufferLockBaseAddress(buffer, []) == kCVReturnSuccess else { return false }
        let written = fill(buffer)
        CVPixelBufferUnlockBaseAddress(buffer, [])
        guard written else { return false }
        lock.lock()
        defer { lock.unlock() }
        latest = buffer
        if !notificationPending {
            notificationPending = true
            DispatchQueue.main.async { [weak self] in self?.notifyFrame() }
        }
        return true
    }

    private func notifyFrame() {
        lock.lock()
        notificationPending = false
        let active = active
        lock.unlock()
        if active {
            registry?.textureFrameAvailable(textureID)
        }
    }

    private static func copyRows(
        from source: UnsafeRawPointer, sourceStride: Int, to destination: UnsafeMutableRawPointer,
        destinationStride: Int, bytes: Int, rows: Int
    ) {
        if sourceStride == bytes && destinationStride == bytes {
            destination.copyMemory(from: source, byteCount: bytes * rows)
            return
        }
        for row in 0..<rows {
            destination.advanced(by: row * destinationStride)
                .copyMemory(from: source.advanced(by: row * sourceStride), byteCount: bytes)
        }
    }
}
