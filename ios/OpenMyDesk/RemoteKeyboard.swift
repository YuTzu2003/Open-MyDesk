import SwiftUI
import UIKit

struct RemoteKeyboard: UIViewRepresentable {
    @Binding var isActive: Bool
    var onText: (String) -> Void
    var onKey: (Int) -> Void

    func makeUIView(context: Context) -> RemoteKeyboardView {
        let view = RemoteKeyboardView()
        view.delegate = context.coordinator
        view.onBackspace = { context.coordinator.parent.onKey(0x08) }
        view.autocorrectionType = .no
        view.autocapitalizationType = .none
        view.backgroundColor = .clear
        return view
    }
    func updateUIView(_ view: RemoteKeyboardView, context: Context) {
        context.coordinator.parent = self
        if isActive && !view.isFirstResponder { view.becomeFirstResponder() }
        if !isActive && view.isFirstResponder { view.resignFirstResponder() }
    }
    func makeCoordinator() -> Coordinator { Coordinator(self) }
    final class Coordinator: NSObject, UITextViewDelegate {
        var parent: RemoteKeyboard
        init(_ parent: RemoteKeyboard) { self.parent = parent }
        func textViewDidChange(_ view: UITextView) {
            guard view.markedTextRange == nil, !view.text.isEmpty else { return }
            parent.onText(view.text)
            view.text = ""
        }
        func textView(_ view: UITextView, shouldChangeTextIn range: NSRange, replacementText text: String) -> Bool {
            if text == "\n" && view.markedTextRange == nil { parent.onKey(0x0D); return false }
            return true
        }
        func textViewDidEndEditing(_ view: UITextView) { parent.isActive = false }
    }
}
final class RemoteKeyboardView: UITextView {
    var onBackspace: (() -> Void)?
    override func deleteBackward() {
        if markedTextRange == nil && text.isEmpty { onBackspace?() }
        else { super.deleteBackward() }
    }
}
