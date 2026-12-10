import Foundation
import JavaScriptCore

/// Solves YouTube Music WEB_REMIX stream challenges (`n` throttling parameter & `signatureCipher`)
/// directly on-device using Apple's native JavaScriptCore and the bundled yt-dlp EJS solver.
/// Mirrors Mac's `src/jsc.rs`: preprocesses YouTube's `base.js` once per player version and caches
/// the preprocessed solver script on disk for instant subsequent launches.
actor WebMusicSolver {
    static let shared = WebMusicSolver()

    struct PlayerInfo: Sendable {
        let id: String
        let sts: Int
    }

    private var cachedPlayer: (info: PlayerInfo, fetchedAt: Date)?
    private var jsContext: JSContext?
    private var loadedPlayerId: String?
    private let session: URLSession

    init() {
        let cfg = URLSessionConfiguration.ephemeral
        cfg.timeoutIntervalForRequest = 20
        self.session = URLSession(configuration: cfg)
    }

    private static var cacheDir: URL {
        let base = FileManager.default.urls(for: .cachesDirectory, in: .userDomainMask).first
            ?? FileManager.default.temporaryDirectory
        let dir = base.appendingPathComponent("ejs", isDirectory: true)
        try? FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        return dir
    }

    /// Returns the current YouTube player ID + `signatureTimestamp` (`sts`), preprocessing `base.js` once per player version.
    func preparePlayer() async throws -> PlayerInfo {
        if let c = cachedPlayer, Date().timeIntervalSince(c.fetchedAt) < 3600 {
            return c.info
        }

        // 1. Fetch iframe_api to locate the current 8-hex player ID
        let iframeURL = URL(string: "https://www.youtube.com/iframe_api")!
        let (iframeData, _) = try await session.data(from: iframeURL)
        let iframe = String(decoding: iframeData, as: UTF8.self)
        guard let pid = Self.matchFirst(#"player\\?/([0-9a-f]{8})\\?/"#, in: iframe) else {
            throw YTMError.unplayable("Couldn't find YouTube player version.")
        }

        let scriptFile = Self.cacheDir.appendingPathComponent("\(pid).js")
        let stsFile = Self.cacheDir.appendingPathComponent("\(pid).sts")

        // 2. Reuse cached preprocessed solver + sts when available
        if let stsText = try? String(contentsOf: stsFile, encoding: .utf8),
           let sts = Int(stsText.trimmingCharacters(in: .whitespacesAndNewlines)),
           FileManager.default.fileExists(atPath: scriptFile.path) {
            let info = PlayerInfo(id: pid, sts: sts)
            cachedPlayer = (info, Date())
            return info
        }

        // 3. Download base.js and extract signatureTimestamp (sts)
        let baseURL = URL(string: "https://www.youtube.com/s/player/\(pid)/player_ias.vflset/en_US/base.js")!
        let (baseData, _) = try await session.data(from: baseURL)
        let base = String(decoding: baseData, as: UTF8.self)
        guard let stsStr = Self.matchFirst(#"(?:signatureTimestamp|sts)\s*:\s*(\d{5})"#, in: base),
              let sts = Int(stsStr) else {
            throw YTMError.unplayable("Couldn't read YouTube signatureTimestamp.")
        }

        // 4. Preprocess base.js using bundled yt.solver.lib.min.js + yt.solver.core.min.js inside JavaScriptCore
        guard let libURL = Bundle.main.url(forResource: "yt.solver.lib.min", withExtension: "js"),
              let coreURL = Bundle.main.url(forResource: "yt.solver.core.min", withExtension: "js"),
              let lib = try? String(contentsOf: libURL, encoding: .utf8),
              let core = try? String(contentsOf: coreURL, encoding: .utf8)
        else {
            throw YTMError.unplayable("Missing bundled EJS solver scripts.")
        }

        let preprocessed: String = try await Task.detached(priority: .userInitiated) {
            guard let ctx = JSContext() else {
                throw YTMError.unplayable("JavaScriptCore unavailable.")
            }
            var jsErr: String?
            ctx.exceptionHandler = { _, ex in jsErr = ex?.toString() }
            ctx.evaluateScript(lib)
            ctx.evaluateScript("Object.assign(globalThis, lib);")
            ctx.evaluateScript(core)
            ctx.setObject(base, forKeyedSubscript: "__base" as NSString)
            let out = ctx.evaluateScript("JSON.stringify(jsc({type:'player', player:__base, output_preprocessed:true, requests:[]}))")?.toString()
            if let jsErr { throw YTMError.unplayable("Player preprocess error: \(jsErr)") }
            guard let data = out?.data(using: .utf8),
                  let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
                  let pre = obj["preprocessed_player"] as? String, !pre.isEmpty
            else {
                throw YTMError.unplayable("Solver returned no preprocessed player.")
            }
            return pre
        }.value

        try? preprocessed.write(to: scriptFile, atomically: true, encoding: .utf8)
        try? String(sts).write(to: stsFile, atomically: true, encoding: .utf8)
        let info = PlayerInfo(id: pid, sts: sts)
        cachedPlayer = (info, Date())
        return info
    }

    /// Solve optional `n` throttle parameter and `sig` cipher string using the preprocessed player.
    func solve(player: PlayerInfo, n: String?, sig: String?) async throws -> (n: String?, sig: String?) {
        if loadedPlayerId != player.id || jsContext == nil {
            let scriptFile = Self.cacheDir.appendingPathComponent("\(player.id).js")
            let pre = try String(contentsOf: scriptFile, encoding: .utf8)
            guard let ctx = JSContext() else {
                throw YTMError.unplayable("JavaScriptCore unavailable.")
            }
            var jsErr: String?
            ctx.exceptionHandler = { _, ex in jsErr = ex?.toString() }
            ctx.evaluateScript("var _r = {n:null, sig:null}; (function(_result){\n" + pre + "\n})(_r);")
            if let jsErr {
                throw YTMError.unplayable("Solver init error: \(jsErr)")
            }
            jsContext = ctx
            loadedPlayerId = player.id
        }

        guard let ctx = jsContext else {
            throw YTMError.unplayable("Solver context missing.")
        }
        var jsErr: String?
        ctx.exceptionHandler = { _, ex in jsErr = ex?.toString() }

        var solvedN: String? = nil
        if let n {
            ctx.setObject(n, forKeyedSubscript: "__in_n" as NSString)
            if let res = ctx.evaluateScript("(typeof _r.n === 'function') ? _r.n(__in_n) : __in_n")?.toString(), !res.isEmpty {
                solvedN = res
            }
        }
        var solvedSig: String? = nil
        if let sig {
            ctx.setObject(sig, forKeyedSubscript: "__in_sig" as NSString)
            if let res = ctx.evaluateScript("(typeof _r.sig === 'function') ? _r.sig(__in_sig) : null")?.toString(), res != "null", !res.isEmpty {
                solvedSig = res
            }
        }
        if let jsErr {
            throw YTMError.unplayable("Solve error: \(jsErr)")
        }
        return (solvedN, solvedSig)
    }

    /// Resolve a format dict from `WEB_REMIX` (`url` or `signatureCipher`) into a directly playable URL.
    func resolveFormatURL(_ format: [String: Any], player: PlayerInfo) async throws -> URL? {
        var rawURL: String?
        var cipherS: String?
        var cipherSp = "signature"

        if let u = format["url"] as? String {
            rawURL = u
        } else if let c = format["signatureCipher"] as? String ?? format["cipher"] as? String,
                  let comps = URLComponents(string: "https://x/?" + c),
                  let items = comps.queryItems {
            rawURL = items.first(where: { $0.name == "url" })?.value
            cipherS = items.first(where: { $0.name == "s" })?.value
            if let sp = items.first(where: { $0.name == "sp" })?.value, !sp.isEmpty {
                cipherSp = sp
            }
        }
        guard let rawURL, var comps = URLComponents(string: rawURL) else { return nil }
        var items = comps.queryItems ?? []
        let nParam = items.first(where: { $0.name == "n" })?.value

        if nParam != nil || cipherS != nil {
            let solved = try await solve(player: player, n: nParam, sig: cipherS)
            if let nOut = solved.n {
                for i in items.indices where items[i].name == "n" {
                    items[i].value = nOut
                }
            }
            if let sigOut = solved.sig {
                items.removeAll { $0.name == cipherSp }
                items.append(URLQueryItem(name: cipherSp, value: sigOut))
            }
            comps.queryItems = items
        }
        return comps.url
    }

    private static func matchFirst(_ pattern: String, in text: String) -> String? {
        guard let re = try? NSRegularExpression(pattern: pattern),
              let m = re.firstMatch(in: text, range: NSRange(text.startIndex..., in: text)),
              m.numberOfRanges > 1,
              let r = Range(m.range(at: 1), in: text)
        else { return nil }
        return String(text[r])
    }
}
