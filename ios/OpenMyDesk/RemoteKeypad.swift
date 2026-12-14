import SwiftUI

struct RemoteKeypad: View {
    @Binding var modifiers: Set<Int>
    let onKey: (Int) -> Void
    let onClose: () -> Void
    @State private var page = 0
    private let pages: [[[(String, Int)]]] = [
        [ [("Esc",0x1B),("Tab",0x09),("⌫",0x08),("Enter",0x0D)],
          [("Home",0x24),("Insert",0x2D),("Pg ↑",0x21),("Delete",0x2E)],
          [("End",0x23),("↑",0x26),("Pg ↓",0x22),("Prt Sc",0x2C)],
          [("←",0x25),("↓",0x28),("→",0x27),("Space",0x20)] ],
        [ [("1",0x31),("2",0x32),("3",0x33),("⌫",0x08)],
          [("4",0x34),("5",0x35),("6",0x36),("Tab",0x09)],
          [("7",0x37),("8",0x38),("9",0x39),("Enter",0x0D)],
          [("0",0x30),("-",0xBD),("=",0xBB),("Space",0x20)] ],
        [ [("F1",0x70),("F2",0x71),("F3",0x72),("F4",0x73)],
          [("F5",0x74),("F6",0x75),("F7",0x76),("F8",0x77)],
          [("F9",0x78),("F10",0x79),("F11",0x7A),("F12",0x7B)],
          [("Caps",0x14),("Scroll",0x91),("Pause",0x13),("Menu",0x5D)] ]
    ]
    var body: some View {
        VStack(spacing: 8) {
            HStack(spacing: 6) {
                modifier("Ctrl", 0x11); modifier("Win", 0x5B); modifier("Alt", 0x12); modifier("Shift", 0x10)
                Button(action: onClose) { Image(systemName:"keyboard.chevron.compact.down").frame(maxWidth:.infinity,minHeight:40) }.buttonStyle(.plain).accessibilityLabel("收起鍵盤")
            }
            VStack(spacing: 6) {
                ForEach(pages[page].indices, id: \.self) { row in
                    HStack(spacing: 6) {
                        ForEach(pages[page][row], id: \.1) { label, code in
                            Button { onKey(code) } label: { Text(label).font(.system(size: 15, weight: .medium)).foregroundStyle(.primary).frame(maxWidth:.infinity,minHeight:42).background(.background.opacity(0.85), in:RoundedRectangle(cornerRadius:10)) }.buttonStyle(.plain)
                        }
                    }
                }
            }
            Picker("鍵盤", selection:$page) { Text("導覽").tag(0); Text("數字").tag(1); Text("功能鍵").tag(2) }.pickerStyle(.segmented)
        }.padding(10).background(.regularMaterial, in:RoundedRectangle(cornerRadius:20)).padding(.horizontal,10).padding(.bottom,8)
    }
    private func modifier(_ title: String, _ code: Int) -> some View {
        Button { if modifiers.contains(code) { modifiers.remove(code) } else { modifiers.insert(code) } } label: {
            Text(title).font(.system(size: 13, weight: .semibold)).foregroundStyle(.primary).frame(maxWidth:.infinity,minHeight:40)
                .background(modifiers.contains(code) ? Color.primary.opacity(0.3) : Color.primary.opacity(0.1), in:RoundedRectangle(cornerRadius:10))
        }.buttonStyle(.plain).accessibilityAddTraits(modifiers.contains(code) ? .isSelected : [])
    }
}
