import Foundation
@main struct GeometrySmoke {
    static func main() {
        let area = CGSize(width: 400, height: 800)
        let image = CGSize(width: 1600, height: 900)
        let desktop = CGSize(width: 1920, height: 1080)
        func point(_ x: CGFloat, _ y: CGFloat) -> CGPoint { RemoteGeometry.point(CGPoint(x:x,y:y),area:area,image:image,desktop:desktop)! }
        precondition(point(0,287.5).x == 0 && point(0,287.5).y == 0)
        precondition(point(200,400).x == 959 && point(200,400).y == 539)
        precondition(point(400,512.5).x == 1919 && point(400,512.5).y == 1079)
        print("PASS: scaled desktop coordinates, center, edges and letterboxing")
    }
}
