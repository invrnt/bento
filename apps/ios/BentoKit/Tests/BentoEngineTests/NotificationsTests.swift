import Foundation
import XCTest
@testable import BentoEngine

final class NotificationsTests: XCTestCase {
    private final class Clock: @unchecked Sendable {
        var now = Date(timeIntervalSince1970: 1_000_000)
    }

    private final class FakeCenter: NotificationPosting, @unchecked Sendable {
        struct Posted: Equatable {
            var identifier: String
            var thread: String
            var text: NotificationText
            var passive: Bool
        }

        private let lock = NSLock()
        private var stored: [Posted] = []
        private var removedIDs: [String] = []

        var posted: [Posted] { lock.withLock { stored } }
        var removed: [String] { lock.withLock { removedIDs } }

        func post(identifier: String, thread: String, text: NotificationText, passive: Bool) {
            let entry = Posted(identifier: identifier, thread: thread, text: text, passive: passive)
            lock.withLock { stored.append(entry) }
        }

        func remove(identifiers: [String]) { lock.withLock { removedIDs += identifiers } }
    }

    func testEventsParseLikeKotlin() {
        XCTAssertEqual(
            NotifierEvent.parse(event: "transfer_progress", payloadJSON: """
                {"kind":"backup","done":3,"total":10,"bytes_done":300,"bytes_total":1000,"paused":true}
                """),
            .transferProgress(kind: .backup, done: 3, total: 10, bytesDone: 300, bytesTotal: 1000, paused: true)
        )
        XCTAssertEqual(NotifierEvent.parse(event: "transfer_finished", payloadJSON: #"{"kind":"IMPORT","count":2}"#),
                       .transferFinished(kind: .import, count: 2, failed: 0))
        XCTAssertEqual(NotifierEvent.parse(event: "attention", payloadJSON: #"{"code":"recovery_kit","count":1}"#),
                       .attention(code: "recovery_kit", count: 1))
        XCTAssertEqual(NotifierEvent.parse(event: "pairing_request",
                                           payloadJSON: #"{"request_id":"r1","device_name":"Mac","platform":"macos"}"#),
                       .pairingRequest(requestID: "r1", deviceName: "Mac", platform: "macos"))
        XCTAssertEqual(NotifierEvent.parse(event: "new_device", payloadJSON: #"{"device_id":"d1"}"#),
                       .unknown("new_device"), "a missing field is an unknown event")
        XCTAssertEqual(NotifierEvent.parse(event: "attention", payloadJSON: "not json"), .unknown("attention"))
        XCTAssertEqual(NotifierEvent.parse(event: "later", payloadJSON: "{}"), .unknown("later"))
    }

    func testPolicyCoalescesProgressAndAttention() {
        let clock = Clock()
        let policy = NotificationPolicy(clock: { clock.now })
        let moving = NotifierEvent.transferProgress(kind: .backup, done: 1, total: 9, bytesDone: 1, bytesTotal: 9,
                                                    paused: false)
        let paused = NotifierEvent.transferProgress(kind: .backup, done: 1, total: 9, bytesDone: 1, bytesTotal: 9,
                                                    paused: true)
        XCTAssertEqual(policy.decide(moving), .progress(moving))
        XCTAssertEqual(policy.decide(moving), .ignore, "at most once a second")
        XCTAssertEqual(policy.decide(paused), .progress(paused), "a pause shows at once")
        clock.now += 1.1
        XCTAssertEqual(policy.decide(paused), .progress(paused))

        XCTAssertEqual(policy.decide(.transferFinished(kind: .backup, count: 10, failed: 2)),
                       .finished(kind: .backup, summaryCount: 8))
        XCTAssertEqual(policy.decide(.transferFinished(kind: .upload, count: 10, failed: 0)),
                       .finished(kind: .upload, summaryCount: 0))

        XCTAssertEqual(policy.decide(.attention(code: "upload_failed", count: 0)),
                       .attention(code: "upload_failed", count: 1))
        XCTAssertEqual(policy.decide(.attention(code: "upload_failed", count: 3)), .ignore, "once a day per code")
        XCTAssertEqual(policy.decide(.attention(code: "space_join_request", count: 1)),
                       .attention(code: "space_join_request", count: 1))
        XCTAssertEqual(policy.decide(.attention(code: "space_join_request", count: 1)),
                       .attention(code: "space_join_request", count: 1), "space news is never coalesced")
        clock.now += 24 * 60 * 60 + 1
        XCTAssertEqual(policy.decide(.attention(code: "upload_failed", count: 3)),
                       .attention(code: "upload_failed", count: 3))
    }

    func testSpanishAndEnglishCopy() {
        let spanish = NotificationContent(strings: HostStrings(localization: "es"))
        XCTAssertEqual(spanish.backupSummary(count: 18).title, "Listo: 18 fotos respaldadas")
        XCTAssertEqual(spanish.backupSummary(count: 1).title, "Listo: 1 foto respaldada")
        XCTAssertEqual(spanish.attention(code: "session_revoked", count: 1),
                       NotificationText(title: "Bento se desconectó de Telegram",
                                        body: "Vuelve a conectar para seguir respaldando. Tu biblioteca sigue aquí.",
                                        target: .reconnect))
        XCTAssertEqual(spanish.attention(code: "upload_failed", count: 2).title, "2 archivos no se pudieron subir")
        XCTAssertEqual(spanish.attention(code: "space_joined", count: 1).target, .activity)
        XCTAssertEqual(
            spanish.attention(code: "space_removed", count: 1).title,
            "Ya no estás en un espacio compartido"
        )
        XCTAssertEqual(spanish.attention(code: "something_new", count: 1).title, "Bento necesita tu atención")
        XCTAssertEqual(spanish.pairingRequest(requestID: "r1", deviceName: "Portátil de Ana").body,
                       "«Portátil de Ana» quiere unirse a tu nube. Toca para confirmar que eres tú.")
        XCTAssertEqual(spanish.deviceAdded(deviceID: "d1", name: "iPad").title, "Se añadió «iPad»")

        let english = NotificationContent(strings: HostStrings(localization: "en"))
        XCTAssertEqual(english.backupSummary(count: 1).title, "Done: 1 photo backed up")
        XCTAssertEqual(english.attention(code: "upload_failed", count: 1).title, "1 file couldn’t be uploaded")
        XCTAssertEqual(english.attention(code: "recovery_kit", count: 1).title, "Save your recovery kit")
    }

    func testEventsBecomeNotificationsWithTargets() {
        let center = FakeCenter()
        let notifications = BentoNotifications(center: center, strings: HostStrings(localization: "es"))
        let progress = ResultBox<NotifierEvent>()
        notifications.setProgressHandler { progress.set(.success($0)) }

        notifications.handle(event: "transfer_progress", payloadJSON: #"{"kind":"backup","done":1,"total":2}"#)
        XCTAssertTrue(center.posted.isEmpty, "progress stays in the app")
        XCTAssertNotNil(progress.get())

        notifications.handle(event: "transfer_finished", payloadJSON: #"{"kind":"backup","count":3,"failed":0}"#)
        notifications.handle(event: "attention", payloadJSON: #"{"code":"storage_full","count":1}"#)
        notifications.handle(event: "pairing_request",
                             payloadJSON: #"{"request_id":"r9","device_name":"Mac","platform":"macos"}"#)
        notifications.handle(event: "new_device", payloadJSON: #"{"device_id":"d4","name":"iPad"}"#)
        XCTAssertEqual(center.posted.map(\.identifier),
                       ["transfer.summary", "attention.storage_full", "device.request.r9", "device.added.d4"])
        XCTAssertEqual(center.posted.map(\.passive), [true, false, false, false])
        XCTAssertEqual(center.posted[2].text.target, .pairingRequest(requestID: "r9"))
        XCTAssertEqual(NotificationTarget(userInfo: center.posted[3].text.target.userInfo),
                       .deviceReview(deviceID: "d4"))
        XCTAssertEqual(NotificationTarget(userInfo: ["bento_target": "storage"]), .storage)
        XCTAssertNil(NotificationTarget(userInfo: ["bento_target": "pairing_request"]))

        notifications.clearAttention(codes: ["storage_full"])
        XCTAssertEqual(center.removed, ["attention.storage_full"])
    }
}
