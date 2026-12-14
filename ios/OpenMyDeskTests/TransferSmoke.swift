import Foundation
@main struct Smoke {
    static func main() async throws {
        let args = CommandLine.arguments
        precondition(DeviceID.normalize("abcd-1234 ef56") == "ABCD1234EF56")
        precondition(DeviceID.normalize("abcd/1234ef56") == nil)
        let letters = try RemoteTransferTarget("openmydesk://transfer?v=1&mode=p2p&signal=wss%3A%2F%2Fexample.com%2Fws&id=abcd1234ef56&code=ABC234")
        precondition(letters.id == "ABCD1234EF56")
        let remote = try RemoteTransferTarget("openmydesk://transfer?v=1&mode=p2p&signal=wss%3A%2F%2Fexample.com%2Fws&id=123456789012&code=ABC234&name=Test")
        precondition(remote.id == "123456789012" && remote.code == "ABC234" && remote.server == "wss://example.com/ws")
        do { _ = try RemoteTransferTarget("openmydesk://transfer?v=1&mode=p2p&signal=ws%3A%2F%2Fexample.com&id=123456789012&code=ABC234"); fatalError("insecure QR accepted") } catch {}
        let target = try TransferTarget(args[1])
        precondition(target.name == "Test Mac")
        do { _ = try TransferTarget("openmydesk://transfer?v=2"); fatalError("invalid QR accepted") } catch {}
        let info = try await PinnedSession(target).info()
        precondition(info.name == "Test Mac")
        let result = try await PinnedSession(target).upload([URL(fileURLWithPath: args[2])])
        precondition(result == 1)
        let wrong = args[1].replacingOccurrences(of: target.fingerprint, with: String(repeating: "0", count: 64))
        do { _ = try await PinnedSession(try TransferTarget(wrong)).info(); fatalError("wrong certificate accepted") } catch {}
        print("PASS: LAN and P2P QR parsing, secure signaling requirement, pinned HTTPS info, file upload, wrong certificate rejection")
    }
}
