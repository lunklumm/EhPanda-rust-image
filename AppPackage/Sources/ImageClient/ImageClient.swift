import AnimatedImageFeature
import AppModels
public import AppTools
import ComposableArchitecture
public import Dependencies
import EhPandaCore
import Foundation
import ImageIO
public import Photos
public import SwiftUI
import Synchronization

public struct ImageClient: Sendable {
    public struct ImageAsset: Sendable {
        public let image: UIImage
        public let data: Data

        /// Render / export routing for this asset: `true` → SDWebImage (animated),
        /// `false` → Kingfisher / `UIImage` (still). Decided from the actual bytes, not the
        /// request URL. See `Data.isAnimatedImageData`.
        public var isAnimated: Bool {
            data.isAnimatedImageData || image.hasAnimatedFrames
        }
    }

    public let prefetchImages: @Sendable ([URL]) -> Void
    public let saveImageDataToPhotoLibrary: @Sendable (Data) async -> Bool
    public var dataCache: DataCache
    public var urlSession: URLSession = .shared
}

extension ImageClient {
    public static var live: Self {
        @Dependency(\.dataCache) var injectedDataCache
        let dataCache = injectedDataCache
        return .init(
            prefetchImages: { urls in
                Task {
                    // Every reader cell's appearance asks for its own overlapping window, so the
                    // same page can be prefetched several times before the first request lands.
                    // Claiming the cache keys once turns those calls into one transfer; a later
                    // prefetch after completion is a cache hit instead of another download.
                    let claimed = await ReaderImagePrefetchCoordinator.shared.claim(urls)
                    await Self.prefetchReaderImages(claimed.map(\.url), dataCache: dataCache)
                    await ReaderImagePrefetchCoordinator.shared.release(claimed.map(\.key))
                }
            },
            saveImageDataToPhotoLibrary: { data in
                await Self.saveImageDataToPhotoLibrary(data)
            },
            dataCache: dataCache
        )
    }

    public static func saveImageDataToPhotoLibrary(_ data: Data) async -> Bool {
        do {
            try await PHPhotoLibrary.shared().performChanges {
                let request = PHAssetCreationRequest.forAsset()
                request.addResource(with: .photo, data: data, options: nil)
            }
            return true
        } catch {
            // The caller presents the existing save-failed notification.
            return false
        }
    }

    // Exports read the same owned bytes the reader display caches, so save/share/copy
    // route by image content (DES-1) instead of the request URL's extension.
    public func fetchImageAsset(url: URL) async -> Result<ImageAsset, any Error> {
        await Result.Swift::init {
            let data = try await Self.readerImageData(
                url: url, dataCache: dataCache, urlSession: urlSession
            )
            guard let image = data.decodedImage else {
                throw AppError.parseFailed
            }
            return ImageAsset(image: image, data: data)
        }
    }

    public func fetchReaderImageAsset(
        url: URL,
        pageURL: URL? = nil,
        onProgress: (@MainActor @Sendable (Double) -> Void)? = nil
    ) async -> ImageAsset? {
        if let cached = Self.cachedReaderImageAsset(for: url) {
            return cached
        }
        do {
            let data = try await Self.readerImageData(
                url: url, dataCache: dataCache, urlSession: urlSession,
                pageURL: pageURL, onProgress: onProgress
            )
            guard let decoded = data.decodedImage else { return nil }
            let image = data.isAnimatedImageData ? decoded : (decoded.preparingForDisplay() ?? decoded)
            let asset = ImageAsset(image: image, data: data)
            Self.rememberReaderImageAsset(asset, for: url)
            return asset
        } catch {
            // This optional reader API intentionally maps fetch or decode failure to no image asset.
            return nil
        }
    }

    public static func readerImageData(
        url: URL,
        dataCache: DataCache,
        urlSession: URLSession,
        pageURL: URL? = nil,
        onProgress: (@MainActor @Sendable (Double) -> Void)? = nil
    ) async throws -> Data {
        if url.isFileURL {
            return try Data(contentsOf: url)
        }
        let cacheKeys = url.imageCacheKeys
        if let data = await dataCache.data(forKeys: cacheKeys) {
            // A known placeholder (limit/login wall) that was cached before this
            // guard existed must not be re-served; purge it and re-fetch so a
            // since-lifted limit recovers on its own.
            if ImagePlaceholderFingerprint.match(data) == nil {
                return data
            }
            do {
                try await dataCache.removeData(forKeys: cacheKeys)
            } catch {
                // Removing a stale placeholder is best-effort; the network refetch still proceeds.
            }
        }
        let data = try await downloadReaderData(
            url: url, urlSession: urlSession, pageURL: pageURL, onProgress: onProgress
        )
        // E-H serves limit/login placeholders as valid 200 images; reject them as the
        // errors they are (matching the download pipeline) so they're never cached,
        // displayed, or exported as the real page.
        if let placeholder = ImagePlaceholderFingerprint.match(data) {
            throw placeholder.error
        }
        // Only cache image sources so a 200 carrying an HTML/error body (e.g. an
        // unexpected notice page) can't poison the key until expiry. Header-level
        // validation avoids constructing a second UIImage/SDAnimatedImage here;
        // the display path still builds the image it draws. Animations ImageIO
        // does not enumerate (for example animated WebP) keep the decoder fallback.
        guard isDecodableImageData(data) || data.decodedImage != nil else {
            throw AppError.parseFailed
        }
        // Store under the primary key only. Reads check the stable alias first and
        // it's non-nil for ~all page URLs, so also writing the absolute-URL alias
        // doubled disk + memory for an entry that retrieval never reaches.
        if let primaryKey = cacheKeys.first {
            do {
                try await dataCache.store(data, forKey: primaryKey)
            } catch {
                // Cache population is best-effort and must not turn a successful fetch into an error.
            }
        }
        return data
    }

    // Buffers through `data(for:)` for every caller. The previous progress path
    // iterated `URLSession.AsyncBytes` one byte at a time, which suspended the
    // task once per byte and made multi-megabyte pages CPU-bound. The reader
    // shows an indeterminate indicator instead of paying that cost.
    private static func downloadReaderData(
        url: URL,
        urlSession: URLSession,
        pageURL: URL?,
        onProgress: (@MainActor @Sendable (Double) -> Void)?
    ) async throws -> Data {
        let data: Data
        if urlSession === URLSession.shared {
            data = try await RustReaderImageDownloader.download(imageURL: url, pageURL: pageURL)
        } else {
            // Test/stub sessions keep the recorded URLSession path.
            let (responseData, response) = try await urlSession.data(for: URLRequest(url: url))
            try validateReaderResponse(response)
            data = responseData
        }
        if let onProgress {
            await onProgress(1)
        }
        return data
    }

    private static func validateReaderResponse(_ response: URLResponse) throws {
        guard let httpResponse = response as? HTTPURLResponse,
              (200..<300).contains(httpResponse.statusCode) else {
            throw AppError.networkingFailed
        }
    }

    private static func isDecodableImageData(_ data: Data) -> Bool {
        guard let source = CGImageSourceCreateWithData(data as CFData, nil) else { return false }
        return CGImageSourceGetCount(source) > 0
    }
}

extension ImageClient {
    /// Maximum reader-prefetch transfers in flight. This leaves most Rust image
    /// client slots for the pages the reader is currently showing, so a visible
    /// page never queues behind the whole prefetch window.
    private static let maxConcurrentReaderPrefetch = 2

    private static func prefetchReaderImages(_ urls: [URL], dataCache: DataCache) async {
        await withTaskGroup(of: Void.self) { group in
            var iterator = urls.makeIterator()
            for _ in 0..<maxConcurrentReaderPrefetch {
                guard let url = iterator.next() else { break }
                group.addTask { await Self.loadPrefetchedImage(url, dataCache: dataCache) }
            }
            while await group.next() != nil {
                guard let url = iterator.next() else { continue }
                group.addTask { await Self.loadPrefetchedImage(url, dataCache: dataCache) }
            }
        }
    }

    private static func loadPrefetchedImage(_ url: URL, dataCache: DataCache) async {
        do {
            _ = try await readerImageData(url: url, dataCache: dataCache, urlSession: .shared)
        } catch {
            // Prefetch failures are intentionally ignored: the foreground load retries.
        }
    }

    /// Returns the decoded reader image retained for this app session. The
    /// SwiftUI reader page cell is recreated when it is recycled, so without
    /// this it would re-read and re-decode a page that had already been shown.
    public static func cachedReaderImageAsset(for url: URL) -> ImageAsset? {
        ReaderImageAssetMemoryCache.shared.value(for: url)
    }

    private static func rememberReaderImageAsset(_ asset: ImageAsset, for url: URL) {
        ReaderImageAssetMemoryCache.shared.store(asset, for: url)
    }
}

private final class ReaderImageAssetMemoryCache: Sendable {
    private struct Entry: Sendable {
        let asset: ImageClient.ImageAsset
        let cost: Int
    }

    private struct State: Sendable {
        var entries: [String: Entry] = [:]
        var order: [String] = []
        var totalCost = 0
    }

    static let shared = ReaderImageAssetMemoryCache()

    private let state = Mutex(State())
    private let costLimit = Int(min(ProcessInfo.processInfo.physicalMemory / 12, 384 * 1024 * 1024))
    private let countLimit = 40

    func value(for url: URL) -> ImageClient.ImageAsset? {
        state.withLock { state in
            let key = key(for: url)
            guard let entry = state.entries[key] else { return nil }
            moveToMostRecent(key, in: &state)
            return entry.asset
        }
    }

    func store(_ asset: ImageClient.ImageAsset, for url: URL) {
        state.withLock { state in
            let key = key(for: url)
            if let previous = state.entries.removeValue(forKey: key) {
                state.totalCost -= previous.cost
                state.order.removeAll { $0 == key }
            }
            let entry = Entry(asset: asset, cost: cost(of: asset))
            state.entries[key] = entry
            state.order.append(key)
            state.totalCost += entry.cost
            trimToLimits(&state)
        }
    }

    private func moveToMostRecent(_ key: String, in state: inout State) {
        guard let index = state.order.firstIndex(of: key) else { return }
        _ = state.order.remove(at: index)
        state.order.append(key)
    }

    private func trimToLimits(_ state: inout State) {
        while state.totalCost > costLimit || state.order.count > countLimit {
            guard !state.order.isEmpty else { return }
            let key = state.order.removeFirst()
            if let entry = state.entries.removeValue(forKey: key) {
                state.totalCost -= entry.cost
            }
        }
    }

    private func cost(of asset: ImageClient.ImageAsset) -> Int {
        let width = asset.image.size.width * asset.image.scale
        let height = asset.image.size.height * asset.image.scale
        let bitmapBytes = Int(max(width * height, 1)) * 4
        return max(bitmapBytes + asset.data.count, 1)
    }

    private func key(for url: URL) -> String {
        url.imageCacheKeys.first ?? url.absoluteString
    }
}

/// Bridges the reader's image download to the Rust image pipeline (retry,
/// cookie/UA/Referer headers, header/tail validation, expired-URL refresh).
private enum RustReaderImageDownloader {
    private struct Reply: Decodable {
        let ok: Bool
        let path: String?
        let errorCode: String?
    }

    static func download(imageURL: URL, pageURL: URL?) async throws -> Data {
        let outcome = await Task.detached(priority: .userInitiated) {
            Self.fetch(imageURL: imageURL, pageURL: pageURL)
        }.value
        switch outcome {
        case .success(let data):
            return data
        case .failure(let error):
            throw error
        }
    }

    private static func fetch(imageURL: URL, pageURL: URL?) -> Result<Data, AppError> {
        let pointer = callFetch(
            cookie: cookieHeader(),
            imageURL: imageURL.absoluteString,
            pageURL: pageURL?.absoluteString ?? ""
        )
        guard let pointer else { return .failure(.webImageFailed) }
        let text = String(cString: pointer)
        ehpanda_free_string(pointer)
        guard let data = text.data(using: .utf8) else { return .failure(.parseFailed) }
        let reply: Reply
        do {
            reply = try JSONDecoder().decode(Reply.self, from: data)
        } catch {
            return .failure(.parseFailed)
        }
        guard reply.ok, let path = reply.path,
              let fileData = FileManager.default.contents(atPath: path) else {
            return .failure(mapError(reply.errorCode))
        }
        return .success(fileData)
    }

    private static func callFetch(
        cookie: String, imageURL: String, pageURL: String
    ) -> UnsafeMutablePointer<CChar>? {
        cookie.withCString { cookiePointer in
            imageURL.withCString { imagePointer in
                pageURL.withCString { pagePointer in
                    ehpanda_fetch_image(cookiePointer, imagePointer, pagePointer)
                }
            }
        }
    }

    private static func cookieHeader() -> String {
        let storage = HTTPCookieStorage.shared
        let urls = [
            "https://e-hentai.org/",
            "https://exhentai.org/",
            "https://forums.e-hentai.org/index.php",
            "https://s.exhentai.org/"
        ]
        var merged: [String: String] = [:]
        for string in urls {
            guard let url = URL(string: string),
                  let cookies = storage.cookies(for: url) else { continue }
            for cookie in cookies where !cookie.value.isEmpty {
                merged[cookie.name] = cookie.value
            }
        }
        return merged
            .map { "\($0.key)=\($0.value)" }
            .sorted()
            .joined(separator: "; ")
    }

    private static func mapError(_ code: String?) -> AppError {
        switch code {
        case "auth_required":
            return .loginRequired
        case "not_found":
            return .notFound
        case "parse_failed", "invalid_image", "image_truncated", "image_decode_failed":
            return .parseFailed
        case "rate_limited", "network_timeout", "network", "http_status":
            return .networkingFailed
        default:
            return .webImageFailed
        }
    }
}

/// Serializes prefetch admission by the reader image cache key, so overlapping prefetch windows
/// cannot start duplicate transfers for a page that is already in flight.
private actor ReaderImagePrefetchCoordinator {
    static let shared = ReaderImagePrefetchCoordinator()

    private var inFlight = Set<String>()

    func claim(_ urls: [URL]) -> [(url: URL, key: String)] {
        var accepted = [(url: URL, key: String)]()
        for url in urls {
            let key = url.imageCacheKeys.first ?? url.absoluteString
            if inFlight.insert(key).inserted {
                accepted.append((url: url, key: key))
            }
        }
        return accepted
    }

    func release(_ keys: [String]) {
        for key in keys {
            inFlight.remove(key)
        }
    }
}

// MARK: API
public enum ImageClientKey: DependencyKey {
    public static let liveValue = ImageClient.live
    public static let previewValue = ImageClient.noop
    public static let testValue = ImageClient.unimplemented
}

extension DependencyValues {
    public var imageClient: ImageClient {
        get { self[ImageClientKey.self] }
        set { self[ImageClientKey.self] = newValue }
    }
}

// MARK: Test
extension ImageClient {
    public static var noop: Self {
        @Dependency(\.dataCache) var dataCache
        return .init(
            prefetchImages: { _ in },
            saveImageDataToPhotoLibrary: { _ in false },
            dataCache: dataCache
        )
    }

    public static func placeholder<Result>() -> Result { fatalError() }

    public static var unimplemented: Self {
        @Dependency(\.dataCache) var dataCache
        return .init(
            prefetchImages: IssueReporting.unimplemented(placeholder: placeholder()),
            saveImageDataToPhotoLibrary: IssueReporting.unimplemented(placeholder: placeholder()),
            dataCache: dataCache
        )
    }
}
