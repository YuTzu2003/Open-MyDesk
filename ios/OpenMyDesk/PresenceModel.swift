import Foundation
import Combine

enum DevicePresence: Equatable { case online, busy, offline, unknown }

@MainActor final class PresenceModel: ObservableObject {
    @Published var states: [String: DevicePresence] = [:]
    func refresh(server: String, ids: [String]) async {
        guard !server.isEmpty, !ids.isEmpty else { states = [:]; return }
        let socket: URLSessionWebSocketTask
        do { socket = URLSession.shared.webSocketTask(with: try SignalingClient.websocketURL(server)) }
        catch { states = [:]; return }
        socket.resume()
        defer { socket.cancel(with: .goingAway, reason: nil) }
        do {
            for id in ids {
                let data = try JSONSerialization.data(withJSONObject: ["type":"status_request", "data":["device_id":id]])
                try await socket.send(.string(String(decoding:data, as:UTF8.self)))
            }
            var result: [String: DevicePresence] = [:]
            try await withThrowingTaskGroup(of: [String:DevicePresence].self) { group in
                group.addTask {
                    var seen: [String:DevicePresence] = [:]
                    while seen.count < ids.count {
                        let reply = try await socket.receive()
                        let data: Data
                        switch reply { case .string(let text): data=Data(text.utf8); case .data(let bytes): data=bytes; @unknown default: continue }
                        guard let root=try? JSONSerialization.jsonObject(with:data) as? [String:Any], root["type"] as? String == "device_status", let payload=root["data"] as? [String:Any], let id=payload["device_id"] as? String, ids.contains(id), let online=payload["online"] as? Bool else { continue }
                        seen[id] = !online ? .offline : ((payload["busy"] as? Bool ?? false) ? .busy : .online)
                    }
                    return seen
                }
                group.addTask { try await Task.sleep(for:.seconds(8)); socket.cancel(with: .goingAway, reason: nil); throw CancellationError() }
                result = try await group.next() ?? [:]; group.cancelAll()
            }
            guard !Task.isCancelled else { return }; states = result
        } catch { guard !Task.isCancelled else { return }; states = [:] }
    }
}
