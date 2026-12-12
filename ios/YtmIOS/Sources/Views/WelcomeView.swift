import AVFoundation
import ImageIO
import SwiftUI

// Shared Mac/iPhone artwork. The PNGs are English lettering, not translations.
enum Comet {
    static let retro = "peach.retro"
    static let sound = "peach.startupSound"
    // One draw per process, independent of SwiftUI rebuilding the view.
    static let opening = ["Phase", "Drift", "Pulse", "Flywheel", "Cascade"].randomElement() ?? "Phase"

    static func url(_ name: String, _ ext: String = "png") -> URL? {
        Bundle.main.url(forResource: name, withExtension: ext, subdirectory: "comet")
    }

    static func image(_ name: String) -> UIImage? {
        UIImage(named: "comet/\(name).png")
    }

    @MainActor
    static func chime() -> AVAudioPlayer? {
        let session = AVAudioSession.sharedInstance()
        guard !session.isOtherAudioPlaying, !session.secondaryAudioShouldBeSilencedHint,
              let url = url("Afterimage", "wav"), let audio = try? AVAudioPlayer(contentsOf: url),
              audio.play() else { return nil }
        return audio
    }
}

/// Play the shared 8 × 6 sheet once, entirely on the compositor. The model
/// layer always holds the last cell, including when Reduce Motion is on.
private struct SectionSymbol: UIViewRepresentable {
    let asset: String

    final class SymbolView: UIView {
        private static let cells = (0..<48).map { frame in
            NSValue(cgRect: CGRect(x: CGFloat(frame % 8) / 8, y: CGFloat(frame / 8) / 6,
                                   width: 1.0 / 8, height: 1.0 / 6))
        }
        private static let cache: NSCache<NSString, CGImage> = {
            let c = NSCache<NSString, CGImage>()
            c.countLimit = 8
            c.totalCostLimit = 36 * 1024 * 1024
            return c
        }()

        private var loadedAsset: String?
        private var decodeTask: Task<Void, Never>?
        private var animatedForWindow = false
        var reduceMotion = false {
            didSet {
                if reduceMotion { layer.removeAnimation(forKey: "entrance") }
            }
        }

        deinit { decodeTask?.cancel() }

        override func didMoveToWindow() {
            super.didMoveToWindow()
            layer.removeAnimation(forKey: "entrance")
            animatedForWindow = false
            playEntranceIfReady()
        }

        private func playEntranceIfReady() {
            guard window != nil, layer.contents != nil, !animatedForWindow,
                  !reduceMotion, !UIAccessibility.isReduceMotionEnabled else { return }
            animatedForWindow = true
            let entrance = CAKeyframeAnimation(keyPath: "contentsRect")
            entrance.values = Self.cells
            entrance.calculationMode = .discrete
            entrance.duration = 0.8
            layer.add(entrance, forKey: "entrance")
        }

        func load(_ asset: String) {
            guard loadedAsset != asset else { return }
            loadedAsset = asset
            layer.removeAnimation(forKey: "entrance")
            animatedForWindow = false
            decodeTask?.cancel()
            layer.contentsRect = Self.cells[47].cgRectValue
            isOpaque = false
            let key = asset as NSString
            if let cached = Self.cache.object(forKey: key) {
                layer.contents = cached
                playEntranceIfReady()
                return
            }
            layer.contents = nil
            guard let url = Comet.url(asset + "-entrance", "webp") else { return }
            decodeTask = Task.detached(priority: .userInitiated) { [weak self] in
                let sourceOptions = [kCGImageSourceShouldCache: false] as CFDictionary
                let decodeOptions = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
                guard let src = CGImageSourceCreateWithURL(url as CFURL, sourceOptions),
                      let cg = CGImageSourceCreateImageAtIndex(src, 0, decodeOptions),
                      !Task.isCancelled else { return }
                let cost = cg.bytesPerRow * cg.height
                await MainActor.run { [weak self] in
                    Self.cache.setObject(cg, forKey: asset as NSString, cost: cost)
                    guard let self, self.loadedAsset == asset else { return }
                    self.layer.contents = cg
                    self.playEntranceIfReady()
                }
            }
        }
    }

    func makeUIView(context: Context) -> SymbolView {
        let view = SymbolView()
        view.reduceMotion = context.environment.accessibilityReduceMotion
        view.load(asset)
        return view
    }

    func updateUIView(_ view: SymbolView, context: Context) {
        view.reduceMotion = context.environment.accessibilityReduceMotion
        view.load(asset)
    }
}

struct CometTitle: View {
    let asset: String
    let label: LocalizedStringKey
    var height: CGFloat = 44
    var font: Font = .title.bold()
    @AppStorage(Comet.retro) private var retro = true
    @Environment(\.colorScheme) private var scheme
    @Environment(\.dynamicTypeSize) private var type
    var body: some View {
        if retro, !type.isAccessibilitySize,
           asset == "Peach-Music" || Bundle.main.preferredLocalizations.first?.hasPrefix("en") == true,
           let image = Comet.image(asset + (scheme == .light ? "-light" : "")) {
            HStack(spacing: 0) {
                if asset != "Peach-Music" {
                    SectionSymbol(asset: asset).frame(width: height, height: height)
                }
                Image(uiImage: image).resizable().scaledToFit().frame(height: height)
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(Text(label)).accessibilityAddTraits(.isHeader)
        } else {
            Text(label).font(font).accessibilityAddTraits(.isHeader)
        }
    }
}

struct CometPreferences: View {
    @AppStorage(Comet.retro) private var retro = true
    @AppStorage(Comet.sound) private var sound = false
    @State private var preview: AVAudioPlayer?
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel

    var body: some View {
        Picker("Choose your look", selection: $retro) {
            Text("Retro").tag(true)
            Text("Plain").tag(false)
        }
        .pickerStyle(.segmented)
        Toggle("Play a sound on startup", isOn: $sound)
        Button("Preview sound", systemImage: "speaker.wave.2") {
            preview?.stop()
            preview = Comet.chime()
        }
        .buttonStyle(.borderless)
        .disabled(player.isPlaying || radio.currentStation != nil)
        .onDisappear { preview?.stop() }
    }
}

struct CometProgress: View {
    let fraction: Double
    @AppStorage(Comet.retro) private var retro = true
    var body: some View {
        if retro {
            GeometryReader { geo in
                ZStack(alignment: .leading) {
                    Capsule().fill(.primary.opacity(0.18)).frame(height: 3)
                    Self.trails.frame(width: geo.size.width * min(1, max(0, fraction)))
                }
            }
            .frame(height: 5)
            .accessibilityElement()
            .accessibilityValue(Text(fraction, format: .percent.precision(.fractionLength(0))))
        } else {
            ProgressView(value: fraction).tint(.primary)
        }
    }

    static var trails: some View {
        VStack(spacing: 0.5) {
            Color(red: 1, green: 0.19, blue: 0.33)
            Color(red: 1, green: 0.47, blue: 0.18)
            Color(red: 1, green: 0.8, blue: 0.25)
        }.frame(height: 5)
    }
}


/// The splash at each launch and, once (for an install from before it too), the welcome:
/// a few steps, each skippable, to sign in, pick stations and follow shows, each through
/// what the app has for it already. Leaving partway opens on the same step next launch;
/// Settings shows it again. A followed show's notification, tapped, puts both away for the
/// rest of that run, so its station is what's seen.
@MainActor
final class WelcomeModel: ObservableObject {
    @Published private var state: WelcomeState
    /// Which way the last move went, for the step's slide.
    private(set) var forward = true

    /// The step showing, or nil once it's been seen (or put away for this run).
    var step: WelcomeStep? { state.step }

    init() {
        state = WelcomeState(saved: UserDefaults.standard.string(forKey: WelcomeProgress.key))
        #if DEBUG
        // Screenshot runs: `-YtmWelcome <step>` opens on that step, `-YtmWelcome seen` on the
        // app. Other fixture runs (`-YtmDemo`, `--radio-debug`) skip it.
        if let asked = UserDefaults.standard.string(forKey: "YtmWelcome") {
            state.saved = asked
        } else if Demo.isOn || ProcessInfo.processInfo.arguments.contains("--radio-debug") {
            state.saved = WelcomeProgress.seen
        }
        #endif
    }

    func go(_ to: WelcomeStep?) {
        let index = { (s: WelcomeStep) in WelcomeStep.allCases.firstIndex(of: s)! }
        forward = to.map { new in step.map { index(new) >= index($0) } ?? true } ?? true
        state.go(to)
        UserDefaults.standard.set(state.saved, forKey: WelcomeProgress.key)
    }

    /// Settings › Show Welcome Again.
    func restart() {
        forward = true
        state.restart()
        UserDefaults.standard.set(state.saved, forKey: WelcomeProgress.key)
    }

    /// A followed show's notification was tapped: its station, not the welcome over it.
    func notificationOpened() { state.notificationOpened() }

    /// The splash is shown at launch, but not for fixture runs that didn't ask for it.
    static var splashes: Bool {
        #if DEBUG
        if UserDefaults.standard.string(forKey: "YtmWelcome") != nil { return true }
        return !Demo.isOn && !ProcessInfo.processInfo.arguments.contains("--radio-debug")
        #else
        return true
        #endif
    }
}

/// The welcome over the app while it's to be shown, and the splash over both at launch.
struct WelcomeGate: View {
    @EnvironmentObject private var welcome: WelcomeModel
    @EnvironmentObject private var alerts: RadioAlerts
    @State private var splash = WelcomeModel.splashes

    var body: some View {
        ZStack {
            if welcome.step != nil {
                WelcomeView().transition(.opacity)
            }
            if splash {
                SplashView { splash = false }
            }
        }
        .animation(.easeInOut(duration: 0.3), value: welcome.step == nil)
        // A notification that launched the app, or tapped with the welcome up: its station.
        .onAppear { if alerts.opened != 0 { notificationOpened() } }
        .onChange(of: alerts.opened) { notificationOpened() }
    }

    private func notificationOpened() {
        welcome.notificationOpened()
        splash = false
    }
}

/// Share the Mac's 60 fps animation, holding its last frame during the fade.
private struct SplashView: View {
    let done: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @AppStorage(Comet.retro) private var retro = true
    @State private var buffer = OpeningFrameBuffer()
    @State private var start = Date.now
    @State private var tappedAt: Double?
    @State private var audio: AVAudioPlayer?

    private static func remaining(_ progress: Double) -> Double {
        let t = min(1, max(0, progress))
        return 1 - t * t * (3 - 2 * t)
    }

    var body: some View {
        let timing = SplashTiming.of(reduceMotion: reduceMotion && audio == nil)
        TimelineView(.animation(minimumInterval: 1 / 60)) { context in
            let t = max(0, context.date.timeIntervalSince(start))
            let leaving = timing.leaving(at: t, tappedAt: tappedAt)
            let progress = leaving ?? 1
            // Let the mark go first. Overlap the two fades without adding a black pause.
            let logo = Self.remaining(progress / 0.66)
            let background = Self.remaining((progress - 0.34) / 0.66)
            ZStack {
                if retro {
                    Color(red: 4 / 255, green: 3 / 255, blue: 9 / 255).ignoresSafeArea()
                    if let frame = buffer.frame(at: Int(t * 60)) {
                        GeometryReader { geo in
                            OpeningFrame(image: frame)
                                .equatable()
                                .opacity(logo)
                                .frame(width: min(geo.size.width * 1.22, geo.size.height * 1.6, 1080))
                                .position(x: geo.size.width / 2, y: geo.size.height / 2)
                        }
                    }
                }
            }
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            // Fade the composite, not two overlapping black rectangles.
            .compositingGroup()
            .opacity(background)
            .onChange(of: leaving == nil) { _, gone in if gone { done() } }
        }
        .onAppear {
            if retro {
                let animation = reduceMotion ? nil : Comet.url(Comet.opening, "webp")
                if let url = animation ?? Comet.url("Still", "jpg") {
                    buffer.start(url: url)
                }
            }
            start = .now
            if UserDefaults.standard.bool(forKey: Comet.sound) { audio = Comet.chime() }
            if !retro && audio == nil { done() }
        }
        .onDisappear {
            audio?.stop()
            buffer.stop()
        }
        .allowsHitTesting(retro)
        .accessibilityHidden(!retro)
        .contentShape(Rectangle())
        .onTapGesture {
            audio?.stop()
            if tappedAt == nil { tappedAt = Date.now.timeIntervalSince(start) }
        }
        .accessibilityElement()
        .accessibilityLabel(Text(verbatim: "Peach Music"))
        .accessibilityAddTraits(.isButton)
        .accessibilityHint(Text("Skips the opening animation"))
    }
}

/// Decodes opening animation frames off the main thread in a small sliding window,
/// keeping `kCGImageSourceShouldCache` off on the source so CoreGraphics never retains all
/// frames, and bounding work to at most one in-flight decode job at a time.
@MainActor
private final class OpeningFrameBuffer {
    // Keep ImageIO's non-Sendable source on one executor, away from SwiftUI.
    private actor Decoder {
        private let source: CGImageSource
        let count: Int

        init?(url: URL) {
            let options = [kCGImageSourceShouldCache: false] as CFDictionary
            guard let src = CGImageSourceCreateWithURL(url as CFURL, options) else { return nil }
            count = CGImageSourceGetCount(src)
            source = src
        }

        func decode(_ index: Int) -> CGImage? {
            let options = [kCGImageSourceShouldCacheImmediately: true] as CFDictionary
            return CGImageSourceCreateImageAtIndex(source, index, options)
        }
    }

    private var source: Decoder?
    private var window = OpeningFrameWindow(frameCount: 0)
    private var decoded: [Int: CGImage] = [:]
    private var inFlight = false
    private var latestRequested = 0
    private var lastDisplayed: (index: Int, image: CGImage)?

    func start(url: URL) {
        stop()
        guard let decoder = Decoder(url: url) else { return }
        source = decoder
        window = OpeningFrameWindow(frameCount: decoder.count)
        kickDecode()
    }

    func frame(at requested: Int) -> CGImage? {
        guard source != nil, let clamped = window.clamped(requested) else { return nil }
        latestRequested = clamped
        let ready = Set(decoded.keys)
        var shown = lastDisplayed?.image
        if let idx = window.displayIndex(for: clamped, ready: ready), let img = decoded[idx] {
            lastDisplayed = (idx, img)
            shown = img
            for old in window.evictable(displayed: idx, from: ready) {
                decoded.removeValue(forKey: old)
            }
        }
        kickDecode()
        return shown
    }

    func stop() {
        source = nil
        window = OpeningFrameWindow(frameCount: 0)
        decoded.removeAll()
        inFlight = false
        latestRequested = 0
        lastDisplayed = nil
    }

    private func kickDecode() {
        guard !inFlight, let src = source,
              let idx = window.nextDecodeIndex(for: latestRequested, ready: Set(decoded.keys))
        else { return }
        inFlight = true
        Task(priority: .userInitiated) { [weak self] in
            let image = await src.decode(idx)
            guard let self, self.source === src else { return }
            self.inFlight = false
            // Don't spin on a bad frame. The next display tick advances the playhead.
            guard let image else { return }
            if idx >= (self.lastDisplayed?.index ?? 0) {
                self.decoded[idx] = image
            }
            self.kickDecode()
        }
    }
}

private struct OpeningFrame: View, Equatable {
    let image: CGImage

    static func == (lhs: Self, rhs: Self) -> Bool {
        lhs.image === rhs.image
    }

    var body: some View {
        Image(decorative: image, scale: 1).resizable().scaledToFit()
    }
}

// MARK: - The steps

struct WelcomeView: View {
    @EnvironmentObject private var welcome: WelcomeModel
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var alerts: RadioAlerts
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @Environment(\.dynamicTypeSize) private var typeSize
    @State private var showingSignIn = false

    /// Accessibility text sizes: the footer's buttons stacked, the marks smaller.
    private var large: Bool { typeSize.isAccessibilitySize }

    /// Where a step's scrolling opens: its top, or (debug screenshot runs,
    /// `-YtmWelcomeScrollEnd YES`) its end.
    private var scrollStart: UnitPoint {
        #if DEBUG
        if UserDefaults.standard.bool(forKey: "YtmWelcomeScrollEnd") { return .bottom }
        #endif
        return .top
    }

    /// The picks that are still stations: one removed since counts for nothing.
    private var picks: [String] { RadioPicks.valid(radio.picks, among: radio.stations.map(\.url)) }

    var body: some View {
        let step = welcome.step ?? .done
        ZStack {
            AmbientGradientCanvas(color: .orange)
            VStack(spacing: 0) {
                header(step)
                Group {
                    switch step {
                    case .welcome: intro
                    case .youtube: youtube
                    case .stations: stations
                    case .shows: shows
                    case .done: done
                    }
                }
                .id(step)
                .transition(reduceMotion ? .opacity : .asymmetric(
                    insertion: .move(edge: welcome.forward ? .trailing : .leading).combined(with: .opacity),
                    removal: .move(edge: welcome.forward ? .leading : .trailing).combined(with: .opacity)))
                .frame(maxWidth: 560, maxHeight: .infinity)
                footer(step)
            }
            .padding(.horizontal, 24)
        }
        .tint(.pink)
        .sheet(isPresented: $showingSignIn) {
            YouTubeSignInSheet { showingSignIn = false }
        }
    }

    private func move(_ to: WelcomeStep?) {
        withAnimation(reduceMotion ? .easeInOut(duration: 0.2) : .spring(duration: 0.4)) { welcome.go(to) }
    }

    private func header(_ step: WelcomeStep) -> some View {
        HStack {
            // At accessibility sizes, beside Skip Setup rather than under it.
            if large { dots(step) }
            Spacer()
            if step != .done {
                Button("Skip Setup") { move(nil) }
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.secondary)
            }
        }
        .overlay { if !large { dots(step) } }
        .frame(minHeight: 44)
        // Controls around the step stop growing at the second accessibility size, so the
        // step itself keeps the room (its own text grows all the way).
        .dynamicTypeSize(...DynamicTypeSize.accessibility2)
    }

    /// One dot a step, the current one long; a step behind or already done is peach.
    private func dots(_ at: WelcomeStep) -> some View {
        let index = WelcomeStep.allCases.firstIndex(of: at) ?? 0
        return HStack(spacing: 8) {
            ForEach(Array(WelcomeStep.allCases.enumerated()), id: \.offset) { i, s in
                Capsule()
                    .fill(s == at ? Color.peach : (i < index || isDone(s)) ? Color.peach.opacity(0.55) : Color.primary.opacity(0.18))
                    .frame(width: s == at ? 22 : 8, height: 8)
            }
        }
        .accessibilityElement()
        .accessibilityLabel(Text("Step \(index + 1) of \(WelcomeStep.allCases.count)"))
    }

    private func isDone(_ step: WelcomeStep) -> Bool {
        switch step {
        case .youtube: client.isSignedIn
        case .stations: !picks.isEmpty
        case .shows: !alerts.follows.isEmpty
        case .welcome, .done: false
        }
    }

    /// Back, and on. At accessibility sizes they're stacked, on first, each the full width,
    /// so both are always on screen.
    private func footer(_ step: WelcomeStep) -> some View {
        Group {
            if large {
                VStack(spacing: 10) {
                    onward(step).frame(maxWidth: .infinity)
                    if step.back != nil { back(step).frame(maxWidth: .infinity) }
                }
            } else {
                HStack {
                    if step.back != nil { back(step) }
                    Spacer()
                    onward(step)
                }
            }
        }
        .buttonBorderShape(.capsule)
        .controlSize(.large)
        .frame(maxWidth: 560)
        .padding(.top, 8)
        .padding(.bottom, 8)
        .dynamicTypeSize(...DynamicTypeSize.accessibility2)
    }

    private func back(_ step: WelcomeStep) -> some View {
        Button { move(step.back) } label: {
            Label("Back", systemImage: "chevron.left").frame(maxWidth: large ? .infinity : nil)
        }
        .buttonStyle(.bordered)
        .tint(.primary)
    }

    @ViewBuilder
    private func onward(_ step: WelcomeStep) -> some View {
        let wide = { (title: LocalizedStringKey) in Text(title).frame(maxWidth: self.large ? .infinity : nil) }
        switch step {
        case .welcome:
            Button { move(step.next) } label: { wide("Get Started") }.buttonStyle(.borderedProminent)
        case .done:
            Button { move(nil) } label: { wide("Start Listening") }.buttonStyle(.borderedProminent)
        default:
            if isDone(step) {
                Button { move(step.next) } label: { wide("Next") }.buttonStyle(.borderedProminent)
            } else {
                Button { move(step.next) } label: { wide("Skip") }.buttonStyle(.bordered).tint(.primary)
            }
        }
    }

    /// A step's content, centred in the space there is, scrolling when it's taller (large
    /// text): nothing cut off or squeezed.
    private func page<Content: View>(spacing: CGFloat, @ViewBuilder _ content: () -> Content) -> some View {
        let content = VStack(spacing: spacing) { content() }
        return GeometryReader { g in
            ScrollView {
                content
                    .padding(.vertical, 16)
                    .frame(maxWidth: .infinity, minHeight: g.size.height)
            }
            .scrollBounceBehavior(.basedOnSize)
            .scrollIndicators(.hidden)
            .defaultScrollAnchor(scrollStart)
        }
    }

    private func heading(_ title: LocalizedStringKey, _ line: LocalizedStringKey) -> some View {
        VStack(spacing: 10) {
            Text(title).font(.largeTitle.bold()).multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
            Text(line).font(.body).foregroundStyle(.secondary).multilineTextAlignment(.center)
                .fixedSize(horizontal: false, vertical: true)
        }
    }

    private func badge(_ symbol: String) -> some View {
        Image(systemName: symbol)
            .font(.system(size: 30, weight: .semibold))
            .foregroundStyle(Color.peach)
            .frame(width: 72, height: 72)
            .background(Color.peach.opacity(0.14), in: Circle())
    }

    private func ticked(_ text: Text, _ on: Bool) -> some View {
        Label { text.foregroundStyle(on ? .primary : .secondary).fixedSize(horizontal: false, vertical: true) } icon: {
            Image(systemName: on ? "checkmark.circle.fill" : "circle").foregroundStyle(on ? Color.peach : .secondary)
        }
        .font(.body.weight(.semibold))
    }

    private var intro: some View {
        page(spacing: 20) {
            CometTitle(asset: "Peach-Music", label: "Peach Music", height: 66)
            heading("Welcome to Peach Music", "Your music, your radio, and the shows you love. A few quick steps and you're in. Skip any of them.")
            Text("Choose your look").font(.headline)
            CometPreferences()
            Text("Change it anytime in Settings → Appearance.").font(.footnote).foregroundStyle(.secondary)
        }
    }

    private var youtube: some View {
        page(spacing: 24) {
            badge("person.crop.circle")
            heading("Sign In to YouTube Music", "Your library, playlists, likes and mixes come with you. You can listen without signing in, too.")
            if client.isSignedIn {
                ticked(Text("Signed in"), true)
            } else {
                Button { showingSignIn = true } label: {
                    Label("Sign in to YouTube Music", systemImage: "person.crop.circle.badge.plus")
                }
                .buttonStyle(.borderedProminent)
                .buttonBorderShape(.capsule)
                .controlSize(.large)
            }
        }
    }

    private var stations: some View {
        ScrollView {
            VStack(spacing: 24) {
                heading("Pick the Stations You Like", "They'll come first in Radio. Pick as many as you like.")
                    .padding(.top, 24)
                // Two wider columns at accessibility sizes, for the names' room.
                LazyVGrid(columns: [GridItem(.adaptive(minimum: large ? 130 : 96, maximum: large ? 200 : 140), spacing: 16, alignment: .top)], spacing: 18) {
                    // As listed, not with the picks first: a tile doesn't move when it's picked.
                    ForEach(radio.stations) { station in
                        PickTile(station: station, picked: radio.picks.contains(station.url)) {
                            radio.picks = RadioPicks.toggled(radio.picks, station.url)
                        }
                    }
                }
            }
            .padding(.bottom, 16)
        }
        .scrollIndicators(.hidden)
        .defaultScrollAnchor(scrollStart)
        // Their schedules start reading now, for the next step.
        .onAppear { radio.wantShows(showStations.map(\.url)) }
    }

    /// The stations whose shows the Shows step lists (`WelcomeShows.stations`).
    private var showStations: [RadioStation] {
        WelcomeShows.stations(radio.stations, picks: radio.picks, url: \.url, added: \.added, listsShows: { RadioAlerts.canFollow(on: $0.url) })
    }

    private var shows: some View {
        let stations = showStations
        let now = Int64(Date.now.timeIntervalSince1970 * 1000)
        let lists = stations.map { s in
            (s, WelcomeShows.upcoming(radio.lineups[s.url] ?? [], nowMs: now, most: 5, title: \.title, endMs: \.end_ms))
        }.filter { !$0.1.isEmpty }
        let top = VStack(spacing: 16) {
            heading("Follow a Few Shows", "Get a notification when a show you follow is on.")
            if alerts.denied {
                Text("Notifications are off for Peach Music. Turn them on in Settings.").font(.footnote).foregroundStyle(.secondary)
                    .multilineTextAlignment(.center)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        return Group {
            if stations.isEmpty || lists.isEmpty {
                page(spacing: 16) {
                    top
                    Spacer().frame(height: 24)
                    if stations.isEmpty {
                        Text("None of these stations list their shows yet. You can follow shows later from Radio.")
                            .foregroundStyle(.secondary).multilineTextAlignment(.center)
                            .fixedSize(horizontal: false, vertical: true)
                    } else {
                        ProgressView()
                        Text("Reading the schedules…").foregroundStyle(.secondary)
                    }
                }
            } else {
                // The heading scrolls with the shows, so they have the room at large sizes.
                ScrollViewReader { proxy in List {
                    top.frame(maxWidth: .infinity)
                        .listRowBackground(Color.clear)
                        .listRowInsets(EdgeInsets(top: 24, leading: 0, bottom: 8, trailing: 0))
                    ForEach(lists, id: \.0.url) { station, upcoming in
                        Section {
                            ForEach(upcoming, id: \.start_ms) { show in
                                showRow(show, on: station, now: now)
                                    .listRowBackground(Color.primary.opacity(0.05))
                                    .id("\(station.url)|\(show.start_ms)")
                            }
                        } header: {
                            Text(verbatim: station.name)
                        }
                    }
                }
                .listStyle(.insetGrouped)
                .scrollContentBackground(.hidden)
                // A list doesn't take a default anchor: the last show, scrolled to.
                .onAppear {
                    if scrollStart == .bottom, let (station, upcoming) = lists.last, let show = upcoming.last {
                        proxy.scrollTo("\(station.url)|\(show.start_ms)", anchor: .bottom)
                    }
                }
                }
            }
        }
        .task(id: stations.map(\.url)) {
            // Again while it's open: a read that failed is tried again when it's due.
            while !Task.isCancelled {
                radio.wantShows(stations.map(\.url))
                try? await Task.sleep(for: .seconds(5))
            }
        }
    }

    /// A show, and Follow: beside it, or under it at accessibility sizes.
    private func showRow(_ show: RadioShow, on station: RadioStation, now: Int64) -> some View {
        let about = VStack(alignment: .leading, spacing: 2) {
            Text(verbatim: RadioFormat.title(show)).font(.body.weight(.semibold)).lineLimit(large ? 3 : 1)
            Text(verbatim: show.isOn(at: now) ? String(localized: "On now") : RadioFormat.day(show.start_ms))
                .font(.subheadline).foregroundStyle(.secondary)
        }
        return Group {
            if large {
                VStack(alignment: .leading, spacing: 8) {
                    about
                    FollowButton(show: show, station: station)
                }
            } else {
                HStack {
                    about
                    Spacer()
                    FollowButton(show: show, station: station)
                }
            }
        }
    }

    private var done: some View {
        page(spacing: 24) {
            CometTitle(asset: "Peach-Music", label: "Peach Music", height: 58)
            heading("You're All Set", "Here's what's ready.")
            VStack(alignment: .leading, spacing: 12) {
                if client.isSignedIn {
                    ticked(Text("Signed in to YouTube Music"), true)
                } else {
                    ticked(Text("Not signed in: sign in any time from Settings"), false)
                }
                if !picks.isEmpty {
                    ticked(Text("^[\(picks.count) station](inflect: true) picked"), true)
                }
                if !alerts.follows.isEmpty {
                    ticked(Text("Following ^[\(alerts.follows.count) show](inflect: true)"), true)
                }
            }
        }
    }
}

/// A station's tile to pick: its logo and name, ringed and ticked once picked.
private struct PickTile: View {
    let station: RadioStation
    let picked: Bool
    let toggle: () -> Void
    @Environment(\.dynamicTypeSize) private var typeSize

    var body: some View {
        Button(action: toggle) {
            VStack(alignment: .leading, spacing: 6) {
                GeometryReader { g in
                    StationTile(name: station.name, logo: station.logo, size: g.size.width)
                        .overlay {
                            RoundedRectangle(cornerRadius: g.size.width * 0.16 + 3, style: .continuous)
                                .strokeBorder(Color.peach, lineWidth: 3)
                                .padding(-4)
                                .opacity(picked ? 1 : 0)
                        }
                        .overlay(alignment: .topTrailing) {
                            if picked {
                                // To the tile's size, not the text's: it stays in its corner.
                                Image(systemName: "checkmark.circle.fill")
                                    .font(.system(size: max(18, g.size.width * 0.2)))
                                    .symbolRenderingMode(.palette)
                                    .foregroundStyle(.white, Color.peach)
                                    .padding(6)
                                    .transition(.scale.combined(with: .opacity))
                            }
                        }
                }
                .aspectRatio(1, contentMode: .fit)
                Text(verbatim: station.name).font(.caption.weight(.semibold))
                    .lineLimit(typeSize.isAccessibilitySize ? 3 : 1)
                    .fixedSize(horizontal: false, vertical: true)
            }
            .animation(.snappy(duration: 0.2), value: picked)
        }
        .buttonStyle(.plain)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel(Text(verbatim: station.name))
        .accessibilityAddTraits(picked ? [.isButton, .isSelected] : .isButton)
        .sensoryFeedback(.selection, trigger: picked)
    }
}

/// Signing in to YouTube Music in its own page, as from Settings: the library syncs after.
struct YouTubeSignInSheet: View {
    @EnvironmentObject private var client: YTMClient
    @EnvironmentObject private var store: YtmCoreStore
    let close: () -> Void

    var body: some View {
        NavigationStack {
            YTMWebAuthView { cookies in
                client.setCookies(cookies)
                close()
                Task { await client.syncLibrary(into: store) }
            }
            .navigationTitle("Sign in to YouTube Music")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel", action: close)
                }
            }
        }
    }
}

extension Color {
    /// The mark's middle: the welcome's dots, ticks and picks.
    static let peach = Color(UIColor { $0.userInterfaceStyle == .dark ? UIColor(red: 1, green: 0.59, blue: 0.38, alpha: 1) : UIColor(red: 0.91, green: 0.38, blue: 0.2, alpha: 1) })
}
