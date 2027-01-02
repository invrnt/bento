import XCTest
@testable import BentoEngine

final class ServerProofTests: XCTestCase {
    /// Same vector as `sec01_server_proof_matches_the_kotlin_test_vector` in `bento-ffi/src/server_proof.rs`.
    func testMatchesTheEngineTestVector() {
        XCTAssertEqual(
            ServerProof.proof(serverKey: "server-key-0123456789abcdef0123456789", port: 41000, nonce: "nonce-0123456789ab"),
            "gUIkCMgwLLTTAlQIPwi9Rt5QVQlaB93G7MgR42IWw8g"
        )
    }

    func testVerifyRejectsMissingOrForeignProofs() {
        let proof = ServerProof.proof(serverKey: "k", port: 1, nonce: "n")
        XCTAssertTrue(ServerProof.verify(proof, serverKey: "k", port: 1, nonce: "n"))
        XCTAssertFalse(ServerProof.verify(nil, serverKey: "k", port: 1, nonce: "n"))
        XCTAssertFalse(ServerProof.verify(proof, serverKey: "k", port: 2, nonce: "n"))
        XCTAssertFalse(ServerProof.verify(proof, serverKey: "other", port: 1, nonce: "n"))
    }

    func testCredentialsAreFreshAndURLSafe() {
        let first = ApiCredentials.random()
        let second = ApiCredentials.random()
        XCTAssertNotEqual(first, second)
        XCTAssertEqual(first.token.count, 43)
        XCTAssertNil(first.token.rangeOfCharacter(from: CharacterSet(charactersIn: "+/=")))
        XCTAssertGreaterThanOrEqual(ServerProof.nonce().count, 16)
    }
}
