import Foundation

enum RemoteGeometry {
    static func point(_ point: CGPoint, area: CGSize, image: CGSize, desktop: CGSize) -> CGPoint? {
        guard area.width > 0, area.height > 0, image.width > 0, image.height > 0, desktop.width > 0, desktop.height > 0 else { return nil }
        let scale = min(area.width / image.width, area.height / image.height)
        let width = image.width * scale, height = image.height * scale
        let x = min(1, max(0, (point.x - (area.width - width) / 2) / width))
        let y = min(1, max(0, (point.y - (area.height - height) / 2) / height))
        return CGPoint(x: (x * max(0, desktop.width - 1)).rounded(.down), y: (y * max(0, desktop.height - 1)).rounded(.down))
    }
}
