import CryptoKit
import Foundation

/// The engine's answer to `X-Bento-Nonce`: `base64url(HMAC-SHA256(serverKey, "bento-server-proof-v1|<port>|<nonce>"))`
/// (`bento-ffi/src/server_proof.rs`). Only the engine that received `serverKey` from this app can produce it.
public enum ServerProof {
    public static let nonceHeader = "X-Bento-Nonce"
    public static let proofHeader = "X-Bento-Proof"
    static let label = "bento-server-proof-v1"

    public static func proof(serverKey: String, port: Int, nonce: String) -> String {
        let key = SymmetricKey(data: Data(serverKey.utf8))
        let message = Data("\(label)|\(port)|\(nonce)".utf8)
        let mac = HMAC<SHA256>.authenticationCode(for: message, using: key)
        return Data(mac).base64URLEncoded
    }

    /// A new 16-byte nonce (base64url).
    public static func nonce() -> String {
        Data.secureRandom(count: 16).base64URLEncoded
    }

    /// Constant-time check of the proof a response carried.
    public static func verify(_ received: String?, serverKey: String, port: Int, nonce: String) -> Bool {
        guard let received else { return false }
        let expected = Data(proof(serverKey: serverKey, port: port, nonce: nonce).utf8)
        let given = Data(received.utf8)
        guard expected.count == given.count else { return false }
        return zip(expected, given).reduce(UInt8(0)) { $0 | ($1.0 ^ $1.1) } == 0
    }
}
