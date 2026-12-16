import AppKit
import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    @MainActor static var engine: StudioEngine?

    func applicationDidFinishLaunching(_ notification: Notification) {
        // ffmpeg exiting must not kill us through a broken pipe.
        signal(SIGPIPE, SIG_IGN)
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }

    @MainActor
    func applicationShouldTerminate(_ sender: NSApplication) -> NSApplication.TerminateReply {
        if Self.engine?.isLive == true {
            let alert = NSAlert()
            alert.messageText = "配信中です。終了しますか？"
            alert.informativeText = "終了すると配信が停止します。"
            alert.addButton(withTitle: "配信を停止して終了")
            alert.addButton(withTitle: "キャンセル")
            if alert.runModal() != .alertFirstButtonReturn { return .terminateCancel }
        }
        Self.engine?.shutdown()
        return .terminateNow
    }
}

@main
struct BroadC4sterApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var appDelegate
    @StateObject private var settings: SettingsStore
    @StateObject private var chat: ChatHub
    @StateObject private var engine: StudioEngine

    init() {
        let s = SettingsStore()
        let c = ChatHub()
        let e = StudioEngine(settings: s, chat: c)
        _settings = StateObject(wrappedValue: s)
        _chat = StateObject(wrappedValue: c)
        _engine = StateObject(wrappedValue: e)
        AppDelegate.engine = e
    }

    var body: some Scene {
        WindowGroup("BroadC4ster") {
            ContentView()
                .environmentObject(settings)
                .environmentObject(chat)
                .environmentObject(engine)
                .frame(minWidth: 1060, minHeight: 680)
                .onAppear { engine.bootstrap() }
        }
        .defaultSize(width: 1400, height: 880)
        .commands {
            CommandMenu("配信") {
                Button(engine.isLive ? "配信停止" : "配信開始") { engine.toggleLive() }
                    .keyboardShortcut("l", modifiers: [.command, .shift])
                Divider()
                Button("チャット接続") { engine.connectChat() }
                Button("チャット切断") { engine.disconnectChat() }
                Button("テストコメントを追加") { chat.addTestMessage() }
                    .keyboardShortcut("t", modifiers: [.command, .shift])
                Button("スポットライト解除") { engine.spotlight(nil) }
            }
        }

        Settings {
            SettingsView()
                .environmentObject(settings)
                .environmentObject(chat)
                .environmentObject(engine)
        }
    }
}
