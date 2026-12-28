// pgdesk-ui 를 켜고 브라우저로 여는 껍데기. 앱을 끝내면 서버도 끝난다.
import AppKit

final class App: NSObject, NSApplicationDelegate, NSMenuDelegate {
    private var server: Process?
    private var input: Pipe?
    private var page: URL?
    private let connections = NSMenu(title: "연결")
    private var chosen: String? {
        get { UserDefaults.standard.string(forKey: "connection") }
        set { UserDefaults.standard.set(newValue, forKey: "connection") }
    }

    func applicationDidFinishLaunching(_: Notification) {
        let main = NSMenu()
        let app = NSMenu()
        app.addItem(withTitle: "브라우저로 열기", action: #selector(show), keyEquivalent: "o").target = self
        app.addItem(.separator())
        app.addItem(withTitle: "pgdesk 종료", action: #selector(NSApplication.terminate), keyEquivalent: "q")
        connections.delegate = self
        for menu in [app, connections] {
            let item = NSMenuItem()
            item.submenu = menu
            main.addItem(item)
        }
        NSApp.mainMenu = main
        if let name = chosen, !names().contains(name) { chosen = nil }
        start()
    }

    func applicationShouldHandleReopen(_: NSApplication, hasVisibleWindows _: Bool) -> Bool {
        show()
        return false
    }

    func applicationWillTerminate(_: Notification) { stop() }

    func menuNeedsUpdate(_ menu: NSMenu) { fill(menu) }
    func applicationDockMenu(_: NSApplication) -> NSMenu? {
        let menu = NSMenu()
        fill(menu)
        return menu
    }

    private func fill(_ menu: NSMenu) {
        menu.removeAllItems()
        for name in [nil] + names().map(Optional.some) {
            let item = NSMenuItem(title: name ?? "모의 데이터", action: #selector(choose), keyEquivalent: "")
            item.target = self
            item.representedObject = name
            item.state = name == chosen ? .on : .off
            menu.addItem(item)
        }
    }

    /// 이름만 읽는다. 내용 검사는 pgdesk-ui 가 한다.
    private func names() -> [String] {
        let file = FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent(".config/pgdesk/connections.json")
        guard let data = try? Data(contentsOf: file),
              let all = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return [] }
        return all.keys.sorted()
    }

    @objc private func choose(_ item: NSMenuItem) {
        chosen = item.representedObject as? String
        start()
    }

    @objc private func show() {
        if let page, server?.isRunning == true { NSWorkspace.shared.open(page) } else { start() }
    }

    private func stop() {
        try? input?.fileHandleForWriting.close()
        server?.terminate()
        (server, input, page) = (nil, nil, nil)
    }

    private func start() {
        stop()
        let process = Process(), stdin = Pipe(), stdout = Pipe(), stderr = Pipe()
        process.executableURL = Bundle.main.url(forAuxiliaryExecutable: "pgdesk-ui")
        process.arguments = ["--port", "0", "--exit-with-stdin"] + (chosen.map { ["--connection", $0] } ?? [])
        (process.standardInput, process.standardOutput, process.standardError) = (stdin, stdout, stderr)
        do { try process.run() } catch { return fail(error.localizedDescription) }
        (server, input) = (process, stdin)
        DispatchQueue.global().async {
            // 첫 줄은 주소다. 시작하지 못하고 끝나면 줄이 없다.
            var lines = Lines(file: stdout.fileHandleForReading)
            let url = lines.next().flatMap { URL(string: $0) }
            let reason = url?.host == "127.0.0.1" ? "" :
                String(decoding: stderr.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
            DispatchQueue.main.async {
                guard self.server === process else { return }
                guard let url, url.host == "127.0.0.1" else { return self.fail(reason) }
                self.page = url
                NSWorkspace.shared.open(url)
            }
            // 화면에서 연결을 바꾸면 한 줄씩 온다.
            while let line = lines.next() {
                guard line.hasPrefix("connection ") else { continue }
                let name = String(line.dropFirst("connection ".count))
                DispatchQueue.main.async {
                    if self.server === process { self.chosen = name == "demo" ? nil : name }
                }
            }
        }
    }

    private func fail(_ reason: String) {
        let alert = NSAlert()
        alert.messageText = "pgdesk 를 시작하지 못했습니다"
        alert.informativeText = reason
        NSApp.activate(ignoringOtherApps: true)
        alert.runModal()
    }
}

struct Lines: IteratorProtocol {
    let file: FileHandle
    var buffer = Data()

    mutating func next() -> String? {
        while true {
            if let end = buffer.firstIndex(of: 10) {
                let line = String(decoding: buffer[..<end], as: UTF8.self)
                buffer = Data(buffer[(end + 1)...])
                return line
            }
            let more = file.availableData
            if more.isEmpty { return nil }
            buffer.append(more)
        }
    }
}

let delegate = App()
NSApplication.shared.delegate = delegate
NSApp.setActivationPolicy(.regular)
NSApp.run()
