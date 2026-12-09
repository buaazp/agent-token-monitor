import Cocoa
import UniformTypeIdentifiers
import WebKit

private let kServerHost = "127.0.0.1"
private let kServerPort = 18924
private let kServerBaseURL = "http://\(kServerHost):\(kServerPort)"
private let kLaunchAgentLabel = "com.agent.tokenmonitor"
private let kPrefCompactMenuBar = "CompactMenuBarIconOnly"
private let kPrefAlwaysOnTop = "AlwaysOnTop"
private let kPrefStatusBarWindow = "StatusBarWindow"
private let kPrefShowTokens = "StatusBarShowTokens"
private let kPrefShowCost = "StatusBarShowCost"
private let kPrefShowTps = "StatusBarShowTps"

private enum StatusBarWindow: String, CaseIterable {
    case h24 = "24h"
    case d1 = "1D"
    case d7 = "7D"

    var preset: String {
        switch self {
        case .h24: return "last_24h"
        case .d1: return "today"
        case .d7: return "last_7d"
        }
    }

    var menuTitle: String {
        switch self {
        case .h24: return "24h · 近 24 小时"
        case .d1: return "1D · 今日"
        case .d7: return "7D · 近 7 天"
        }
    }
}

private struct WindowMetrics {
    var tokens: Double
    var cost: Double
    var tps: Double?
}

@main
final class AgentTokenMonitorMain {
    static func main() {
        let app = NSApplication.shared
        let delegate = AppDelegate()
        app.delegate = delegate
        app.run()
    }
}

final class AppDelegate: NSObject, NSApplicationDelegate, NSWindowDelegate, WKNavigationDelegate, WKScriptMessageHandler {
    private var window: NSWindow!
    private var webView: WKWebView!
    private var statusItem: NSStatusItem!

    private var serverProcess: Process?
    private var menuUpdateTimer: Timer?

    private var infoTodayItem: NSMenuItem!
    private var info24hItem: NSMenuItem!
    private var infoPeriodItem: NSMenuItem!
    private var infoToolsItem: NSMenuItem!
    private var infoRateItem: NSMenuItem!
    private var statusWindowItems: [StatusBarWindow: NSMenuItem] = [:]
    private var statusMetricItems: [String: NSMenuItem] = [:]
    private var alwaysOnTopItem: NSMenuItem!
    private var compactBarItem: NSMenuItem!
    private var launchAtLoginItem: NSMenuItem!

    private var windowCache: [StatusBarWindow: WindowMetrics] = [:]
    private var loadRetryCount: Int = 0

    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.appearance = NSAppearance(named: .darkAqua)

        setupMainMenu()
        setupStatusBar()
        setupWindow()

        ensureServerRunning { [weak self] in
            DispatchQueue.main.async {
                self?.loadDashboard()
                self?.refreshMenuSummary()
                self?.startMenuPolling()
            }
        }
    }

    func applicationWillTerminate(_ notification: Notification) {
        menuUpdateTimer?.invalidate()
        if let proc = serverProcess, proc.isRunning {
            proc.terminate()
            DispatchQueue.global().async {
                proc.waitUntilExit()
            }
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool {
        showDashboard()
        return true
    }

    private func setupMainMenu() {
        let mainMenu = NSMenu()
        let appMenuItem = NSMenuItem()
        mainMenu.addItem(appMenuItem)
        let appMenu = NSMenu()
        appMenu.addItem(withTitle: "打开监控面板", action: #selector(onOpenDashboard), keyEquivalent: "o")
        appMenu.addItem(withTitle: "刷新数据", action: #selector(onReloadWebView), keyEquivalent: "r")
        appMenu.addItem(.separator())
        appMenu.addItem(withTitle: "隐藏窗口", action: #selector(NSWindow.performClose(_:)), keyEquivalent: "w")
        appMenu.addItem(withTitle: "退出 Agent Token Monitor", action: #selector(onQuit), keyEquivalent: "q")
        appMenuItem.submenu = appMenu

        let editMenuItem = NSMenuItem()
        mainMenu.addItem(editMenuItem)
        let editMenu = NSMenu(title: "编辑")
        editMenu.addItem(withTitle: "剪切", action: #selector(NSText.cut(_:)), keyEquivalent: "x")
        editMenu.addItem(withTitle: "拷贝", action: #selector(NSText.copy(_:)), keyEquivalent: "c")
        editMenu.addItem(withTitle: "粘贴", action: #selector(NSText.paste(_:)), keyEquivalent: "v")
        editMenu.addItem(withTitle: "全选", action: #selector(NSText.selectAll(_:)), keyEquivalent: "a")
        editMenuItem.submenu = editMenu

        NSApp.mainMenu = mainMenu
    }

    private func setupWindow() {
        let screenFrame = NSScreen.main?.visibleFrame ?? NSRect(x: 0, y: 0, width: 1600, height: 1000)
        let width: CGFloat = min(1480, max(1080, screenFrame.width - 60))
        let height: CGFloat = min(920, max(700, screenFrame.height - 50))
        let originX = screenFrame.midX - width / 2
        let originY = screenFrame.midY - height / 2

        window = NSWindow(
            contentRect: NSRect(x: originX, y: originY, width: width, height: height),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "Agent Token & API 价值实时监控"
        window.appearance = NSAppearance(named: .darkAqua)
        window.backgroundColor = NSColor(srgbRed: 0.027, green: 0.043, blue: 0.078, alpha: 1.0)
        window.titlebarAppearsTransparent = true
        window.minSize = NSSize(width: 980, height: 640)
        window.delegate = self

        let alwaysOnTop = UserDefaults.standard.bool(forKey: kPrefAlwaysOnTop)
        window.level = alwaysOnTop ? .floating : .normal
        alwaysOnTopItem?.state = alwaysOnTop ? .on : .off

        let config = WKWebViewConfiguration()
        config.userContentController.add(self, name: "agentTokenMonitor")
        config.preferences.setValue(true, forKey: "developerExtrasEnabled")

        webView = WKWebView(frame: window.contentView?.bounds ?? .zero, configuration: config)
        webView.autoresizingMask = [.width, .height]
        webView.navigationDelegate = self
        webView.setValue(false, forKey: "drawsBackground")

        window.contentView?.addSubview(webView)
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func windowShouldClose(_ sender: NSWindow) -> Bool {
        sender.orderOut(nil)
        return false
    }

    private func loadDashboard() {
        guard let url = URL(string: "\(kServerBaseURL)/") else { return }
        webView.load(URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData, timeoutInterval: 10))
    }

    private func showDashboard() {
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        loadRetryCount = 0
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        retryDashboardLoadIfNeeded(error: error)
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: Error) {
        retryDashboardLoadIfNeeded(error: error)
    }

    private func retryDashboardLoadIfNeeded(error: Error) {
        let nsErr = error as NSError
        if nsErr.domain == NSURLErrorDomain && nsErr.code == NSURLErrorCancelled {
            return
        }
        guard loadRetryCount < 15 else { return }
        loadRetryCount += 1
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { [weak self] in
            self?.loadDashboard()
        }
    }

    private func prefBool(_ key: String, defaultValue: Bool) -> Bool {
        if UserDefaults.standard.object(forKey: key) == nil {
            return defaultValue
        }
        return UserDefaults.standard.bool(forKey: key)
    }

    private func activeStatusWindow() -> StatusBarWindow {
        let raw = UserDefaults.standard.string(forKey: kPrefStatusBarWindow) ?? StatusBarWindow.d1.rawValue
        return StatusBarWindow(rawValue: raw) ?? .d1
    }

    private func setupStatusBar() {
        statusItem = NSStatusBar.system.statusItem(withLength: NSStatusItem.variableLength)
        statusItem.button?.font = NSFont.monospacedDigitSystemFont(ofSize: NSFont.systemFontSize, weight: .regular)
        updateStatusBarTitle()

        let menu = NSMenu()

        infoTodayItem = NSMenuItem(title: "今日 (1D): 读取中...", action: nil, keyEquivalent: "")
        infoTodayItem.isEnabled = false
        menu.addItem(infoTodayItem)

        info24hItem = NSMenuItem(title: "近 24h: 读取中...", action: nil, keyEquivalent: "")
        info24hItem.isEnabled = false
        menu.addItem(info24hItem)

        infoPeriodItem = NSMenuItem(title: "近 7 天 (7D): 读取中...", action: nil, keyEquivalent: "")
        infoPeriodItem.isEnabled = false
        menu.addItem(infoPeriodItem)

        infoToolsItem = NSMenuItem(title: "活跃工具: -", action: nil, keyEquivalent: "")
        infoToolsItem.isEnabled = false
        menu.addItem(infoToolsItem)

        infoRateItem = NSMenuItem(title: "实时速率: -", action: nil, keyEquivalent: "")
        infoRateItem.isEnabled = false
        menu.addItem(infoRateItem)

        menu.addItem(.separator())
        menu.addItem(withTitle: "打开实时监控面板", action: #selector(onOpenDashboard), keyEquivalent: "o")
        menu.addItem(withTitle: "在浏览器中打开 (127.0.0.1:\(kServerPort))", action: #selector(onOpenInBrowser), keyEquivalent: "")
        menu.addItem(withTitle: "从 OpenRouter 同步模型单价", action: #selector(onSyncPricing), keyEquivalent: "")
        menu.addItem(withTitle: "刷新 USD→CNY 汇率", action: #selector(onRefreshFx), keyEquivalent: "")

        alwaysOnTopItem = NSMenuItem(title: "窗口置顶", action: #selector(onToggleAlwaysOnTop), keyEquivalent: "")
        alwaysOnTopItem.state = UserDefaults.standard.bool(forKey: kPrefAlwaysOnTop) ? .on : .off
        menu.addItem(alwaysOnTopItem)

        menu.addItem(withTitle: "保存桌面快照 (.png)", action: #selector(onSaveSnapshotMenu), keyEquivalent: "")
        menu.addItem(.separator())

        let currentWin = activeStatusWindow()
        let winParentItem = NSMenuItem(title: "状态栏时间窗口", action: nil, keyEquivalent: "")
        let winSubmenu = NSMenu(title: "状态栏时间窗口")
        statusWindowItems.removeAll()
        for win in StatusBarWindow.allCases {
            let item = NSMenuItem(title: win.menuTitle, action: #selector(onSelectStatusWindow(_:)), keyEquivalent: "")
            item.representedObject = win.rawValue
            item.state = (win == currentWin) ? .on : .off
            winSubmenu.addItem(item)
            statusWindowItems[win] = item
        }
        winParentItem.submenu = winSubmenu
        menu.addItem(winParentItem)

        let metricsParentItem = NSMenuItem(title: "状态栏显示指标", action: nil, keyEquivalent: "")
        let metricsSubmenu = NSMenu(title: "状态栏显示指标")
        statusMetricItems.removeAll()
        let metricSpecs: [(String, String, String)] = [
            ("tokens", "Token 用量", kPrefShowTokens),
            ("cost", "金额 (USD)", kPrefShowCost),
            ("tps", "TPS (输出速度)", kPrefShowTps),
        ]
        for (id, title, prefKey) in metricSpecs {
            let item = NSMenuItem(title: title, action: #selector(onToggleStatusMetric(_:)), keyEquivalent: "")
            item.representedObject = id
            item.state = prefBool(prefKey, defaultValue: true) ? .on : .off
            metricsSubmenu.addItem(item)
            statusMetricItems[id] = item
        }
        metricsParentItem.submenu = metricsSubmenu
        menu.addItem(metricsParentItem)

        compactBarItem = NSMenuItem(title: "极简菜单栏图标 (仅 ⚡)", action: #selector(onToggleCompactBar), keyEquivalent: "")
        compactBarItem.state = UserDefaults.standard.bool(forKey: kPrefCompactMenuBar) ? .on : .off
        menu.addItem(compactBarItem)

        launchAtLoginItem = NSMenuItem(title: "开机自动启动", action: #selector(onToggleLaunchAtLogin), keyEquivalent: "")
        launchAtLoginItem.state = isLaunchAgentInstalled() ? .on : .off
        menu.addItem(launchAtLoginItem)

        menu.addItem(.separator())
        menu.addItem(withTitle: "退出", action: #selector(onQuit), keyEquivalent: "q")

        statusItem.menu = menu
    }

    private func updateStatusBarTitle() {
        let compact = UserDefaults.standard.bool(forKey: kPrefCompactMenuBar)
        if compact {
            statusItem.button?.title = "⚡"
            return
        }

        let active = activeStatusWindow()
        guard let metrics = windowCache[active] else {
            statusItem.button?.title = "⚡ \(active.rawValue) ..."
            return
        }

        let showTokens = prefBool(kPrefShowTokens, defaultValue: true)
        let showCost = prefBool(kPrefShowCost, defaultValue: true)
        let showTps = prefBool(kPrefShowTps, defaultValue: true)

        var parts: [String] = []
        if showTokens {
            parts.append(formatTokens(metrics.tokens))
        }
        if showCost {
            parts.append(String(format: "$%.2f", metrics.cost))
        }
        if showTps {
            if let tps = metrics.tps {
                parts.append(String(format: "%.1f TPS", tps))
            } else {
                parts.append("— TPS")
            }
        }

        if parts.isEmpty {
            statusItem.button?.title = "⚡"
        } else {
            statusItem.button?.title = "⚡ \(active.rawValue) " + parts.joined(separator: " · ")
        }
    }

    private func startMenuPolling() {
        menuUpdateTimer?.invalidate()
        menuUpdateTimer = Timer.scheduledTimer(withTimeInterval: 5.0, repeats: true) { [weak self] _ in
            self?.refreshMenuSummary()
        }
    }

    private func applyWindowPayload(_ win: StatusBarWindow, json: [String: Any], isPrimary: Bool) {
        guard let summary = json["summary"] as? [String: Any] else { return }
        let totalTok = (summary["grand_total"] as? NSNumber)?.doubleValue ?? 0
        let costTotal = (summary["cost_total"] as? NSNumber)?.doubleValue ?? 0
        let noCacheTotal = (summary["no_cache_total"] as? NSNumber)?.doubleValue ?? 0
        let calls = (summary["calls"] as? NSNumber)?.intValue ?? 0
        let avgTps = (summary["avg_tps"] as? NSNumber)?.doubleValue

        windowCache[win] = WindowMetrics(tokens: totalTok, cost: costTotal, tps: avgTps)

        switch win {
        case .d1:
            infoTodayItem.title = String(
                format: "今日 (1D): %@ (%d次) · $%.2f",
                formatTokens(totalTok), calls, costTotal
            )
        case .h24:
            info24hItem.title = String(
                format: "近 24h: %@ (%d次) · $%.2f",
                formatTokens(totalTok), calls, costTotal
            )
        case .d7:
            infoPeriodItem.title = String(
                format: "近 7 天 (7D): %@ · $%.2f (无缓存 $%.2f)",
                formatTokens(totalTok), costTotal, noCacheTotal
            )
        }

        if isPrimary {
            let burnTok = (summary["burn_tok_per_min"] as? NSNumber)?.doubleValue ?? 0
            let burnUsd = (summary["burn_usd_per_hr"] as? NSNumber)?.doubleValue ?? 0
            let meta = json["meta"] as? [String: Any] ?? [:]
            let active5m = (meta["active_convs_5m"] as? NSNumber)?.intValue ?? 0
            let tpsText = avgTps.map { String(format: "%.1f TPS", $0) } ?? "— TPS"
            infoRateItem.title = String(
                format: "5m活跃: %d · %@/m · $%.2f/h · %@",
                active5m, formatTokens(burnTok), burnUsd, tpsText
            )

            if let tools = json["tools"] as? [[String: Any]] {
                let top = tools.prefix(3).compactMap { t -> String? in
                    guard let label = t["label"] as? String else { return nil }
                    let tok = (t["total"] as? NSNumber)?.doubleValue ?? 0
                    return "\(label) \(formatTokens(tok))"
                }
                infoToolsItem.title = top.isEmpty
                    ? "\(win.rawValue) 分布: 暂无"
                    : "\(win.rawValue) 分布: " + top.joined(separator: " · ")
            }
            updateStatusBarTitle()
        }
    }

    private func refreshMenuSummary() {
        let active = activeStatusWindow()
        fetchJson(path: "/api/stats?preset=\(active.preset)&source=all&tz=local&refresh=true") { [weak self] json in
            guard let self = self else { return }
            self.applyWindowPayload(active, json: json, isPrimary: true)

            for win in StatusBarWindow.allCases where win != active {
                self.fetchJson(path: "/api/stats?preset=\(win.preset)&source=all&tz=local&refresh=false") { [weak self] otherJson in
                    self?.applyWindowPayload(win, json: otherJson, isPrimary: false)
                }
            }
        }
    }

    private func formatTokens(_ value: Double) -> String {
        if value >= 1_000_000_000 { return String(format: "%.2fB", value / 1_000_000_000) }
        if value >= 1_000_000 { return String(format: "%.1fM", value / 1_000_000) }
        if value >= 1_000 { return String(format: "%.1fK", value / 1_000) }
        return "\(Int(value.rounded()))"
    }

    private func fetchJson(path: String, completion: @escaping ([String: Any]) -> Void) {
        guard let url = URL(string: "\(kServerBaseURL)\(path)") else { return }
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData, timeoutInterval: 4)
        req.httpMethod = "GET"
        URLSession.shared.dataTask(with: req) { data, _, _ in
            guard let data = data,
                  let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else { return }
            DispatchQueue.main.async {
                completion(obj)
            }
        }.resume()
    }

    private func ensureServerRunning(completion: @escaping () -> Void) {
        DispatchQueue.global(qos: .userInitiated).async { [weak self] in
            guard let self = self else { return }
            if self.isServerHealthy() {
                completion()
                return
            }

            guard let binURL = Bundle.main.url(forResource: "agent-token-monitor", withExtension: nil) else {
                completion()
                return
            }

            let proc = Process()
            proc.executableURL = binURL
            proc.arguments = ["serve", "--host", kServerHost, "--port", "\(kServerPort)"]
            proc.currentDirectoryURL = binURL.deletingLastPathComponent()

            let logURL = URL(fileURLWithPath: "/tmp/agent_token_monitor_server.log")
            FileManager.default.createFile(atPath: logURL.path, contents: nil)
            if let logHandle = try? FileHandle(forWritingTo: logURL) {
                logHandle.seekToEndOfFile()
                proc.standardOutput = logHandle
                proc.standardError = logHandle
            }

            do {
                try proc.run()
                self.serverProcess = proc
            } catch {
                completion()
                return
            }

            for _ in 0..<100 {
                if self.isServerHealthy() {
                    break
                }
                Thread.sleep(forTimeInterval: 0.1)
            }
            completion()
        }
    }

    private func isServerHealthy() -> Bool {
        guard let url = URL(string: "\(kServerBaseURL)/api/health") else { return false }
        let sem = DispatchSemaphore(value: 0)
        var ok = false
        var req = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalAndRemoteCacheData, timeoutInterval: 0.6)
        req.httpMethod = "GET"
        URLSession.shared.dataTask(with: req) { _, resp, err in
            if err == nil, let http = resp as? HTTPURLResponse, http.statusCode == 200 {
                ok = true
            }
            sem.signal()
        }.resume()
        _ = sem.wait(timeout: .now() + 0.8)
        return ok
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        guard message.name == "agentTokenMonitor",
              let body = message.body as? [String: Any],
              let action = body["action"] as? String else { return }

        if action == "saveSnapshot" {
            saveSnapshotPNG()
        } else if action == "exportCsv", let urlStr = body["url"] as? String {
            exportCsv(from: urlStr)
        }
    }

    private func saveSnapshotPNG() {
        showDashboard()
        let cfg = WKSnapshotConfiguration()
        webView.takeSnapshot(with: cfg) { [weak self] image, error in
            guard let self = self, let image = image, error == nil,
                  let tiff = image.tiffRepresentation,
                  let bitmap = NSBitmapImageRep(data: tiff),
                  let pngData = bitmap.representation(using: .png, properties: [:]) else { return }

            DispatchQueue.main.async {
                let panel = NSSavePanel()
                if #available(macOS 11.0, *) {
                    panel.allowedContentTypes = [.png]
                } else {
                    panel.allowedFileTypes = ["png"]
                }
                panel.directoryURL = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Desktop")
                let df = DateFormatter()
                df.dateFormat = "yyyyMMdd_HHmm"
                panel.nameFieldStringValue = "Agent_Token实时监控_\(df.string(from: Date())).png"

                panel.beginSheetModal(for: self.window) { response in
                    if response == .OK, let dest = panel.url {
                        try? pngData.write(to: dest)
                    }
                }
            }
        }
    }

    private func exportCsv(from urlString: String) {
        guard let url = URL(string: urlString) else { return }
        URLSession.shared.dataTask(with: url) { [weak self] data, _, err in
            guard let self = self, let data = data, err == nil else { return }
            DispatchQueue.main.async {
                self.showDashboard()
                let panel = NSSavePanel()
                if #available(macOS 11.0, *) {
                    panel.allowedContentTypes = [.commaSeparatedText]
                } else {
                    panel.allowedFileTypes = ["csv"]
                }
                panel.directoryURL = FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Desktop")
                let df = DateFormatter()
                df.dateFormat = "yyyyMMdd_HHmm"
                panel.nameFieldStringValue = "agent_token_report_\(df.string(from: Date())).csv"
                panel.beginSheetModal(for: self.window) { response in
                    if response == .OK, let dest = panel.url {
                        try? data.write(to: dest)
                    }
                }
            }
        }.resume()
    }

    @objc private func onOpenDashboard() { showDashboard() }

    @objc private func onReloadWebView() {
        loadRetryCount = 0
        loadDashboard()
    }

    @objc private func onOpenInBrowser() {
        if let url = URL(string: kServerBaseURL) {
            NSWorkspace.shared.open(url)
        }
    }

    @objc private func onSyncPricing() {
        guard let url = URL(string: "\(kServerBaseURL)/api/pricing/sync") else { return }
        var req = URLRequest(url: url, timeoutInterval: 18)
        req.httpMethod = "POST"
        URLSession.shared.dataTask(with: req) { [weak self] _, _, _ in
            DispatchQueue.main.async {
                self?.refreshMenuSummary()
                self?.onReloadWebView()
            }
        }.resume()
    }

    @objc private func onRefreshFx() {
        guard let url = URL(string: "\(kServerBaseURL)/api/fx/refresh") else { return }
        var req = URLRequest(url: url, timeoutInterval: 10)
        req.httpMethod = "POST"
        URLSession.shared.dataTask(with: req) { [weak self] _, _, _ in
            DispatchQueue.main.async {
                self?.webView?.evaluateJavaScript("window.__atmSyncFx && window.__atmSyncFx();", completionHandler: nil)
            }
        }.resume()
    }

    @objc private func onSelectStatusWindow(_ sender: NSMenuItem) {
        guard let raw = sender.representedObject as? String,
              let win = StatusBarWindow(rawValue: raw) else { return }
        UserDefaults.standard.set(win.rawValue, forKey: kPrefStatusBarWindow)
        for (w, item) in statusWindowItems {
            item.state = (w == win) ? .on : .off
        }
        updateStatusBarTitle()
        refreshMenuSummary()
    }

    @objc private func onToggleStatusMetric(_ sender: NSMenuItem) {
        guard let id = sender.representedObject as? String else { return }
        let prefKey: String
        switch id {
        case "tokens": prefKey = kPrefShowTokens
        case "cost": prefKey = kPrefShowCost
        case "tps": prefKey = kPrefShowTps
        default: return
        }
        let next = !prefBool(prefKey, defaultValue: true)
        UserDefaults.standard.set(next, forKey: prefKey)
        statusMetricItems[id]?.state = next ? .on : .off
        updateStatusBarTitle()
    }

    @objc private func onToggleAlwaysOnTop() {
        let next = !UserDefaults.standard.bool(forKey: kPrefAlwaysOnTop)
        UserDefaults.standard.set(next, forKey: kPrefAlwaysOnTop)
        window.level = next ? .floating : .normal
        alwaysOnTopItem.state = next ? .on : .off
    }

    @objc private func onSaveSnapshotMenu() { saveSnapshotPNG() }

    @objc private func onToggleCompactBar() {
        let next = !UserDefaults.standard.bool(forKey: kPrefCompactMenuBar)
        UserDefaults.standard.set(next, forKey: kPrefCompactMenuBar)
        compactBarItem.state = next ? .on : .off
        updateStatusBarTitle()
    }

    @objc private func onToggleLaunchAtLogin() {
        if isLaunchAgentInstalled() { removeLaunchAgent() } else { installLaunchAgent() }
        launchAtLoginItem.state = isLaunchAgentInstalled() ? .on : .off
    }

    @objc private func onQuit() { NSApp.terminate(nil) }

    private var launchAgentURL: URL {
        FileManager.default.homeDirectoryForCurrentUser
            .appendingPathComponent("Library/LaunchAgents")
            .appendingPathComponent("\(kLaunchAgentLabel).plist")
    }

    private func isLaunchAgentInstalled() -> Bool {
        FileManager.default.fileExists(atPath: launchAgentURL.path)
    }

    private func installLaunchAgent() {
        let appPath = Bundle.main.bundlePath
        let dir = launchAgentURL.deletingLastPathComponent()
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let plist: [String: Any] = [
            "Label": kLaunchAgentLabel,
            "ProgramArguments": ["/usr/bin/open", "-a", appPath],
            "RunAtLoad": true,
            "KeepAlive": false
        ]
        if let data = try? PropertyListSerialization.data(fromPropertyList: plist, format: .xml, options: 0) {
            try? data.write(to: launchAgentURL)
        }
    }

    private func removeLaunchAgent() {
        try? FileManager.default.removeItem(atPath: launchAgentURL.path)
    }
}
