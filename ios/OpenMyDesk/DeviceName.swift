import Foundation
import UIKit

enum DeviceName {
    static var defaultName: String {
        var size = 0
        guard sysctlbyname("hw.machine", nil, &size, nil, 0) == 0, size > 0, size < 128 else { return UIDevice.current.model }
        var buffer = [CChar](repeating: 0, count: size)
        guard sysctlbyname("hw.machine", &buffer, &size, nil, 0) == 0 else { return UIDevice.current.model }
        let identifier = String(cString: buffer)
        let names = ["iPhone13,1":"iPhone 12 mini", "iPhone13,2":"iPhone 12", "iPhone13,3":"iPhone 12 Pro", "iPhone13,4":"iPhone 12 Pro Max", "iPhone14,5":"iPhone 13", "iPhone14,7":"iPhone 14", "iPhone15,4":"iPhone 15", "iPhone17,3":"iPhone 16"]
        return names[identifier] ?? (identifier.hasPrefix("iPhone") ? "iPhone (\(identifier))" : UIDevice.current.model)
    }
    static func normalized(_ value: String) -> String {
        String(value.unicodeScalars.filter { !CharacterSet.controlCharacters.contains($0) }.prefix(40)).trimmingCharacters(in:.whitespacesAndNewlines)
    }
}
