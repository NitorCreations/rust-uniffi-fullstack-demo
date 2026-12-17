import AVFoundation
import CoreImage
import Foundation
import ImageIO
import UniformTypeIdentifiers
#if os(iOS)
    import UIKit
#endif

@MainActor
protocol EntryCameraAuthorizing {
    func authorize() async throws
}

@MainActor
struct NativeEntryCameraAuthorization: EntryCameraAuthorizing {
    func authorize() async throws {
        #if os(iOS)
            guard UIImagePickerController.isSourceTypeAvailable(.camera)
            else { throw PhotoFailure.cameraUnavailable }
            switch AVCaptureDevice.authorizationStatus(for: .video) {
                case .authorized:
                    return
                case .notDetermined:
                    guard await AVCaptureDevice.requestAccess(for: .video)
                    else { throw PhotoFailure.cameraDenied }
                case .denied, .restricted:
                    throw PhotoFailure.cameraDenied
                @unknown default:
                    throw PhotoFailure.cameraUnavailable
            }
        #else
            // The Mac app imports photos from Photos and files, without a capture UI.
            throw PhotoFailure.cameraUnavailable
        #endif
    }
}

enum EntryPhotoSource: Sendable {
    case library(Data)
    case libraryFile(URL)
    #if os(iOS)
        case camera(UIImage)
    #endif

    /// Removes the temporary copy behind a picked file, which only this source refers to.
    nonisolated func discardFile() {
        if case let .libraryFile(url) = self {
            try? FileManager.default.removeItem(at: url)
        }
    }
}

@MainActor
protocol EntryPhotoPreparing {
    func prepare(_ source: EntryPhotoSource) async throws -> Data
}

struct EntryPhotoNormalizer: EntryPhotoPreparing {
    func prepare(_ source: EntryPhotoSource) async throws -> Data {
        let limits = entryPhotoLimits()
        let maxBytes = Int(limits.maxBytes)
        let maxDimension = Int(limits.maxDimension)
        let work = Task.detached(priority: .userInitiated) {
            try Self.normalize(source, maxBytes: maxBytes, maxDimension: maxDimension)
        }
        return try await withTaskCancellationHandler {
            let jpeg = try await work.value
            try Task.checkCancellation()
            return jpeg
        } onCancel: {
            work.cancel()
        }
    }

    nonisolated static func normalize(_ source: EntryPhotoSource, maxBytes: Int,
                                      maxDimension: Int) throws -> Data
    {
        defer { source.discardFile() }
        guard maxBytes > 0, maxDimension > 0 else { throw PhotoFailure.tooLarge }
        try Task.checkCancellation()
        let image = try raster(from: source, maxDimension: maxDimension)
        var edge = min(max(image.width, image.height), maxDimension)
        while true {
            try Task.checkCancellation()
            let pixels = try resize(image, maxDimension: edge)
            for quality in [0.85, 0.65, 0.45] {
                try Task.checkCancellation()
                let jpeg = try encode(pixels, quality: quality)
                if jpeg.count <= maxBytes {
                    return jpeg
                }
            }
            guard edge > 1 else { throw PhotoFailure.tooLarge }
            edge = max(1, edge * 3 / 4)
        }
    }

    private nonisolated static func raster(from source: EntryPhotoSource,
                                           maxDimension: Int) throws -> CGImage
    {
        switch source {
            case let .library(data):
                // Decode only a downsampled frame and use Image I/O's EXIF orientation transform.
                let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
                let options = [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: maxDimension,
                    kCGImageSourceShouldCacheImmediately: true,
                ] as CFDictionary
                guard let source = CGImageSourceCreateWithData(data as CFData, sourceOptions),
                      let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, options)
                else {
                    throw PhotoFailure.unreadable
                }
                return thumbnail
            case let .libraryFile(url):
                // Stream from disk so large HEIC originals do not spike app memory as full Data buffers.
                let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
                let options = [
                    kCGImageSourceCreateThumbnailFromImageAlways: true,
                    kCGImageSourceCreateThumbnailWithTransform: true,
                    kCGImageSourceThumbnailMaxPixelSize: maxDimension,
                    kCGImageSourceShouldCacheImmediately: true,
                ] as CFDictionary
                guard let source = CGImageSourceCreateWithURL(url as CFURL, sourceOptions),
                      let thumbnail = CGImageSourceCreateThumbnailAtIndex(source, 0, options)
                else {
                    throw PhotoFailure.unreadable
                }
                return thumbnail
            #if os(iOS)
                case let .camera(photo):
                    guard let image = photo.cgImage else { throw PhotoFailure.unreadable }
                    let oriented = CIImage(cgImage: image)
                        .oriented(photo.imageOrientation.exifOrientation)
                    let extent = oriented.extent
                    let size = self.boundedSize(
                        width: Int(extent.width),
                        height: Int(extent.height),
                        maxDimension: maxDimension
                    )
                    let scaled = oriented
                        .transformed(by: CGAffineTransform(
                            translationX: -extent.minX,
                            y: -extent.minY
                        ))
                        .transformed(by: CGAffineTransform(
                            scaleX: size.width / extent.width,
                            y: size.height / extent.height
                        ))
                    guard let raster = Self.ciContext.createCGImage(
                        scaled,
                        from: CGRect(origin: .zero, size: size)
                    ) else {
                        throw PhotoFailure.unreadable
                    }
                    return raster
            #endif
        }
    }

    private nonisolated static let ciContext = CIContext()

    private nonisolated static func boundedSize(width: Int, height: Int,
                                                maxDimension: Int) -> CGSize
    {
        let scale = min(1, Double(maxDimension) / Double(max(width, height)))
        return CGSize(
            width: max(1, (Double(width) * scale).rounded()),
            height: max(1, (Double(height) * scale).rounded())
        )
    }

    private nonisolated static func resize(_ image: CGImage, maxDimension: Int) throws -> CGImage {
        let size = self.boundedSize(
            width: image.width,
            height: image.height,
            maxDimension: maxDimension
        )
        let rect = CGRect(origin: .zero, size: size)
        let colorSpace = CGColorSpace(name: CGColorSpace.sRGB) ?? CGColorSpaceCreateDeviceRGB()
        guard let context = CGContext(data: nil, width: Int(size.width), height: Int(size.height),
                                      bitsPerComponent: 8, bytesPerRow: 0, space: colorSpace,
                                      bitmapInfo: CGImageAlphaInfo.noneSkipLast.rawValue)
        else {
            throw PhotoFailure.unreadable
        }
        context.setFillColor(red: 1, green: 1, blue: 1, alpha: 1)
        context.fill(rect)
        context.interpolationQuality = .high
        context.draw(image, in: rect)
        guard let pixels = context.makeImage() else { throw PhotoFailure.unreadable }
        return pixels
    }

    nonisolated static func stripEncoderMetadata(from jpeg: Data) throws -> Data {
        try jpeg.withUnsafeBytes { (bytes: UnsafeRawBufferPointer) in
            guard bytes.count >= 4, bytes[0] == 0xFF,
                  bytes[1] == 0xD8 else { throw PhotoFailure.unreadable }
            var clean = Data([0xFF, 0xD8])
            var offset = 2
            var frameComponents: Int?
            while offset < bytes.count {
                try Task.checkCancellation()
                guard bytes[offset] == 0xFF else { throw PhotoFailure.unreadable }
                repeat {
                    offset += 1
                } while offset < bytes.count && bytes[offset] == 0xFF
                guard bytes.count - offset >= 3 else {
                    throw PhotoFailure.unreadable
                }
                let length = Int(bytes[offset + 1]) << 8 | Int(bytes[offset + 2])
                guard length >= 2,
                      length < bytes.count - offset else { throw PhotoFailure.unreadable }
                let end = offset + 1 + length
                let payload = offset + 3
                switch bytes[offset] {
                    case 0xE0 ... 0xEF, 0xFE:
                        // Drop all application segments and comments, including encoder-generated metadata.
                        offset = end
                        continue
                    case 0xC0:
                        guard frameComponents == nil, length >= 8,
                              bytes[payload] == 8 else { throw PhotoFailure.unreadable }
                        let count = Int(bytes[payload + 5])
                        guard count == 1 || count == 3,
                              length == 8 + 3 * count else { throw PhotoFailure.unreadable }
                        frameComponents = count
                    case 0xC4, 0xDB, 0xDD:
                        // Huffman tables, quantization tables, and restart interval.
                        break
                    case 0xDA:
                        // A single baseline scan must end directly at EOI, with no later metadata
                        // or trailer.
                        guard let count = frameComponents, length == 6 + 2 * count,
                              bytes[payload] == count,
                              bytes[end - 3] == 0, bytes[end - 2] == 63, bytes[end - 1] == 0,
                              scanEndsAtEOI(bytes, start: end)
                        else { throw PhotoFailure.unreadable }
                        clean.append(0xFF)
                        clean.append(contentsOf: bytes[offset...])
                        return clean
                    default:
                        throw PhotoFailure.unreadable
                }
                clean.append(0xFF)
                clean.append(contentsOf: bytes[offset ..< end])
                offset = end
            }
            throw PhotoFailure.unreadable
        }
    }

    private nonisolated static func scanEndsAtEOI(_ bytes: UnsafeRawBufferPointer,
                                                  start: Int) -> Bool
    {
        var offset = start
        while offset < bytes.count {
            let prefix = offset
            offset += 1
            guard bytes[prefix] == 0xFF else { continue }
            while offset < bytes.count && bytes[offset] == 0xFF {
                offset += 1
            }
            guard offset < bytes.count else { return false }
            switch bytes[offset] {
                case 0x00 where offset == prefix + 1, 0xD0 ... 0xD7:
                    offset += 1
                case 0xD9:
                    return prefix > start && offset == bytes.count - 1
                default:
                    return false
            }
        }
        return false
    }

    private nonisolated static func encode(_ pixels: CGImage, quality: Double) throws -> Data {
        let data = NSMutableData()
        guard let destination = CGImageDestinationCreateWithData(
            data as CFMutableData,
            UTType.jpeg.identifier as CFString,
            1,
            nil
        ) else {
            throw PhotoFailure.unreadable
        }
        CGImageDestinationAddImage(
            destination,
            pixels,
            [kCGImageDestinationLossyCompressionQuality: quality] as CFDictionary
        )
        guard CGImageDestinationFinalize(destination) else { throw PhotoFailure.unreadable }
        return try self.stripEncoderMetadata(from: data as Data)
    }
}

enum PhotoFailure: Error, Equatable {
    case cameraDenied
    case cameraUnavailable
    case unreadable
    case tooLarge

    var message: LocalizedStringResource {
        switch self {
            case .cameraDenied: "Camera access is off. You can use Settings or choose a photo instead."
            case .cameraUnavailable: "The camera is unavailable. You can choose a photo instead."
            case .unreadable: "Could not read this photo. Try another photo."
            case .tooLarge: "Could not make this photo small enough. Try another photo."
        }
    }
}

#if os(iOS)
    private extension UIImage.Orientation {
        var exifOrientation: CGImagePropertyOrientation {
            switch self {
                case .up: .up
                case .upMirrored: .upMirrored
                case .down: .down
                case .downMirrored: .downMirrored
                case .left: .left
                case .leftMirrored: .leftMirrored
                case .right: .right
                case .rightMirrored: .rightMirrored
                @unknown default: .up
            }
        }
    }
#endif
