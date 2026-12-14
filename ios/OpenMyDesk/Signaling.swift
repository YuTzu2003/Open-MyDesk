import Foundation

struct SignalingClient {
    static func websocketURL(_ input: String) throws -> URL {
        var value = input.trimmingCharacters(in: .whitespacesAndNewlines)
        while value.hasSuffix("/") { value.removeLast() }
        if value.hasSuffix("/ws") { value = String(value.dropLast(3)) }
        guard !value.isEmpty else { throw SignalingError.badURL }
        if value.hasPrefix("https://") { value = "wss://" + value.dropFirst(8) }
        else if value.hasPrefix("http://") { value = "ws://" + value.dropFirst(7) }
        else if !value.contains("://") { value = "wss://" + value }
        guard var c = URLComponents(string: value), let scheme = c.scheme, let host = c.host,
              scheme == "wss" || (scheme == "ws" && (host == "localhost" || host == "127.0.0.1" || host.hasPrefix("192.168.") || host.hasPrefix("10."))) else { throw SignalingError.badURL }
        let path = c.percentEncodedPath.trimmingCharacters(in: CharacterSet(charactersIn: "/"))
        c.percentEncodedPath = path.isEmpty ? "/ws" : "/" + path + "/ws"
        guard let url = c.url else { throw SignalingError.badURL }; return url
    }
    static func ping(_ input: String) async throws {
        let socket = URLSession.shared.webSocketTask(with: try websocketURL(input)); socket.resume(); defer { socket.cancel(with: .goingAway, reason: nil) }
        try await socket.send(.string("{\"type\":\"ping\"}"))
        let reply = try await withThrowingTaskGroup(of: URLSessionWebSocketTask.Message.self) { group in
            group.addTask { try await socket.receive() }
            group.addTask { try await Task.sleep(for: .seconds(10)); throw SignalingError.timeout }
            let result = try await group.next()!; group.cancelAll(); return result
        }
        let text: String
        switch reply { case .string(let s): text = s; case .data(let d): text = String(decoding: d, as: UTF8.self); @unknown default: throw SignalingError.notOpenMyDesk }
        guard let data = text.data(using: .utf8), let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any], object["type"] as? String == "pong" else { throw SignalingError.notOpenMyDesk }
    }
}
enum SignalingError: LocalizedError {
    case badURL, timeout, notOpenMyDesk
    var errorDescription: String? { switch self {
    case .badURL: "伺服器網址格式錯誤。請填入 wss:// 開頭的 Open-MyDesk 協調伺服器網址。"
    case .timeout: "伺服器逾時，請檢查網址與網路。"
    case .notOpenMyDesk: "伺服器沒有回覆 Open-MyDesk 協定。"
    } }
}
