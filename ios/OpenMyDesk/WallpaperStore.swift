import Foundation
import UIKit

enum WallpaperStore {
    private static var folder: URL {
        FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask)[0].appendingPathComponent("ComputerWallpapers", isDirectory: true)
    }
    static func url(for id: String) -> URL? {
        guard let id = DeviceID.normalize(id) else { return nil }
        return folder.appendingPathComponent(id).appendingPathExtension("jpg")
    }
    static func image(for id: String) -> UIImage? {
        guard let url = url(for: id) else { return nil }
        return UIImage(contentsOfFile: url.path)
    }
    static func save(_ data: Data, for id: String) throws {
        guard let url = url(for: id) else { return }
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        try data.write(to: url, options: [.atomic, .completeFileProtectionUntilFirstUserAuthentication])
    }
    static func remove(for id: String) {
        if let url = url(for: id) { try? FileManager.default.removeItem(at: url) }
    }
}
