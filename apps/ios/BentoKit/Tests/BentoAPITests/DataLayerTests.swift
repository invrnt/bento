import Foundation
#if canImport(FoundationNetworking)
import FoundationNetworking
#endif
import XCTest
@testable import BentoAPI
@testable import BentoData

struct Row: Identifiable, Sendable, Equatable, Codable {
    let id: Int
}

/// Pages served from a script: `pages[cursor]`, or an error.
final class ScriptedPages: @unchecked Sendable {
    private let lock = NSLock()
    var pages: [String: CursorPage<Row>]
    var failure: (any Error)?
    private(set) var asked: [(String?, Int)] = []

    init(_ pages: [String: CursorPage<Row>]) {
        self.pages = pages
    }

    func fetch(_ cursor: String?, _ limit: Int) throws -> CursorPage<Row> {
        try lock.withLock {
            asked.append((cursor, limit))
            if let failure { throw failure }
            return pages[cursor ?? ""] ?? CursorPage(items: [], nextCursor: nil)
        }
    }
}

@MainActor
final class PagingTests: XCTestCase {
    func testPagesAppendDedupeAndEnd() async {
        let script = ScriptedPages([
            "": CursorPage(items: [Row(id: 1), Row(id: 2)], nextCursor: "c2"),
            "c2": CursorPage(items: [Row(id: 2), Row(id: 3)], nextCursor: "c3"),
            "c3": CursorPage(items: [Row(id: 4)], nextCursor: "c3"),
        ])
        let pager = CursorPager<Row>(pageSize: 2, firstPageSize: 10) { cursor, limit in
            try script.fetch(cursor, limit)
        }
        await pager.loadFirstPage()
        XCTAssertEqual(pager.items.map(\.id), [1, 2])
        XCTAssertEqual(pager.phase, .idle)
        await pager.loadMore()
        XCTAssertEqual(pager.items.map(\.id), [1, 2, 3])
        await pager.loadMore()
        // A cursor that comes back unchanged ends the list.
        XCTAssertEqual(pager.items.map(\.id), [1, 2, 3, 4])
        XCTAssertEqual(pager.phase, .endReached)
        XCTAssertFalse(pager.hasMore)
        await pager.loadMore()
        XCTAssertEqual(script.asked.map(\.0), [nil, "c2", "c3"])
        XCTAssertEqual(script.asked.map(\.1), [10, 2, 2])
    }

    func testRefreshStartsOverAndKeepsItemsUntilItAnswers() async {
        let script = ScriptedPages(["": CursorPage(items: [Row(id: 1)], nextCursor: nil)])
        let pager = CursorPager<Row>(initialItems: [Row(id: 9)]) { cursor, limit in try script.fetch(cursor, limit) }
        XCTAssertEqual(pager.items.map(\.id), [9], "the UI cache shows first")
        await pager.refresh()
        XCTAssertEqual(pager.items.map(\.id), [1])
        script.pages[""] = CursorPage(items: [Row(id: 5), Row(id: 1)], nextCursor: nil)
        await pager.refresh()
        XCTAssertEqual(pager.items.map(\.id), [5, 1])
    }

    func testFailuresBecomeProblems() async {
        let script = ScriptedPages([:])
        script.failure = APIError.http(HTTPProblem(status: 503, code: "storage_unavailable"))
        let pager = CursorPager<Row> { cursor, limit in try script.fetch(cursor, limit) }
        await pager.loadFirstPage()
        XCTAssertEqual(pager.phase, .failed(APIProblem(code: "storage_unavailable", status: 503)))
        XCTAssertTrue(pager.hasMore)
        script.failure = nil
        script.pages[""] = CursorPage(items: [Row(id: 1)], nextCursor: nil)
        await pager.loadFirstPage()
        XCTAssertEqual(pager.items.map(\.id), [1])
    }

    func testAllPagesReadsUntilTheEnd() async throws {
        let script = ScriptedPages([
            "": CursorPage(items: [Row(id: 1)], nextCursor: "a"),
            "a": CursorPage(items: [Row(id: 2)], nextCursor: nil),
        ])
        let rows = try await allPages { cursor, limit in try script.fetch(cursor, limit) }
        XCTAssertEqual(rows.map(\.id), [1, 2])
    }
}

final class ErrorMappingTests: XCTestCase {
    func testErrorBodies() {
        let validation = HTTPProblem.from(status: 422, body: Data(#"{"detail":[{"loc":["query","limit"]}]}"#.utf8))
        XCTAssertEqual(validation.code, "validation_failed")
        XCTAssertEqual(validation.kind, .validation)
        XCTAssertEqual(HTTPProblem.from(status: 401, body: nil).code, "api_token_required")
        XCTAssertEqual(HTTPProblem.from(status: 404, body: Data("not json".utf8)).code, "not_found")
        XCTAssertEqual(HTTPProblem.from(status: 502, body: nil).code, "http_502")
        XCTAssertEqual(HTTPProblem.from(status: 410, body: nil).kind, .gone)
        let flood = HTTPProblem.from(status: 429, body: Data(#"{"error":{"code":"flood","details":{"retry_after_seconds":12}}}"#.utf8))
        XCTAssertEqual(flood.retryAfterSeconds, 12)
    }

    func testThrownErrorsMapToAPIErrors() {
        XCTAssertEqual(APIError.from(URLError(.timedOut)), .stalled)
        XCTAssertEqual(APIError.from(URLError(.cannotConnectToHost)), .network(URLError.cannotConnectToHost.rawValue))
        XCTAssertNil(APIError.from(URLError(.cancelled)), "cancellation stays cancellation")
        XCTAssertNil(APIError.from(CancellationError()))
        XCTAssertEqual(APIError.from(EngineAPIErrorStandIn.unavailable), .engineUnavailable)
        XCTAssertTrue(APIError.stalled.isRetryable)
        XCTAssertFalse(APIError.decoding("x").isRetryable)
        XCTAssertEqual(APIProblem(URLError(.notConnectedToInternet)).code, APIProblem.network)
        XCTAssertEqual(APIProblem(APIError.engineUnavailable).code, APIProblem.engine)
    }

    func testAttemptKeepsCancellation() async throws {
        let failed = try await attempt { () -> Int in throw APIError.http(HTTPProblem(status: 409, code: "conflict")) }
        XCTAssertEqual(try? failed.get(), nil)
        do {
            _ = try await attempt { () -> Int in throw CancellationError() }
            XCTFail("expected cancellation")
        } catch {
            XCTAssertTrue(error is CancellationError)
        }
    }

    func testSpaceErrorsAreReportedOutsideTheSpacesRoutes() async throws {
        let errors = SpaceErrors()
        let reports = errors.errors.stream()
        let transport = SpaceErrorTransport(RecordingTransport { request in
            if request.path == "/api/drive/folders" || request.path == "/api/spaces/s1" {
                throw APIError.http(HTTPProblem(status: 404, code: SpaceError.notFound))
            }
            return APIResponse(status: 200, body: Data(#"{"items":[],"next_cursor":null}"#.utf8))
        }, errors: errors)
        let api = BentoEndpoints(transport: transport)
        _ = try? await api.spaceDetail(spaceId: "s1")
        _ = try? await api.createFolder(body: FolderCreateRequest(name: "x", spaceId: "s2"))
        var iterator = reports.makeAsyncIterator()
        let first = await iterator.next()
        XCTAssertEqual(first, SpaceError(code: SpaceError.notFound, spaceID: "s2"))

        let recovered = errors.recovered.stream()
        errors.watch("s3")
        _ = try await api.driveItems(space: "s3")
        var recoveredIterator = recovered.makeAsyncIterator()
        let back = await recoveredIterator.next()
        XCTAssertEqual(back, "s3")
    }
}

private enum EngineAPIErrorStandIn: Error { case unavailable }

final class EventsTests: XCTestCase {
    func testTheParserFollowsTheEventStreamRules() {
        var parser = SSEParser()
        let bytes = "retry: 3000\r\n: ping\r\nevent: ready\r\ndata: {\"topics\":\r\ndata: [\"library\"]}\r\n\r\nevent: cha"
        var events = parser.feed(Data(bytes.utf8))
        XCTAssertEqual(events, [ServerEvent(event: "ready", data: "{\"topics\":\n[\"library\"]}")])
        XCTAssertEqual(parser.retryMilliseconds, 3000)
        events = parser.feed(Data("nge\ndata: {\"topics\":[\"sync\",\"jobs\"]}\n\r".utf8))
        XCTAssertEqual(events, [])
        events = parser.feed(Data("\n".utf8))
        XCTAssertEqual(events.first?.event, "change")
        XCTAssertEqual(events.first?.topics, ["sync", "jobs"])
    }

    func testBackoffDoublesFromTheServerHint() {
        let backoff = Backoff()
        XCTAssertEqual(backoff.delay(failures: 1, serverRetryMilliseconds: 3000), .seconds(3))
        XCTAssertEqual(backoff.delay(failures: 2, serverRetryMilliseconds: 3000), .seconds(6))
        XCTAssertEqual(backoff.delay(failures: 9, serverRetryMilliseconds: nil), .seconds(30))
    }

    func testTopicsMapToWhatTheyFeed() {
        XCTAssertEqual(Topic.of(ServerEvent(event: "change", data: #"{"topics":["sync"]}"#)),
                       [.activity, .devices, .account])
        XCTAssertEqual(Topic.of(ServerEvent(event: "change", data: #"{"topics":["new_topic"]}"#)), Set(Topic.allCases))
        XCTAssertNil(Topic.of(ServerEvent(event: "change", data: "nope")))
    }

    func testTheStreamReachesReadyThroughTheVerifiedClient() async throws {
        StubEngine.reset { request in
            request.url?.path == "/api/events"
                ? StubAnswer(headers: ["Content-Type": "text/event-stream"],
                             body: Data("retry: 10\nevent: ready\ndata: {\"topics\":[]}\n\nevent: change\ndata: {\"topics\":[\"library\"]}\n\n".utf8))
                : .json("{}")
        }
        let (client, _) = StubEngine.client()
        let events = EventsClient(client: client).events()
        var received: [ServerEvent] = []
        for await event in events {
            received.append(event)
            // The stream ends (as after `max_seconds`) and comes back: everything is invalidated once.
            if received.count == 4 { break }
        }
        XCTAssertEqual(received.map(\.event), ["ready", "change", "change", "ready"])
        XCTAssertEqual(received[2].topics, EventsClient.allTopics)
    }

    func testInvalidationsCoalesceTheTimeline() async throws {
        let invalidations = Invalidations(timelineWindow: .milliseconds(200))
        let stream = invalidations.topics()
        var iterator = stream.makeAsyncIterator()
        invalidations.invalidate(.timeline, .drive)
        invalidations.invalidate(.timelineContent)
        invalidations.invalidate(.timeline)
        let first = await iterator.next()
        let second = await iterator.next()
        let third = await iterator.next()
        XCTAssertEqual(first, [.drive])
        XCTAssertEqual(second, [.timeline])
        XCTAssertEqual(third, [.timeline, .timelineContent], "one merged trailing emission")
    }

    @MainActor
    func testLiveTopicsBumpVersions() async throws {
        let invalidations = Invalidations(timelineWindow: nil)
        let live = LiveTopics(invalidations)
        let before = live.version(.drive)
        invalidations.invalidate(.drive)
        for _ in 0..<100 where live.version(.drive) == before { try await Task.sleep(for: .milliseconds(5)) }
        XCTAssertEqual(live.version(.drive), before + 1)
        XCTAssertEqual(live.version(.albums), 0)
    }
}

final class CacheTests: XCTestCase {
    private var directory: URL!

    override func setUp() {
        directory = FileManager.default.temporaryDirectory.appendingPathComponent("cache-\(UUID().uuidString)")
    }

    override func tearDown() {
        try? FileManager.default.removeItem(at: directory)
    }

    func testUiCacheIsBoundToVaultSpaceAndSchema() {
        let cache = UiCache(directory: directory, schemaVersion: "1")
        cache.bindVault("v1")
        cache.write("drive", items: [Row(id: 1)])
        cache.write("drive", items: [Row(id: 2)], space: SpaceRef(id: "s1"))
        XCTAssertEqual(cache.read("drive", as: Row.self), [Row(id: 1)])
        XCTAssertEqual(cache.read("drive", as: Row.self, space: SpaceRef(id: "s1")), [Row(id: 2)])
        XCTAssertNil(UiCache(directory: directory, schemaVersion: "2").read("drive", as: Row.self))
        cache.write("drive", items: [Row(id: 1)])
        cache.retainSpaces([String]())
        XCTAssertNil(cache.read("drive", as: Row.self, space: SpaceRef(id: "s1")))
        cache.bindVault("v2")
        XCTAssertNil(cache.read("drive", as: Row.self))
    }

    func testVersionedImagesComeFromDiskAndRequestsAreShared() async throws {
        let fetches = Locked(0)
        let decoder = FakeDecoder()
        let disk = ImageDiskCache(directory: directory)
        func loader() -> BentoImageLoader {
            BentoImageLoader(decoder: decoder, disk: disk) { path in
                fetches.update { $0 += 1 }
                try await Task.sleep(for: .milliseconds(50))
                return Data(path.utf8)
            }
        }
        let first = loader()
        let image = BentoImage.thumbnail("a1", etag: "e1")
        async let one = first.load(image)
        async let two = first.load(image)
        let (a, b) = try await (one, two)
        XCTAssertTrue(a === b)
        XCTAssertEqual(fetches.get(), 1, "one request for every view that waits")
        XCTAssertEqual(a.image as? String, "/api/assets/a1/thumbnail?size=256")
        XCTAssertTrue(first.cached(image) === a)

        // A new loader (the next start) finds it on disk without asking the engine.
        let second = loader()
        _ = try await second.load(image)
        XCTAssertEqual(fetches.get(), 1)
        // Unversioned images are not kept on disk.
        _ = try await second.load(.preview("a1"))
        _ = try await loader().load(.preview("a1"))
        XCTAssertEqual(fetches.get(), 3)
        second.evict(assetID: "a1")
        XCTAssertNil(second.cached(image))
    }

    func testTheLastViewLeavingCancelsTheRequest() async throws {
        let started = Locked(false)
        let loader = BentoImageLoader(decoder: FakeDecoder(), disk: nil) { _ in
            started.set(true)
            try await Task.sleep(for: .seconds(30))
            return Data()
        }
        let task = Task { try await loader.load(.thumbnail("a1")) }
        for _ in 0..<200 where !started.get() { try await Task.sleep(for: .milliseconds(5)) }
        task.cancel()
        let clock = ContinuousClock()
        let start = clock.now
        _ = try? await task.value
        XCTAssertLessThan(clock.now - start, .seconds(5))
    }

    func testThumbnailSizes() {
        XCTAssertEqual(ThumbnailSize.atLeast(100), .small)
        XCTAssertEqual(ThumbnailSize.atLeast(300), .medium)
        XCTAssertEqual(ThumbnailSize.atLeast(5000), .large)
        XCTAssertEqual(AssetPaths.playback("a1"), "/api/assets/a1/playback")
        XCTAssertEqual(BentoImage.thumbnail("a1", etag: "e").cacheKey, "bento:thumbnail:a1:256:e")
    }
}

struct FakeDecoder: ImageDecoding {
    func decode(_ data: Data, maxPixelSize: Int?) -> DecodedImage? {
        DecodedImage(image: String(decoding: data, as: UTF8.self), cost: data.count)
    }
}
