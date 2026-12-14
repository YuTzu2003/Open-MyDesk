import Foundation
@main struct PresenceSmoke {
    @MainActor static func main() async {
        let model = PresenceModel()
        await model.refresh(server:CommandLine.arguments[1] + "/secret-key", ids:["AAAABBBBCCCC", "DDDDEEEEFFFF"])
        precondition(model.states["AAAABBBBCCCC"] == .online)
        precondition(model.states["DDDDEEEEFFFF"] == .busy)
        print("PASS: server presence distinguishes online and busy")
    }
}
