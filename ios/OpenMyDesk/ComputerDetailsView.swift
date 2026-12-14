import SwiftUI

struct ComputerDetailsView: View {
    let computer: SavedComputer
    @Environment(\.dismiss) private var dismiss
    var body: some View {
        NavigationStack {
            List {
                Section {
                    LabeledContent("裝置 ID", value: computer.id)
                    if let name = computer.name { LabeledContent("名稱", value: name) }
                }
                if let specs = computer.specs {
                    Section("電腦資訊") {
                        row("作業系統", specs.system)
                        row("製造商", specs.maker)
                        row("型號", specs.model)
                        row("處理器", specs.processor)
                        if specs.threads > 0 { LabeledContent("執行緒", value: "\(specs.threads)") }
                        if specs.memory > 0 { LabeledContent("記憶體", value: ByteCountFormatter.string(fromByteCount: Int64(clamping: specs.memory), countStyle: .memory)) }
                        ForEach(Array(specs.graphics.prefix(12).enumerated()), id: \.offset) { _, item in row("顯示卡",item) }
                        ForEach(Array(specs.screens.prefix(12).enumerated()), id: \.offset) { _, item in row("顯示器",item) }
                        ForEach(Array(specs.disks.prefix(12).enumerated()), id: \.offset) { _, disk in
                            LabeledContent(disk.name.isEmpty ? "磁碟" : disk.name, value: ByteCountFormatter.string(fromByteCount:Int64(clamping:disk.size),countStyle:.file))
                        }
                    }
                } else {
                    Section { Text("連線成功後會顯示電腦提供的設備資訊。").foregroundStyle(.secondary) }
                }
            }.navigationTitle("電腦資訊").navigationBarTitleDisplayMode(.inline)
                .toolbar { ToolbarItem(placement:.confirmationAction) { Button("完成") { dismiss() } } }
        }
    }
    @ViewBuilder private func row(_ title: LocalizedStringKey, _ value: String) -> some View {
        if !value.isEmpty { LabeledContent { Text(value).multilineTextAlignment(.trailing) } label: { Text(title) } }
    }
}
