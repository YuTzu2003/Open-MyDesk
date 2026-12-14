import Foundation
import Combine
import UIKit
import AVFoundation

struct RemoteFileRow: Identifiable {
    let index: Int
    let name: String
    let size: UInt64
    let folder: Bool
    var id: Int { index }
}

@MainActor final class RemoteConnectionModel: ObservableObject {
    @Published var status = "尚未連線"
    @Published var isConnected = false
    @Published var connectionFinished = false
    @Published var isFileDrop = false
    @Published var fileDropReady = false
    @Published var fileDropProgress: Double?
    @Published var fileDropFinished = false
    @Published var fileDropFailed = false
    @Published var fileOfferSent = false
    @Published var allowControl = false
    @Published var needsSecret = false
    @Published var secretKind = "password"
    @Published var confirmationAvailable = false
    @Published var peerName: String?
    @Published var wallpaper: Data?
    @Published var peerSpecs: ComputerSpecs?
    @Published var frame: UIImage?
    @Published var desktopSize = CGSize.zero
    @Published var remoteCursor: CGPoint?
    @Published var remoteCursorImage: UIImage?
    @Published var remoteCursorHotspot = CGPoint.zero
    @Published var latency: UInt64?
    @Published var remoteFiles: [RemoteFileRow] = []
    @Published var downloading: Int?
    @Published var downloadedURL: URL?
    @Published var audioMuted = false
    private nonisolated let queue = DispatchQueue(label: "com.openmydesk.ios.core")
    nonisolated(unsafe) private var handle: UnsafeMutableRawPointer?
    nonisolated(unsafe) private var pollTimer: DispatchSourceTimer?
    nonisolated(unsafe) private var remoteOffer: UInt32 = 0
    private let audioEngine = AVAudioEngine()
    private let audioNode = AVAudioPlayerNode()
    private var audioReady = false

    func connect(server: String, deviceID: String, password: String, fileDrop: Bool = false) {
        disconnect()
        connectionFinished = false
        isFileDrop = fileDrop
        fileDropReady = false; fileDropProgress = nil; fileDropFinished = false; fileDropFailed = false; fileOfferSent = false
        peerName = nil
        wallpaper = nil
        peerSpecs = nil
        status = "正在尋找電腦…"
        let server = server.trimmingCharacters(in: .whitespacesAndNewlines)
        let id = DeviceID.normalize(deviceID) ?? ""
        let customName = DeviceName.normalized(UserDefaults.standard.string(forKey: "controllerName") ?? "")
        let name = customName.isEmpty ? DeviceName.defaultName : customName
        queue.async { [weak self] in
            guard let self else { return }
            let newHandle = server.withCString { s in id.withCString { d in password.withCString { p in name.withCString { n in fileDrop ? omd_filedrop_start(s, d, p, n) : omd_controller_start(s, d, p, n) } } } }
            guard let newHandle else { Task { @MainActor in self.status = "裝置 ID 必須是 12 位英數字。" }; return }
            self.handle = newHandle
            let timer = DispatchSource.makeTimerSource(queue: self.queue)
            timer.schedule(deadline: .now(), repeating: .milliseconds(20))
            timer.setEventHandler { [weak self] in
                guard let self, let handle = self.handle else { return }
                for _ in 0..<32 {
                    guard let event = omd_controller_poll(handle, 0) else { break }
                    let text = String(cString: event); omd_string_free(event)
                    Task { @MainActor in self.consume(text) }
                }
            }
            self.pollTimer = timer; timer.resume()
        }
    }
    func authenticate(_ secret: String) {
        queue.async { [weak self] in guard let self, let handle = self.handle else { return }
            let result = secret.withCString { omd_controller_authenticate(handle, $0) }
            let text = Self.take(result)
            Task { @MainActor in self.needsSecret = false; if let text { self.consume(text) } else { self.status = "正在驗證密碼…" } }
        }
    }
    func move(_ x: Int, _ y: Int) { send(kind: 0, x: x, y: y) }
    func click(_ button: Int = 1) {
        queue.async { [weak self] in guard let handle=self?.handle else{return}
            for pressed in [true,false] { let p=omd_controller_send_input(handle, UInt32(button), pressed ? 1:0, 0, nil); if let p,let error=Self.take(p){Task{@MainActor in self?.status=error}} }
        }
    }
    func doubleClick() { click(); DispatchQueue.main.asyncAfter(deadline: .now()+0.12) { self.click() } }
    func mouseButton(button: Int = 1, pressed: Bool) { queue.async { [weak self] in guard let handle=self?.handle else{return}; let p=omd_controller_send_input(handle,UInt32(button),pressed ? 1:0,0,nil); if let p, let error=Self.take(p){Task{@MainActor in self?.status=error}} } }
    func scroll(_ dx: Int, _ dy: Int) { send(kind: 4, x: dx, y: dy) }
    func type(_ value: String) { send(kind: 5, x: 0, y: 0, text: value) }
    func chord(_ code: Int, modifiers: [Int]) {
        for modifier in modifiers { send(kind: 6, x: modifier, y: 1) }
        send(kind: 6, x: code, y: 1); send(kind: 6, x: code, y: 0)
        for modifier in modifiers.reversed() { send(kind: 6, x: modifier, y: 0) }
    }
    func key(_ code: Int) {
        send(kind: 6, x: code, y: 1)
        send(kind: 6, x: code, y: 0)
    }
    func lockScreen() { queue.async { [weak self] in guard let handle = self?.handle else{return}; let p=omd_controller_send_lock(handle); if let p, let text=Self.take(p) { Task { @MainActor in self?.status=text } } } }
    func setLockOnDisconnect(_ enabled: Bool) { queue.async { [weak self] in guard let handle=self?.handle else{return}; let p=omd_controller_set_lock_on_disconnect(handle, enabled ? 1:0); if let p, let text=Self.take(p){Task{@MainActor in self?.status=text}} } }
    func toggleAudio() { audioMuted.toggle() }
    func acknowledgeFrame() { queue.async { [weak self] in guard let handle=self?.handle else{return}; _ = omd_controller_ack_frame(handle) } }
    func sendFiles(_ urls: [URL]) {
        fileDropProgress = nil; fileDropFinished = false; fileDropFailed = false; fileOfferSent = false
        queue.async { [weak self] in guard let self, let handle=self.handle else{return}
            let folder=FileManager.default.temporaryDirectory.appendingPathComponent("OpenMyDesk-Transfer",isDirectory:true)
            do {
                try FileManager.default.createDirectory(at:folder,withIntermediateDirectories:true)
                var records:[[String:String]]=[]
                for url in urls {
                    let access=url.startAccessingSecurityScopedResource(); defer { if access { url.stopAccessingSecurityScopedResource() } }
                    guard (try? url.resourceValues(forKeys:[.isRegularFileKey]).isRegularFile) == true else { continue }
                    let destination=folder.appendingPathComponent(UUID().uuidString)
                    try FileManager.default.copyItem(at:url,to:destination)
                    records.append(["path":destination.path,"name":url.lastPathComponent])
                }
                guard !records.isEmpty else { Task { @MainActor in self.status="沒有可傳送的檔案。" }; return }
                let data=try JSONSerialization.data(withJSONObject:records)
                let text=String(decoding:data,as:UTF8.self)
                let response=text.withCString { omd_controller_send_files(handle,$0) }
                let result=Self.take(response)
                Task { @MainActor in if let result { self.consume(result) } else { self.status="檔案已加入電腦的剪貼簿，請在電腦貼上。" } }
            } catch { Task { @MainActor in self.status="準備檔案失敗：\(error.localizedDescription)" } }
        }
    }
    func download(_ row: RemoteFileRow) {
        guard !row.folder else { status="目前請逐一下載檔案，資料夾下載尚未支援。"; return }
        downloading=row.index; status="正在從電腦下載 \(row.name)…"
        queue.async { [weak self] in guard let self, let handle=self.handle else{return}
            do {
                let dir=FileManager.default.urls(for:.documentDirectory,in:.userDomainMask)[0].appendingPathComponent("OpenMyDesk",isDirectory:true)
                try FileManager.default.createDirectory(at:dir,withIntermediateDirectories:true)
                let offer=self.remoteOffer, index=UInt32(row.index)
                let response=dir.path.withCString { omd_controller_download_file(handle,offer,index,$0) }
                let result=Self.take(response)
                guard let result, let data=result.data(using:.utf8), let object=try JSONSerialization.jsonObject(with:data) as? [String:Any] else { throw NSError(domain:"OpenMyDesk",code:1,userInfo:[NSLocalizedDescriptionKey:"下載失敗"] ) }
                if let error=object["message"] as? String { throw NSError(domain:"OpenMyDesk",code:2,userInfo:[NSLocalizedDescriptionKey:error]) }
                guard let path=object["path"] as? String else { throw NSError(domain:"OpenMyDesk",code:3,userInfo:[NSLocalizedDescriptionKey:"下載回應格式錯誤"] ) }
                Task { @MainActor in self.downloadedURL=URL(fileURLWithPath:path); self.status="下載完成：\(row.name)"; self.downloading=nil }
            } catch { Task { @MainActor in self.status="下載失敗：\(error.localizedDescription)"; self.downloading=nil } }
        }
    }
    func disconnect() {
        isConnected=false; allowControl=false; needsSecret=false; frame=nil; peerName=nil; status="已中斷"
        queue.async { [weak self] in guard let self else{return}; self.pollTimer?.cancel(); self.pollTimer=nil
            if let handle=self.handle { omd_controller_close(handle); self.handle=nil }
            let transferFolder=FileManager.default.temporaryDirectory.appendingPathComponent("OpenMyDesk-Transfer",isDirectory:true)
            try? FileManager.default.removeItem(at:transferFolder)
        }
    }
    private func send(kind: UInt32, x: Int, y: Int, text: String? = nil) {
        queue.async { [weak self] in guard let handle=self?.handle else{return}
            let result: UnsafeMutablePointer<CChar>?
            if let text { result=text.withCString { omd_controller_send_input(handle, kind, Int32(clamping:x), Int32(clamping:y), $0) } }
            else { result=omd_controller_send_input(handle, kind, Int32(clamping:x), Int32(clamping:y), nil) }
            if let result,let error=Self.take(result){Task{@MainActor in self?.status=error}}
        }
    }
    private func consume(_ text: String) {
        guard let data = text.data(using: .utf8), let root = try? JSONSerialization.jsonObject(with: data) as? [String: Any], let event = root["event"] as? String else { return }
        switch event {
        case "status": status = root["text"] as? String ?? "連線中…"
        case "error": connectionFinished=true; isConnected=false; allowControl=false; status = root["message"] as? String ?? "連線失敗"
        case "transfer_error": fileDropFailed = true; status = root["message"] as? String ?? "傳輸資料時發生錯誤。"
        case "file_drop_request": if isFileDrop && !fileDropFinished { status = "電腦已開始接收檔案…" }
        case "peer_name": peerName = root["name"] as? String
        case "peer_specs":
            if let raw = root["specs"], JSONSerialization.isValidJSONObject(raw),
               let data = try? JSONSerialization.data(withJSONObject: raw), data.count <= 32 * 1024,
               let specs = try? JSONDecoder().decode(ComputerSpecs.self, from: data) { peerSpecs = specs }
        case "wallpaper":
            if let encoded = root["data"] as? String, let data = Data(base64Encoded: encoded), data.count <= 512 * 1024,
               let image = UIImage(data: data), image.size.width > 0, image.size.height > 0,
               image.size.width <= 1920, image.size.height <= 1920 { wallpaper = data }
        case "direct_connected": status = "已建立加密直連，正在驗證…"
        case "authenticated": status = isFileDrop ? "驗證成功，正在建立檔案傳輸…" : "驗證成功，正在等待電腦畫面…"
        case "stopped": connectionFinished = true
        case "rtt": latency = root["ms"] as? UInt64
        case "file_drop_status":
            switch root["status"] as? String {
            case "ready": fileDropReady = true; status = "電腦已準備好接收檔案。"
            case "accepted": if !fileDropFinished { status = "電腦已收到檔案清單，正在接收…" }
            case "progress":
                let done = (root["done"] as? NSNumber)?.doubleValue ?? 0
                let total = (root["total"] as? NSNumber)?.doubleValue ?? 0
                fileDropProgress = total > 0 ? min(1, done / total) : nil
                status = "正在傳送檔案…"
            case "completed": fileDropProgress = 1; fileDropFinished = true; status = "電腦已儲存 \(root["count"] as? Int ?? 0) 個檔案。"
            case "failed": fileDropFailed = true; status = "電腦儲存失敗：\(root["error"] as? String ?? "未知錯誤")"
            default: break
            }
        case "files_sent":
            fileOfferSent = root["file_drop"] as? Bool == true
            status = fileOfferSent ? "已送出檔案清單，等待電腦接收。" : "檔案已送到電腦的剪貼簿，請在電腦貼上。"
        case "files":
            remoteOffer = UInt32(root["offer"] as? Int ?? 0)
            let list=root["entries"] as? [[String:Any]] ?? []
            remoteFiles=list.enumerated().compactMap { index,item in guard let name=item["path"] as? String else{return nil}; return RemoteFileRow(index:index,name:name,size:item["size"] as? UInt64 ?? 0,folder:item["folder"] as? Bool ?? false) }
            status="電腦分享了 \(remoteFiles.count) 個檔案。"
        case "server":
            guard let message = root["message"] as? [String: Any], let type = message["type"] as? String else { return }
            let payload = message["data"] as? [String: Any] ?? [:]
            switch type {
            case "session_waiting": status = "連線要求已送出，請在電腦上按「接受」。"
            case "session_accepted": status = "電腦已接受，正在建立加密連線…"
            case "session_options":
                confirmationAvailable = payload["confirm"] as? Bool ?? false
                if payload["password"] as? Bool == true { secretKind="password"; needsSecret=true; status="請輸入電腦設定的遠端密碼。" }
                else { status="請在電腦上確認連線。" }
            case "session_ready":
                secretKind = payload["secret_kind"] as? String ?? "password"
                if (secretKind == "password" || secretKind == "one_time_code") && !(root["automatic_auth"] as? Bool ?? false) { needsSecret = true; status = secretKind == "password" ? "請輸入電腦設定的遠端密碼。" : "請輸入電腦顯示的一次性驗證碼。" }
            case "session_active": isConnected = true; allowControl = (payload["allow_control"] as? Bool) ?? false; needsSecret = false; status = isFileDrop ? "檔案傳輸已連線。" : (allowControl ? "已連線，正在接收電腦畫面…" : "已連線（僅觀看）")
            case "session_rejected": connectionFinished=true; isConnected=false; allowControl=false; status = payload["reason"] as? String ?? "電腦拒絕連線。"
            case "session_ended": connectionFinished=true; isConnected = false; allowControl=false; status = payload["reason"] as? String ?? "連線已結束。"
            case "device_offline": connectionFinished=true; isConnected=false; status = "找不到這台電腦，請確認桌面端已開啟。"
            case "busy": connectionFinished=true; isConnected=false; status = "這台電腦目前正在使用中。"
            default: break
            }
        case "raw":
            if let base64=root["data"] as? String, let bytes=Data(base64Encoded:base64), let kind=bytes.first {
                if kind == 5 { playAudio(bytes) }
                else if kind == 2, bytes.count == 10 {
                    func signed(_ start: Int) -> Int32 { Int32(bitPattern: bytes[start..<start+4].reduce(UInt32(0)) { ($0 << 8) | UInt32($1) }) }
                    remoteCursor = bytes[1] == 1 ? CGPoint(x: Int(signed(2)), y: Int(signed(6))) : nil
                } else if kind == 3, bytes.count >= 9 {
                    func word(_ start: Int) -> Int { Int(bytes[start]) * 256 + Int(bytes[start+1]) }
                    let width=word(1), height=word(3), hotX=word(5), hotY=word(7)
                    if width > 0, height > 0, width <= 256, height <= 256, bytes.count == 9 + width * height * 4,
                       let provider = CGDataProvider(data: bytes.subdata(in: 9..<bytes.count) as CFData),
                       let cg = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4, space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.last.rawValue), provider: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent) {
                        remoteCursorImage=UIImage(cgImage: cg); remoteCursorHotspot=CGPoint(x:hotX,y:hotY)
                    }
                }
            }
        case "payload":
            guard let payload = root["payload"] as? [String: Any], payload["type"] as? String == "frame", let body = payload["data"] as? [String: Any], let base64 = body["jpeg_base64"] as? String, let jpeg = Data(base64Encoded: base64), let image = UIImage(data: jpeg) else { return }
            if let width = body["width"] as? Double, let height = body["height"] as? Double, width > 0, height > 0 { desktopSize = CGSize(width: width, height: height) }
            frame = image; status = "已連線"; acknowledgeFrame()
        default: break
        }
    }
    private func playAudio(_ packet: Data) {
        guard !audioMuted, packet.count > 5 else { return }
        let rate = packet[1..<5].reduce(UInt32(0)) { ($0 << 8) | UInt32($1) }
        let channels = packet[5]
        guard rate > 0, (1...2).contains(channels) else { return }
        let samples=packet.subdata(in:6..<packet.count); let count=samples.count/2;let frames=AVAudioFrameCount(count/Int(channels));guard frames>0 else{return}
        if !audioReady {
            audioEngine.attach(audioNode); audioEngine.connect(audioNode,to:audioEngine.mainMixerNode,format:nil)
            do { try audioEngine.start(); audioNode.play(); audioReady=true } catch { status="無法播放遠端音訊：\(error.localizedDescription)";return }
        }
        guard let format=AVAudioFormat(standardFormatWithSampleRate:Double(rate),channels:AVAudioChannelCount(channels)),let buffer=AVAudioPCMBuffer(pcmFormat:format,frameCapacity:frames),let output=buffer.floatChannelData else{return}
        buffer.frameLength=frames
        for frame in 0..<Int(frames) { for channel in 0..<Int(channels) {let index=(frame*Int(channels)+channel)*2;let sample=Int16(bitPattern:UInt16(samples[index]) | (UInt16(samples[index+1])<<8));output[channel][frame]=Float(sample)/32768.0} }
        audioNode.scheduleBuffer(buffer)
    }
    private nonisolated static func take(_ pointer: UnsafeMutablePointer<CChar>?) -> String? { guard let pointer else { return nil }; defer { omd_string_free(pointer) }; return String(cString:pointer) }
}
