import Foundation

enum DeviceID {
    static func normalize(_ value: String) -> String? {
        let bytes = value.utf8.filter { $0 != 45 && ![9, 10, 11, 12, 13, 32].contains($0) }
        guard bytes.count == 12, bytes.allSatisfy({ (48...57).contains($0) || (65...90).contains($0) || (97...122).contains($0) }) else { return nil }
        return String(decoding: bytes, as: UTF8.self).uppercased()
    }
}
