import Foundation

/// Fresh credentials for one start of the loopback API (`architecture/android-runtime.md` §2.1, shared by iOS):
/// two independent 32-byte random values. A token dies with the server that accepted it.
public struct ApiCredentials: Sendable, Equatable {
    public let token: String
    public let serverKey: String

    public init(token: String, serverKey: String) {
        self.token = token
        self.serverKey = serverKey
    }

    public static func random() -> ApiCredentials {
        ApiCredentials(
            token: Data.secureRandom(count: 32).base64URLEncoded,
            serverKey: Data.secureRandom(count: 32).base64URLEncoded
        )
    }
}
