import Foundation
import CryptoKit
import Security

struct TransferTarget: Equatable {
    let host: String, token: String, fingerprint: String, name: String
    let port: Int
    init(_ text: String) throws {
        guard let c = URLComponents(string: text), c.scheme == "openmydesk", c.host == "transfer" else { throw TransferError.invalidQR }
        let items = c.queryItems ?? []
        func value(_ key: String) -> String? { let matches = items.filter { $0.name == key }; return matches.count == 1 ? matches[0].value : nil }
        guard value("v") == "1", value("mode") == nil || value("mode") == "lan",
              let host = value("lan.host") ?? value("host"), !host.isEmpty,
              let rawPort = value("lan.port") ?? value("port"), let port = Int(rawPort), (1...65535).contains(port),
              let token = value("lan.token") ?? value("token"), !token.isEmpty,
              let fp = value("lan.fp") ?? value("fp"), fp.hasPrefix("sha256:"),
              fp.dropFirst(7).count == 64, fp.dropFirst(7).allSatisfy({ $0.isASCII && $0.isHexDigit }) else { throw TransferError.invalidQR }
        self.host = host; self.port = port; self.token = token; self.fingerprint = String(fp.dropFirst(7)).lowercased(); self.name = value("name") ?? host
    }
    func url(_ path: String) throws -> URL {
        var c = URLComponents(); c.scheme = "https"; c.host = host; c.port = port; c.path = path
        guard let url = c.url else { throw TransferError.invalidQR }; return url
    }
}
struct RemoteTransferTarget {
    let server: String, id: String, code: String, name: String
    init(_ text: String, verificationCode: String? = nil) throws {
        guard let c = URLComponents(string: text), c.scheme == "openmydesk", c.host == "transfer" else { throw TransferError.invalidQR }
        let items = c.queryItems ?? []
        func value(_ key: String) -> String? { let found = items.filter { $0.name == key }; return found.count == 1 ? found[0].value : nil }
        guard value("v") == "1", value("mode") == "p2p" || value("mode") == nil,
              let server = value("p2p.signal") ?? value("signal"),
              let url = URLComponents(string: server), url.scheme == "wss", url.host != nil,
              let id = value("p2p.id") ?? value("id"), DeviceID.normalize(id) != nil,
              let code = verificationCode ?? value("p2p.code") ?? value("code"), !code.isEmpty else { throw TransferError.invalidQR }
        self.server = server; self.id = DeviceID.normalize(id)!; self.code = code; self.name = value("name") ?? id
    }
}
enum TransferError: LocalizedError {
    case invalidQR, server(Int), invalidResponse, emptySelection
    var errorDescription: String? { switch self {
    case .invalidQR: "無法辨識此區網傳輸 QR Code。請重新在電腦開啟接收檔案。"
    case .server(let code): "電腦回應錯誤（HTTP \(code)），請確認接收畫面仍開啟。"
    case .invalidResponse: "電腦回應格式不正確。"
    case .emptySelection: "請先選擇檔案。"
    } }
}
struct ReceiverInfo: Decodable { let name: String; let `protocol`: Int; let max_file_bytes: UInt64; let max_total_bytes: UInt64; let max_files: Int }
final class PinnedSession: NSObject, URLSessionDelegate {
    let target: TransferTarget
    let verificationCode: String?
    init(_ target: TransferTarget, verificationCode: String? = nil) { self.target = target; self.verificationCode = verificationCode }
    func urlSession(_ session: URLSession, didReceive challenge: URLAuthenticationChallenge, completionHandler: @escaping (URLSession.AuthChallengeDisposition, URLCredential?) -> Void) {
        guard challenge.protectionSpace.authenticationMethod == NSURLAuthenticationMethodServerTrust,
              challenge.protectionSpace.host == target.host,
              let trust = challenge.protectionSpace.serverTrust,
              let chain = SecTrustCopyCertificateChain(trust) as? [SecCertificate], let certificate = chain.first else { completionHandler(.cancelAuthenticationChallenge, nil); return }
        let digest = SHA256.hash(data: SecCertificateCopyData(certificate) as Data).map { String(format: "%02x", $0) }.joined()
        guard digest == target.fingerprint else { completionHandler(.cancelAuthenticationChallenge, nil); return }
        completionHandler(.useCredential, URLCredential(trust: trust))
    }
    func request(_ path: String) throws -> URLRequest { var r = URLRequest(url: try target.url(path)); r.setValue("Bearer \(target.token)", forHTTPHeaderField: "Authorization"); if let verificationCode { r.setValue(verificationCode, forHTTPHeaderField: "X-OpenMyDesk-Code") }; return r }
    func info() async throws -> ReceiverInfo {
        let config = URLSessionConfiguration.ephemeral
        config.timeoutIntervalForRequest = 8
        config.timeoutIntervalForResource = 10
        let session = URLSession(configuration: config, delegate: self, delegateQueue: nil); defer { session.invalidateAndCancel() }
        let (data, response) = try await session.data(for: request("/info")); try check(response)
        let info = try JSONDecoder().decode(ReceiverInfo.self, from: data); guard info.protocol == 1 else { throw TransferError.invalidResponse }; return info
    }
    func upload(_ urls: [URL]) async throws -> Int {
        guard !urls.isEmpty else { throw TransferError.emptySelection }
        let boundary = "OpenMyDesk-\(UUID().uuidString)"
        let temporary = FileManager.default.temporaryDirectory.appendingPathComponent(UUID().uuidString)
        FileManager.default.createFile(atPath: temporary.path, contents: nil)
        defer { try? FileManager.default.removeItem(at: temporary) }
        let out = try FileHandle(forWritingTo: temporary); defer { try? out.close() }
        for url in urls {
            let access = url.startAccessingSecurityScopedResource(); defer { if access { url.stopAccessingSecurityScopedResource() } }
            let name = url.lastPathComponent.replacingOccurrences(of: "\"", with: "_").replacingOccurrences(of: "\r", with: "_").replacingOccurrences(of: "\n", with: "_")
            try out.write(contentsOf: Data("--\(boundary)\r\nContent-Disposition: form-data; name=\"file\"; filename=\"\(name)\"\r\nContent-Type: application/octet-stream\r\n\r\n".utf8))
            let input = try FileHandle(forReadingFrom: url); defer { try? input.close() }
            while let chunk = try input.read(upToCount: 256 * 1024), !chunk.isEmpty { try out.write(contentsOf: chunk) }
            try out.write(contentsOf: Data("\r\n".utf8))
        }
        try out.write(contentsOf: Data("--\(boundary)--\r\n".utf8)); try out.close()
        var r = try request("/upload"); r.httpMethod = "POST"; r.setValue("multipart/form-data; boundary=\(boundary)", forHTTPHeaderField: "Content-Type")
        let session = URLSession(configuration: .ephemeral, delegate: self, delegateQueue: nil); defer { session.invalidateAndCancel() }
        let (data, response) = try await session.upload(for: r, fromFile: temporary); try check(response)
        guard let count = try? JSONDecoder().decode(Int.self, from: data), count == urls.count else { throw TransferError.invalidResponse }; return count
    }
    private func check(_ response: URLResponse) throws { guard let http = response as? HTTPURLResponse else { throw TransferError.invalidResponse }; guard (200..<300).contains(http.statusCode) else { throw TransferError.server(http.statusCode) } }
}
