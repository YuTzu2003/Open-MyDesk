import SwiftUI
import AVFoundation
import UniformTypeIdentifiers

@main struct OpenMyDeskApp: App { var body: some Scene { WindowGroup { ContentView() } } }
struct ContentView: View {
    @FocusState private var deviceIDFocused: Bool
    @State private var transferScanning = true
    @State private var scannerID = UUID()
    @State private var picker = false
    @State private var pickerOpenedForSession = false
    @State private var transferHelp = false
    @State private var showTransferCode = false
    @State private var transferCode = ""
    @State private var pendingTransferQR: String?
    @State private var lanTransferCode: String?
    @State private var transferFiles: [String] = []
    @State private var transferSending = false
    @State private var transferAttempt = UUID()
    @State private var localTransferFinished = false
    @State private var target: TransferTarget?
    @State private var info: ReceiverInfo?
    @State private var remoteTransferTarget: RemoteTransferTarget?
    @StateObject private var transferConnection = RemoteConnectionModel()
    @State private var busy = false
    @State private var message: String?
    @State private var rememberPassword = false
    @State private var pendingPassword = ""
    @State private var pendingID = ""
    @State private var settings = false
    @State private var remotePresented = false
    @State private var showConnection = false
    @State private var secretText = ""
    @State private var wallpaperRevision = 0
    @State private var computers: [SavedComputer] = []
    @State private var tab = 0
    @AppStorage("serverURL") private var serverURL = ""
    @AppStorage("deviceID") private var deviceID = ""
    @AppStorage("savedComputers") private var savedComputers = "[]"
    @StateObject private var remote = RemoteConnectionModel()
    @StateObject private var presence = PresenceModel()
    @State private var selectedComputer: SavedComputer?
    @Environment(\.scenePhase) private var scenePhase

    private var baseLayout: some View {
        Group {
            if tab == 0 { homePage } else { transferPage }
        }
        .safeAreaInset(edge: .bottom, spacing: 0) { bottomNavigation }
        .tint(.primary)
        
        .onAppear { loadComputers() }
        .task(id: serverURL + computers.map(\.id).joined(separator: ",") + String(describing:scenePhase)) {
            guard scenePhase == .active else { return }
            while !Task.isCancelled {
                await presence.refresh(server:serverURL,ids:Array(Set(computers.map(\.id))))
                try? await Task.sleep(for:.seconds(30))
            }
        }
    }
    private var baseView: some View {
        baseLayout
        .sheet(item: $selectedComputer) { computer in
            ComputerDetailsView(computer: computer)
        }
        .alert("檔案傳輸", isPresented: $transferHelp) {
            Button("知道了", role: .cancel) { }
        } message: {
            Text("在電腦開啟「接收檔案」，掃描 QR Code，連線後選擇檔案。請保持 App 開啟直到電腦確認儲存完成。")
        }
        .alert("輸入驗證碼", isPresented: $showTransferCode) {
            TextField("電腦顯示的驗證碼", text: $transferCode).textInputAutocapitalization(.characters).autocorrectionDisabled()
            Button("連線") {
                let code = transferCode.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
                if let qr = pendingTransferQR, !code.isEmpty { pendingTransferQR = nil; pair(qr, verificationCode: code) }
                else { message = "請輸入電腦顯示的驗證碼。"; busy = false }
            }
            Button("取消", role: .cancel) { pendingTransferQR = nil; busy = false; message = "已取消驗證。" }
        } message: { Text("請輸入電腦接收檔案視窗上的驗證碼。") }
        .fileImporter(isPresented: $picker, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            switch result { case .success(let urls): send(urls); case .failure(let error): message = error.localizedDescription }
        }
        .sheet(isPresented: $settings) { SettingsView(serverURL: $serverURL) }
    }
    private var connectionView: some View {
        baseView
        .sheet(isPresented: $showConnection) {
            NavigationStack {
                VStack(spacing: 20) {
                    Image(systemName: remote.connectionFinished ? "exclamationmark.circle" : (remote.needsSecret ? "lock.shield" : "desktopcomputer"))
                        .font(.system(size: 38)).foregroundStyle(.primary)
                        .frame(width: 74, height: 74).background(Color.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 22))
                    VStack(spacing: 6) {
                        Text(remote.needsSecret ? "驗證電腦" : (remote.connectionFinished ? "連線結束" : "正在連線")) .font(.title3.bold())
                        Text(pendingID).font(.subheadline.monospaced()).foregroundStyle(.secondary)
                        Text(remote.status).font(.subheadline).foregroundStyle(.secondary).multilineTextAlignment(.center)
                    }
                    if remote.needsSecret {
                        if remote.secretKind == "password" { SecureField("電腦遠端密碼", text: $secretText).textContentType(.password) }
                        else { TextField("一次性驗證碼", text: $secretText).textInputAutocapitalization(.characters) }
                        if remote.secretKind == "password" { Toggle("記住密碼", isOn: $rememberPassword).font(.subheadline) }
                        Button("驗證並連線") {
                            if remote.secretKind == "password" { pendingPassword = secretText }
                            remote.authenticate(secretText); secretText = ""
                        }.buttonStyle(.borderedProminent).disabled(secretText.isEmpty)
                    } else if !remote.connectionFinished {
                        ProgressView().controlSize(.large)
                    }
                    Button(remote.connectionFinished ? "關閉" : "取消連線") { remote.disconnect(); busy = false; showConnection = false }
                        .buttonStyle(.bordered)
                }.padding(24).frame(maxWidth: .infinity).navigationBarTitleDisplayMode(.inline)
            }.presentationDetents([.medium, .large]).interactiveDismissDisabled()
        }
        .fullScreenCover(isPresented: $remotePresented) { RemoteDeskView(model: remote, onClose: { remote.disconnect(); remotePresented=false }) }
        .onChange(of: remote.isConnected) { _, connected in
            busy = false
            if connected {
                if rememberPassword && !pendingPassword.isEmpty {
                    if !PasswordStore.save(pendingPassword, for: pendingID) { message = "無法儲存密碼，請檢查鑰匙圈。" }
                } else if !rememberPassword { PasswordStore.remove(pendingID) }
                pendingPassword = ""
                showConnection = false
                DispatchQueue.main.asyncAfter(deadline: .now() + 0.35) { remotePresented = true }
                rememberComputer(pendingID)
            }
        }
        .onChange(of: remote.peerName) { _, name in
            guard let name, !name.isEmpty, let index = computers.firstIndex(where: { $0.id == pendingID }) else { return }
            computers[index].name = name; persistComputers()
        }
        .onChange(of: remote.peerSpecs) { _, specs in
            guard let specs, let index = computers.firstIndex(where: { $0.id == pendingID }) else { return }
            computers[index].specs = specs; persistComputers()
        }
        .onChange(of: remote.wallpaper) { _, data in
            guard let data, !pendingID.isEmpty else { return }
            do { try WallpaperStore.save(data, for: pendingID); wallpaperRevision += 1 }
            catch { message = "無法儲存電腦桌布。" }
        }
        .onChange(of: remote.status) { _, value in message = value; if value == "已中斷" || value.hasPrefix("連線失敗") || value.contains("失敗") || value.contains("錯誤") || value.contains("找不到") { remotePresented = false; busy = false } }
    }
    var body: some View {
        connectionView
        .onChange(of: transferConnection.status) { _, value in
            message = value
            if value.contains("失敗") || value.contains("錯誤") || value.contains("找不到") || value.contains("拒絕") || value.contains("沒有可傳送") { busy = false; transferSending = false }
        }
        .onChange(of: transferConnection.connectionFinished) { _, finished in if finished { busy = false; transferSending = false } }
        .onChange(of: transferConnection.fileDropReady) { _, ready in if ready { openTransferPickerIfReady() } }
        .onChange(of: tab) { _, selected in if selected == 1 { openTransferPickerIfReady() } }
        .onChange(of: transferConnection.fileDropFinished) { _, finished in if finished { transferSending = false } }
        .onChange(of: transferConnection.fileDropFailed) { _, failed in if failed { transferSending = false } }
        .onChange(of: transferConnection.fileOfferSent) { _, sent in
            guard sent, transferSending else { return }
            let attempt = transferAttempt
            Task {
                try? await Task.sleep(for: .seconds(60))
                if transferAttempt == attempt && transferSending && transferConnection.fileDropProgress == nil {
                    transferSending = false
                    message = "尚未收到電腦的傳輸回應，請確認接收視窗仍開啟後重新選擇檔案。"
                }
            }
        }
        .onChange(of: remote.connectionFinished) { _, finished in if finished { busy = false } }
        .onChange(of: transferConnection.isConnected) { _, connected in
            if connected {
                busy = false; message = "正在等待電腦準備接收…"
                openTransferPickerIfReady()
                let scan = scannerID
                Task { try? await Task.sleep(for: .seconds(15))
                    if scannerID == scan && transferConnection.isConnected && !transferConnection.fileDropReady && transferFiles.isEmpty {
                        message = "已連線，請選擇要傳送的檔案。"
                    }
                }
            }
        }
        .onOpenURL { url in pair(url.absoluteString) }
    }

    private var bottomNavigation: some View {
        HStack(spacing: 0) {
            navigationButton("連線", icon:"desktopcomputer", index:0)
            navigationButton("檔案傳輸", icon:"arrow.left.arrow.right", index:1)
        }.padding(5).background(.regularMaterial, in:RoundedRectangle(cornerRadius:20))
            .padding(.horizontal, 12).padding(.top,6).padding(.bottom,4)
            .background(Color(uiColor:.systemBackground).opacity(0.94))
    }
    private func navigationButton(_ title: LocalizedStringKey, icon:String, index:Int) -> some View {
        Button { tab=index } label: {
            HStack(spacing:8) { Image(systemName:icon); Text(title) }.font(.subheadline.weight(.semibold))
                .frame(maxWidth:.infinity).frame(height:48).foregroundStyle(.primary)
                .background(tab == index ? Color.primary.opacity(0.1) : .clear, in:RoundedRectangle(cornerRadius:15))
        }.buttonStyle(.plain).accessibilityAddTraits(tab == index ? .isSelected : [])
    }
    private func presenceLabel(_ id:String) -> some View {
        let state = presence.states[id] ?? .unknown
        let label: LocalizedStringKey = state == .online ? "在線" : state == .busy ? "使用中" : state == .offline ? "伺服器未在線" : "狀態未知"
        let color: Color = state == .online ? .green : state == .busy ? .orange : .gray
        return HStack(spacing:5) { Circle().fill(color).frame(width:7,height:7); Text(label).font(.caption2) }.foregroundStyle(.white.opacity(0.9))
    }

    private var homePage: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment:.leading, spacing:24) {
                    brandHeader
                    VStack(alignment:.leading, spacing:16) {
                        Label("連線到電腦", systemImage:"display.and.arrow.down").font(.headline)
                        HStack(spacing: 10) {
                            TextField("輸入 12 位裝置 ID", text: $deviceID)
                                .font(.body.monospaced()).keyboardType(.asciiCapable)
                                .textInputAutocapitalization(.characters).autocorrectionDisabled()
                                .submitLabel(.done).focused($deviceIDFocused)
                                .onSubmit { deviceIDFocused = false }
                                .padding(.horizontal,12).frame(height: 48)
                                .background(Color.primary.opacity(0.065),in:RoundedRectangle(cornerRadius:12))
                            Button {
                                deviceIDFocused = false
                                if remote.isConnected { remotePresented=true } else { connectToComputer() }
                            } label: {
                                Image(systemName: remote.isConnected ? "arrow.up.right.square" : "arrow.right")
                                    .font(.headline).frame(width:48,height:48)
                                    .foregroundStyle(Color(uiColor: .systemBackground))
                                    .background(Color.primary, in: RoundedRectangle(cornerRadius:12))
                            }
                            .buttonStyle(.plain)
                            .opacity((DeviceID.normalize(deviceID) == nil && !remote.isConnected) || busy ? 0.4 : 1)
                            .disabled((DeviceID.normalize(deviceID) == nil && !remote.isConnected) || busy)
                            .accessibilityLabel(remote.isConnected ? "開啟遠端桌面" : "連線到電腦")
                        }
                        .onChange(of: deviceID) { _, value in
                            if DeviceID.normalize(value) != nil { deviceIDFocused = false }
                        }
                        if serverURL.isEmpty {
                            Button { settings=true } label: { Label("設定伺服器",systemImage:"globe") }.font(.footnote)
                        } else {
                            HStack(spacing:7) { Circle().fill(.green).frame(width:7,height:7); Text("協調伺服器已設定").font(.caption).foregroundStyle(.secondary); Spacer(); Button("測試") { settings=true }.font(.caption) }
                        }
                        if busy { ProgressView("正在建立安全連線…") }
                        if let message, !message.isEmpty { Text(message).font(.footnote).foregroundStyle(message.contains("失敗") || message.contains("找不到") ? .orange : .secondary).fixedSize(horizontal:false,vertical:true) }
                    }
                    .padding(20).background(Color(uiColor: .secondarySystemBackground),in:RoundedRectangle(cornerRadius:24))
                    computersSection
                }.padding(.horizontal,20).padding(.top,14).padding(.bottom,128)
            }
            .scrollDismissesKeyboard(.interactively)
            .background(Color(uiColor: .systemBackground).onTapGesture { deviceIDFocused = false })
            .toolbar { ToolbarItemGroup(placement: .keyboard) { Spacer(); Button("完成") { deviceIDFocused = false } } }
            .toolbar(.hidden,for:.navigationBar)
        }
    }

    private var brandHeader: some View {
        HStack(spacing:12) {
            Image("BrandMark").resizable().scaledToFit().frame(width:42,height:42).clipShape(RoundedRectangle(cornerRadius:11))
            VStack(alignment:.leading,spacing:2) { Text("Open-MyDesk").font(.headline); Text("遠端桌面控制端").font(.caption).foregroundStyle(.secondary) }
            Spacer()
            Button { settings=true } label: { TrafficLights().padding(12).background(Color.primary.opacity(0.07),in:Capsule()) }
                .accessibilityLabel("設定")
        }.padding(.top,8)
    }

    private var computersSection: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack { Text("我的電腦").font(.title3.bold()); Spacer(); Text("最近連線").font(.caption).foregroundStyle(.secondary) }
            if computers.isEmpty {
                Text("尚無連線紀錄").font(.subheadline).foregroundStyle(.secondary)
                    .frame(maxWidth:.infinity, minHeight: 120).background(Color(uiColor: .secondarySystemBackground), in: RoundedRectangle(cornerRadius: 20))
            } else {
                VStack(spacing: 12) { ForEach(computers) { computer in computerRow(computer) } }
            }
        }
    }
    private func computerRow(_ computer: SavedComputer) -> some View {
        ZStack(alignment: .bottomLeading) {
            Group {
                if let image = WallpaperStore.image(for: computer.id) {
                    Image(uiImage: image).resizable().scaledToFill()
                } else {
                    LinearGradient(colors: [Color(white: 0.28), Color(white: 0.11)], startPoint: .topLeading, endPoint: .bottomTrailing)
                }
            }.frame(maxWidth: .infinity).frame(height: 150).clipped()
            LinearGradient(colors: [.clear, .black.opacity(0.82)], startPoint: .center, endPoint: .bottom)
            HStack(alignment: .bottom) {
                Button { deviceID=computer.id; connectToComputer() } label: {
                    VStack(alignment: .leading, spacing: 4) {
                        Text(computer.name ?? "遠端電腦").font(.headline)
                        Text(computer.id).font(.caption.monospaced()).opacity(0.8)
                        presenceLabel(computer.id)
                    }.foregroundStyle(.white).frame(maxWidth:.infinity,alignment:.leading).contentShape(Rectangle())
                }.buttonStyle(.plain)
                Menu { Button("電腦資訊",systemImage:"info.circle") { selectedComputer=computer }; Button("移除裝置",systemImage:"trash",role:.destructive) { removeComputer(computer) } } label: {
                    Image(systemName:"ellipsis").foregroundStyle(.white).padding(10).background(.black.opacity(0.32), in: Circle())
                }
            }.padding(16)
        }.frame(height: 150).clipShape(RoundedRectangle(cornerRadius: 20)).id("\(computer.id)-\(wallpaperRevision)")
    }

    private var transferReady: Bool {
        info != nil || transferConnection.isConnected
    }

    private var transferPage: some View {
        GeometryReader { geometry in
            ZStack {
                Color(uiColor: .systemBackground)
                if transferScanning {
                    ScannerView { code in pair(code) }.id(scannerID)
                        .frame(width: geometry.size.width, height: geometry.size.height).clipped()
                    Color.black.opacity(0.24).allowsHitTesting(false)
                    RoundedRectangle(cornerRadius: 25)
                        .stroke(.white.opacity(0.9), lineWidth: 2)
                        .frame(width: min(geometry.size.width * 0.65, 260), height: min(geometry.size.width * 0.65, 260))
                        .allowsHitTesting(false)
                } else if transferFiles.isEmpty {
                    Image(systemName: transferReady ? "doc.on.doc" : "qrcode.viewfinder")
                        .font(.system(size: 72, weight: .ultraLight))
                        .foregroundStyle(.secondary.opacity(0.3))
                }
                VStack(spacing: 0) {
                    brandHeader
                        .padding(.horizontal, 14).padding(.bottom, 8)
                        .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 18))
                    HStack {
                        Spacer()
                        Button { transferHelp = true } label: {
                            Image(systemName: "info.circle").frame(width: 40, height: 40)
                                .background(.regularMaterial, in: Circle())
                        }.accessibilityLabel("傳輸說明")
                    }.padding(.top, 10)
                    Spacer()
                    if !transferFiles.isEmpty { transferFileList; Spacer() }
                    transferStatusOverlay
                }.padding(.horizontal, 20).padding(.top, 18).padding(.bottom, 20)
            }.frame(maxWidth: .infinity, maxHeight: .infinity).clipped()
        }
    }

    private var transferFileList: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label("傳送檔案", systemImage: "doc.on.doc").font(.headline)
            ForEach(Array(transferFiles.prefix(5).enumerated()), id: \.offset) { _, name in
                HStack(spacing: 12) {
                    Image(systemName: "doc.fill").foregroundStyle(.secondary)
                    Text(name).font(.subheadline).lineLimit(2)
                    Spacer(minLength: 0)
                }.padding(12).background(Color.primary.opacity(0.05), in: RoundedRectangle(cornerRadius: 12))
            }
            if transferFiles.count > 5 { Text("+\(transferFiles.count - 5)").font(.caption).foregroundStyle(.secondary) }
        }.padding(20).frame(maxWidth: .infinity, alignment: .leading)
            .background(Color(uiColor: .secondarySystemBackground), in: RoundedRectangle(cornerRadius: 22))
    }

    private var transferStatusOverlay: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 10) {
                if transferSending || (!transferScanning && busy) {
                    ProgressView().controlSize(.small)
                } else {
                    Image(systemName: transferConnection.fileDropFinished || localTransferFinished ? "checkmark.circle.fill" : (transferConnection.fileDropFailed ? "exclamationmark.circle.fill" : (transferReady ? "checkmark.circle.fill" : "qrcode.viewfinder")))
                        .foregroundStyle(transferConnection.fileDropFailed ? Color.red : (transferReady ? Color.green : Color.primary))
                }
                VStack(alignment: .leading, spacing: 3) {
                    if let name = info?.name ?? remoteTransferTarget?.name, !transferScanning {
                        Text(name).font(.subheadline.weight(.semibold)).lineLimit(1)
                    }
                    Text(transferScanning ? "將 QR Code 放入框內" : (message ?? "正在連線…"))
                        .font(.subheadline).fixedSize(horizontal: false, vertical: true)
                }
                Spacer(minLength: 0)
                if !transferScanning {
                    if transferReady && !transferSending {
                        Button { picker = true } label: { Image(systemName: "doc.badge.plus").frame(width: 36, height: 36) }
                            .accessibilityLabel("重新選擇檔案")
                    }
                    Button { startTransferScan() } label: { Image(systemName: "arrow.clockwise").frame(width: 36, height: 36) }
                        .accessibilityLabel("重新掃描")
                }
            }
            if transferSending {
                if let progress = transferConnection.fileDropProgress, remoteTransferTarget != nil {
                    ProgressView(value: progress)
                } else { ProgressView().frame(maxWidth: .infinity, alignment: .leading) }
            }
        }.padding(16).frame(maxWidth: .infinity, alignment: .leading)
            .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 22))
    }

    private func openTransferPickerIfReady() {
        guard tab == 1, transferReady, !pickerOpenedForSession else { return }
        pickerOpenedForSession = true
        DispatchQueue.main.async { picker = true }
    }
    private func startTransferScan() {
        transferConnection.disconnect(); target = nil; info = nil; remoteTransferTarget = nil; lanTransferCode = nil; pendingTransferQR = nil; transferCode = ""
        busy = false; message = nil; transferFiles = []; transferSending = false; transferAttempt = UUID(); localTransferFinished = false; pickerOpenedForSession = false; scannerID = UUID(); transferScanning = true
    }

    private func connectToComputer() {
        deviceIDFocused = false
        guard let normalized = DeviceID.normalize(deviceID) else { message = "請輸入 12 位英數字裝置 ID。"; return }
        pendingID = normalized
        let stored = PasswordStore.get(pendingID)
        secretText = ""
        pendingPassword = stored ?? ""
        rememberPassword = stored != nil
        busy = true; message = "正在尋找電腦…"; showConnection = true
        remote.connect(server: serverURL, deviceID: pendingID, password: stored ?? "")
    }
    private func pair(_ text:String, verificationCode: String? = nil) {
        target=nil; info=nil; remoteTransferTarget=nil; transferConnection.disconnect()
        transferScanning=false
        let items = URLComponents(string: text)?.queryItems ?? []
        let embeddedCode = items.first { $0.name == "p2p.code" || $0.name == "code" }?.value
        let hasRemoteTarget = (try? RemoteTransferTarget(text, verificationCode: "QR-PROBE")) != nil
        if hasRemoteTarget && verificationCode == nil && (embeddedCode == nil || embeddedCode?.isEmpty == true) {
            pendingTransferQR = text; transferCode = ""; busy = false; message = "請輸入電腦顯示的驗證碼。"; showTransferCode = true
            return
        }
        if let remoteTarget = try? RemoteTransferTarget(text, verificationCode: verificationCode) {
            remoteTransferTarget=remoteTarget; busy=true; message="正在建立跨網路安全連線…"
            transferConnection.connect(server:remoteTarget.server, deviceID:remoteTarget.id, password:remoteTarget.code, fileDrop:true)
            return
        }
        do { let candidate=try TransferTarget(text); busy=true; message=nil; lanTransferCode = verificationCode
            Task { do { let result=try await PinnedSession(candidate, verificationCode: verificationCode).info(); target=candidate; info=result; message="配對完成，請選擇要傳送的檔案。"; busy=false; openTransferPickerIfReady() } catch {
                if let fallback = try? RemoteTransferTarget(text, verificationCode: verificationCode) {
                    remoteTransferTarget=fallback; message="區網無法連線，正在使用跨網路連線…"
                    transferConnection.connect(server:fallback.server, deviceID:fallback.id, password:fallback.code, fileDrop:true)
                } else if case TransferError.server(401) = error, verificationCode == nil {
                    pendingTransferQR = text; transferCode = ""; busy = false; message = "電腦要求輸入驗證碼。"; showTransferCode = true
                } else { message=error.localizedDescription; busy=false }
            } }
        } catch { message=error.localizedDescription }
    }
    private func send(_ urls:[URL]) {
        transferFiles = urls.map(\.lastPathComponent); localTransferFinished = false; transferSending = true
        if remoteTransferTarget != nil && transferConnection.isConnected {
            transferAttempt = UUID(); message = "正在準備檔案…"
            transferConnection.sendFiles(urls)
            return
        }
        guard target != nil else{return}; busy=true; message=nil
        guard let target else { return }
        Task { do { let count=try await PinnedSession(target, verificationCode: lanTransferCode).upload(urls); message="電腦已儲存 \(count) 個檔案。"; localTransferFinished = true } catch { message=error.localizedDescription }; busy=false; transferSending=false }
    }
    private func loadComputers() { computers=(try? JSONDecoder().decode([SavedComputer].self,from:Data(savedComputers.utf8))) ?? [] }
    private func persistComputers() { if let data=try? JSONEncoder().encode(computers),let value=String(data:data,encoding:.utf8) { savedComputers=value } }
    private func rememberComputer(_ id:String) { guard id.count==12 else{return}; if let index=computers.firstIndex(where:{$0.id==id}) { computers[index].lastConnected=Date(); let saved=computers.remove(at:index);computers.insert(saved,at:0) } else { computers.insert(SavedComputer(id:id, name:remote.peerName, specs:remote.peerSpecs),at:0) }; computers=Array(computers.prefix(100));persistComputers() }
    private func removeComputer(_ computer:SavedComputer) { PasswordStore.remove(computer.id); WallpaperStore.remove(for:computer.id); computers.removeAll{$0.id==computer.id};persistComputers() }
}
struct ScannerView: UIViewControllerRepresentable {
    let onCode: (String) -> Void
    func makeUIViewController(context: Context) -> ScannerController { let c = ScannerController(); c.onCode = onCode; return c }
    func updateUIViewController(_ controller: ScannerController, context: Context) {}
}
final class ScannerController: UIViewController, AVCaptureMetadataOutputObjectsDelegate {
    var onCode: ((String) -> Void)?; private let session = AVCaptureSession(); private var delivered = false
    private var preview: AVCaptureVideoPreviewLayer?
    override func viewDidLoad() { super.viewDidLoad(); view.backgroundColor = .black
        guard let device = AVCaptureDevice.default(for: .video), let input = try? AVCaptureDeviceInput(device: device), session.canAddInput(input) else { showError(); return }
        session.addInput(input); let output = AVCaptureMetadataOutput(); guard session.canAddOutput(output) else { showError(); return }; session.addOutput(output); output.setMetadataObjectsDelegate(self, queue: .main); output.metadataObjectTypes = [.qr]
        let preview = AVCaptureVideoPreviewLayer(session: session); preview.videoGravity = .resizeAspectFill; preview.frame = view.bounds; view.layer.addSublayer(preview); self.preview = preview
        DispatchQueue.global(qos: .userInitiated).async { self.session.startRunning() }
    }
    override func viewDidLayoutSubviews() { super.viewDidLayoutSubviews(); preview?.frame = view.bounds }
    func metadataOutput(_ output: AVCaptureMetadataOutput, didOutput objects: [AVMetadataObject], from connection: AVCaptureConnection) { guard !delivered, let code = (objects.first as? AVMetadataMachineReadableCodeObject)?.stringValue, code.lowercased().hasPrefix("openmydesk://transfer?") else { return }; delivered = true; onCode?(code) }
    func showError() { let label = UILabel(frame: view.bounds); label.text = "無法使用相機，請在設定中允許相機存取。"; label.textColor = .white; label.textAlignment = .center; label.numberOfLines = 0; view.addSubview(label) }
    override func viewDidDisappear(_ animated: Bool) { super.viewDidDisappear(animated); let session = session; DispatchQueue.global(qos: .userInitiated).async { session.stopRunning() } }
}

struct TrafficLights: View {
    var body: some View {
        HStack(spacing: 5) {
            Circle().fill(Color(red: 0.96, green: 0.36, blue: 0.34))
            Circle().fill(Color(red: 0.95, green: 0.75, blue: 0.29))
            Circle().fill(Color(red: 0.35, green: 0.76, blue: 0.39))
        }.frame(width: 37, height: 9).accessibilityHidden(true)
    }
}

struct SettingsView: View {
    @Binding var serverURL: String
    @AppStorage("controllerName") private var controllerName = ""
    @State private var nameDraft = ""
    @Environment(\.dismiss) private var dismiss
    @State private var draft = ""
    @State private var status: String?
    @State private var busy = false
    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 22) {
                    HStack { TrafficLights(); Spacer(); Button("完成") { controllerName=DeviceName.normalized(nameDraft); dismiss() }.font(.subheadline.weight(.medium)) }
                    Text("設定").font(.largeTitle.bold())
                    VStack(alignment: .leading, spacing: 12) {
                        Label("手機名稱", systemImage:"iphone").font(.headline)
                        TextField(DeviceName.defaultName, text:$nameDraft).autocorrectionDisabled()
                            .padding(14).background(Color.primary.opacity(0.06), in:RoundedRectangle(cornerRadius:12))
                        Text("連線時顯示給電腦；留空使用手機型號。").font(.caption).foregroundStyle(.secondary)
                    }.padding(20).background(Color(uiColor:.secondarySystemBackground), in:RoundedRectangle(cornerRadius:22))
                    VStack(alignment: .leading, spacing: 14) {
                        Label("協調伺服器", systemImage: "globe").font(.headline)
                        TextField("wss://伺服器網址", text: $draft)
                            .textInputAutocapitalization(.never).autocorrectionDisabled().keyboardType(.URL)
                            .padding(14).background(Color.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
                        Button { verifyAndSave() } label: {
                            HStack { if busy { ProgressView() } else { Text("測試並儲存").fontWeight(.semibold) }; Spacer(); Image(systemName:"arrow.right") }
                                .foregroundStyle(Color(uiColor: .systemBackground)).padding(14)
                                .background(Color.primary, in: RoundedRectangle(cornerRadius: 12))
                        }.buttonStyle(.plain).disabled(draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || busy)
                        if let status { Text(status).font(.footnote).foregroundStyle(.secondary) }
                    }.padding(20).background(Color(uiColor:.secondarySystemBackground), in: RoundedRectangle(cornerRadius:22))
                }.padding(20)
            }.background(Color(uiColor:.systemBackground)).toolbar(.hidden, for:.navigationBar)
        }.onAppear { draft=serverURL; nameDraft=controllerName }
    }
    func verifyAndSave() { busy = true; status = "正在測試伺服器…"; Task { do { try await SignalingClient.ping(draft); serverURL = draft.trimmingCharacters(in: .whitespacesAndNewlines); status = "伺服器連線成功，設定已儲存。" } catch { status = error.localizedDescription }; busy = false } }
}
