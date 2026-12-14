import Foundation

struct SavedComputer: Codable, Identifiable, Equatable {
    var id: String
    var name: String? = nil
    var specs: ComputerSpecs? = nil
    var favorite = false
    var lastConnected = Date()
}
enum ComputerFilter: String, CaseIterable, Identifiable {
    case recent = "最近連線"
    case favorites = "收藏"
    var id: String { rawValue }
}

struct ComputerSpecs: Codable, Equatable {
    var maker: String = ""
    var model: String = ""
    var processor: String = ""
    var threads: Int = 0
    var memory: UInt64 = 0
    var graphics: [String] = []
    var disks: [ComputerDisk] = []
    var system: String = ""
    var screens: [String] = []
}
struct ComputerDisk: Codable, Equatable {
    var name: String = ""
    var size: UInt64 = 0
    var free: UInt64 = 0
}
