import AVFoundation
import Foundation
import ImageIO
import UniformTypeIdentifiers
import os

/// Services the Rust core asks the OS for. Called from Rust worker threads; blocking is fine.
final class IOSPlatform: PlatformBridge, @unchecked Sendable {
    private let logger = Logger(subsystem: "app.pikpakphotos", category: "core")

    func renderThumbnail(sourcePath: String, kind: MediaKind, destPath: String, maxPixels: UInt32) -> Bool {
        let url = URL(fileURLWithPath: sourcePath)
        let image: CGImage?
        switch kind {
        case .photo:
            image = Self.imageThumbnail(url: url, max: Int(maxPixels))
        case .video:
            image = Self.videoFrame(asset: AVURLAsset(url: url), max: Int(maxPixels))
        }
        guard let image else { return false }
        return Self.writeJPEG(image, to: destPath)
    }

    func renderRemoteVideoThumbnail(request: HttpRequest, destPath: String, maxPixels: UInt32) -> Bool {
        guard let url = URL(string: request.url) else { return false }
        // AVFoundation streams with range requests; only the header and one frame are fetched.
        let asset = AVURLAsset(url: url, options: ["AVURLAssetHTTPHeaderFieldsKey": request.headers])
        guard let image = Self.videoFrame(asset: asset, max: Int(maxPixels)) else { return false }
        return Self.writeJPEG(image, to: destPath)
    }

    func log(message: String) {
        logger.info("\(message, privacy: .public)")
    }

    static func imageThumbnail(url: URL, max: Int) -> CGImage? {
        guard let src = CGImageSourceCreateWithURL(url as CFURL, nil) else { return nil }
        let opts: [CFString: Any] = [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceThumbnailMaxPixelSize: max,
        ]
        return CGImageSourceCreateThumbnailAtIndex(src, 0, opts as CFDictionary)
    }

    static func videoFrame(asset: AVAsset, max: Int) -> CGImage? {
        let gen = AVAssetImageGenerator(asset: asset)
        gen.appliesPreferredTrackTransform = true
        gen.maximumSize = CGSize(width: max, height: max)
        gen.requestedTimeToleranceBefore = .positiveInfinity
        gen.requestedTimeToleranceAfter = .positiveInfinity
        let sem = DispatchSemaphore(value: 0)
        var result: CGImage?
        gen.generateCGImageAsynchronously(for: CMTime(seconds: 1, preferredTimescale: 600)) { image, _, _ in
            result = image
            sem.signal()
        }
        _ = sem.wait(timeout: .now() + 30)
        return result
    }

    static func writeJPEG(_ image: CGImage, to path: String) -> Bool {
        let tmp = URL(fileURLWithPath: path + ".tmp")
        guard let dest = CGImageDestinationCreateWithURL(tmp as CFURL, UTType.jpeg.identifier as CFString, 1, nil) else {
            return false
        }
        CGImageDestinationAddImage(dest, image, [kCGImageDestinationLossyCompressionQuality: 0.8] as CFDictionary)
        guard CGImageDestinationFinalize(dest) else { return false }
        let final = URL(fileURLWithPath: path)
        try? FileManager.default.removeItem(at: final)
        return (try? FileManager.default.moveItem(at: tmp, to: final)) != nil
    }
}
