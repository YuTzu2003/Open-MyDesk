import Foundation

@main struct SignalingSmoke {
    static func main() async throws {
        let base = CommandLine.arguments[1]
        for (input, expected) in [
            ("https://example.com/key", "wss://example.com/key/ws"),
            ("wss://example.com/key/ws/", "wss://example.com/key/ws"),
            ("example.com/key", "wss://example.com/key/ws"),
            ("wss://example.com", "wss://example.com/ws"),
            ("wss://example.com/a%2Fb", "wss://example.com/a%2Fb/ws")
        ] {
            let actual = try SignalingClient.websocketURL(input).absoluteString
            precondition(actual == expected, "unexpected endpoint: \(actual)")
        }
        try await SignalingClient.ping(base + "/secret-key")
        print("PASS: server URL normalization and keyed WebSocket ping")
    }
}
