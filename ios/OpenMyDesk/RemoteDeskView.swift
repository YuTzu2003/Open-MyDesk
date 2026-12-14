import SwiftUI
import UniformTypeIdentifiers

struct RemoteDeskView: View {
    @ObservedObject var model: RemoteConnectionModel
    let onClose: () -> Void
    @State private var chooseFiles = false
    @State private var keyboard = false
    @State private var showControls = false
    @State private var showKeypad = false
    @State private var modifiers: Set<Int> = []
    @State private var mouseMode = false
    @State private var cursor = CGPoint(x: 0.5, y: 0.5)
    @State private var gestureStartCursor = CGPoint(x: 0.5, y: 0.5)
    @State private var scrollMode = false
    @State private var dragging = false
    @State private var rightClick = false
    @State private var lockOnDisconnect = false
    @State private var lastDelta = CGSize.zero

    var body: some View {
        GeometryReader { proxy in
            ZStack(alignment: .topTrailing) {
                ZStack {
                    Color.black
                    if let image = model.frame {
                        Image(uiImage: image).resizable()
                            .frame(width: renderedSize(in: proxy.size, image: image).width, height: renderedSize(in: proxy.size, image: image).height)
                            .frame(width: proxy.size.width, height: proxy.size.height)
                    } else {
                        VStack(spacing: 12) { ProgressView().tint(.white); Text(model.status).foregroundStyle(.white) }
                    }
                }
                .overlay(alignment: .topLeading) {
                    if mouseMode, let image = model.frame {
                        let p = cursorPosition(in: proxy.size, image: image, location: cursor)
                        Image(systemName: "cursorarrow").font(.system(size: 13, weight: .semibold)).foregroundStyle(.white).shadow(color: .black, radius: 2)
                            .position(x: p.x + 5, y: p.y + 7).allowsHitTesting(false)
                    }
                }
                    .contentShape(Rectangle())
                    .gesture(DragGesture(minimumDistance: 0)
                        .onChanged { value in
                            guard model.allowControl, let image = model.frame else { return }
                            if scrollMode {
                                let dy = value.translation.height - lastDelta.height
                                let dx = value.translation.width - lastDelta.width
                                if abs(dx) > 2 || abs(dy) > 2 { model.scroll(Int(dx * 2), Int(-dy * 2)); lastDelta = value.translation }
                            } else if mouseMode {
                                if lastDelta == .zero { gestureStartCursor = cursor }
                                let size = renderedSize(in: proxy.size, image: image)
                                cursor = CGPoint(x: clamp(gestureStartCursor.x + value.translation.width / max(size.width, 1)), y: clamp(gestureStartCursor.y + value.translation.height / max(size.height, 1)))
                                moveCursor(image)
                                lastDelta = value.translation
                            } else {
                                let point = pixelPoint(value.location, in: proxy.size, image: image)
                                let desktop = desktopSize(image)
                                cursor = CGPoint(x: CGFloat(point.x) / max(1, desktop.width - 1), y: CGFloat(point.y) / max(1, desktop.height - 1))
                                model.move(point.x, point.y)
                                if !dragging && hypot(value.translation.width, value.translation.height) > 7 {
                                    dragging = true; model.mouseButton(button: rightClick ? 2 : 1, pressed: true)
                                }
                            }
                        }
                        .onEnded { value in
                            defer { dragging = false; lastDelta = .zero }
                            guard model.allowControl, model.frame != nil, !scrollMode else { return }
                            if !mouseMode, let image = model.frame {
                                let final = pixelPoint(value.location, in: proxy.size, image: image)
                                model.move(final.x, final.y)
                            } else if mouseMode, let image = model.frame { moveCursor(image) }
                            if dragging { model.mouseButton(button: rightClick ? 2 : 1, pressed: false) }
                            else if !mouseMode || hypot(value.translation.width, value.translation.height) < 7 { model.click(rightClick ? 2 : 1) }
                        })
                VStack(alignment: .trailing, spacing: 8) {
                    Button { withAnimation(.easeInOut(duration: 0.2)) { showControls.toggle() } } label: {
                        Image(systemName: showControls ? "xmark" : "ellipsis").font(.headline).foregroundStyle(.black)
                            .frame(width: 44, height: 44).background(Color(white: 0.8).opacity(0.85), in: Circle())
                    }.accessibilityLabel(showControls ? "關閉功能選單" : "開啟功能選單")
                    if showControls {
                        ScrollView {
                            VStack(alignment: .leading, spacing: 10) {
                                Text(model.peerName ?? "遠端桌面").font(.headline)
                                Text(model.status).font(.caption).foregroundStyle(.secondary)
                                LazyVGrid(columns: [GridItem(.flexible()), GridItem(.flexible()), GridItem(.flexible())], spacing: 8) {
                                controlButton(mouseMode ? "滑鼠" : "觸控", icon: mouseMode ? "cursorarrow" : "hand.point.up.left", selected: mouseMode, enabled: model.allowControl) { mouseMode.toggle(); scrollMode = false }
                                controlButton("捲動", icon: "arrow.up.and.down", selected: scrollMode, enabled: model.allowControl) { scrollMode.toggle() }
                                controlButton(rightClick ? "右鍵" : "左鍵", icon: "computermouse", selected: rightClick, enabled: model.allowControl) { rightClick.toggle() }
                                controlButton("遠端鍵盤", icon: "keyboard", selected: showKeypad, enabled: model.allowControl) { showKeypad.toggle(); keyboard = false; showControls = false }
                                controlButton("手機輸入", icon: "textformat", selected: keyboard, enabled: model.allowControl) { keyboard.toggle(); showKeypad = false; showControls = false }
                                controlButton("檔案", icon: "doc.badge.arrow.up") { chooseFiles = true; showControls = false }
                                controlButton(model.audioMuted ? "靜音" : "音訊", icon: model.audioMuted ? "speaker.slash.fill" : "speaker.wave.2.fill", selected: model.audioMuted) { model.toggleAudio() }
                                controlButton("鎖定", icon: "lock.fill", enabled: model.allowControl) { model.lockScreen() }
                                }
                                Toggle("中斷時鎖定", isOn: $lockOnDisconnect).font(.caption).onChange(of: lockOnDisconnect) { _, value in model.setLockOnDisconnect(value) }
                                if let url = model.downloadedURL { ShareLink(item: url) { Label("分享下載檔案", systemImage: "square.and.arrow.up") } }
                                ForEach(model.remoteFiles) { file in if !file.folder { Button { model.download(file) } label: { Label(file.name, systemImage: "arrow.down.to.line") } } }
                                Button("結束連線", role: .destructive) { releaseModifiers(); onClose() }
                            }.padding(12)
                        }.frame(width: 240).frame(maxHeight: max(180, proxy.size.height - 100))
                            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18))
                    }
                }.padding(.top, proxy.safeAreaInsets.top + 8).padding(.trailing, max(proxy.safeAreaInsets.trailing, 12))
                if showKeypad {
                    VStack { Spacer(); RemoteKeypad(modifiers: $modifiers, onKey: sendShortcut, onClose: { releaseModifiers(); showKeypad=false }) }
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .ignoresSafeArea()
        .statusBarHidden(true)
        .background(RemoteKeyboard(isActive: $keyboard, onText: { model.type($0) }, onKey: { model.key($0) }).frame(width: 0, height: 0))
        .fileImporter(isPresented: $chooseFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            switch result { case .success(let urls): model.sendFiles(urls); case .failure(let error): model.status = "選擇檔案失敗：\(error.localizedDescription)" }
        }
        .onDisappear { releaseModifiers() }
    }
    private func sendShortcut(_ code: Int) {
        model.chord(code, modifiers: modifiers.sorted())
        modifiers.removeAll()
    }
    private func releaseModifiers() { modifiers.removeAll() }
    private func controlIcon(_ title: LocalizedStringKey, icon: String, selected: Bool = false) -> some View {
        VStack(spacing: 4) {
            Image(systemName: icon).font(.system(size: 17, weight: .semibold)).frame(height: 20)
            Text(title).font(.system(size: 10, weight: .medium)).lineLimit(1)
        }
        .foregroundStyle(Color.black)
        .frame(width: 58, height: 52)
        .background(selected ? Color(white: 0.95).opacity(0.9) : Color(white: 0.78).opacity(0.82), in: RoundedRectangle(cornerRadius: 13))
    }
    private func controlButton(_ title: LocalizedStringKey, icon: String, selected: Bool = false, enabled: Bool = true, action: @escaping () -> Void) -> some View {
        Button(action: action) { controlIcon(title, icon: icon, selected: selected).opacity(enabled ? 1 : 0.4) }
            .buttonStyle(.plain).disabled(!enabled).accessibilityLabel(Text(title))
            .accessibilityAddTraits(selected ? .isSelected : [])
    }
    private func clamp(_ value: CGFloat) -> CGFloat { min(1, max(0, value)) }
    private func renderedSize(in area: CGSize, image: UIImage) -> CGSize {
        let desktop = desktopSize(image)
        guard desktop.width > 0, desktop.height > 0 else { return .zero }
        let scale = min(area.width / desktop.width, area.height / desktop.height)
        return CGSize(width: desktop.width * scale, height: desktop.height * scale)
    }
    private func cursorPosition(in area: CGSize, image: UIImage?, location: CGPoint) -> CGPoint {
        guard let image, image.size.width > 0, image.size.height > 0 else { return .zero }
        let size = renderedSize(in: area, image: image)
        return CGPoint(x: (area.width - size.width) / 2 + location.x * size.width, y: (area.height - size.height) / 2 + location.y * size.height)
    }
    private func moveCursor(_ image: UIImage) {
        let size = desktopSize(image)
        model.move(Int(cursor.x * max(0, size.width - 1)), Int(cursor.y * max(0, size.height - 1)))
    }
    private func desktopSize(_ image: UIImage) -> CGSize {
        model.desktopSize.width > 0 && model.desktopSize.height > 0 ? model.desktopSize : image.size
    }
    private func pixelPoint(_ point: CGPoint, in area: CGSize, image: UIImage?) -> (x: Int, y: Int) {
        guard let image else { return (0,0) }
        guard let mapped = RemoteGeometry.point(point, area: area, image: desktopSize(image), desktop: desktopSize(image)) else { return (0,0) }
        return (Int(mapped.x), Int(mapped.y))
    }
}
