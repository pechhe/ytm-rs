import SwiftUI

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

// MARK: - The look

/// The peach flow field, drifting while `moving`.
struct PeachField: View {
    var calm: Double = 0
    var moving = true
    @Environment(\.colorScheme) private var scheme

    var body: some View {
        TimelineView(.animation(minimumInterval: 1 / 15, paused: !moving)) { context in
            let t = moving ? context.date.timeIntervalSinceReferenceDate.truncatingRemainder(dividingBy: 10_000) : 0
            GeometryReader { g in
                Rectangle()
                    .colorEffect(ShaderLibrary.peachField(.float2(g.size), .float(Float(6 + t)), .float(scheme == .dark ? 1 : 0), .float(Float(calm))))
            }
        }
        .ignoresSafeArea()
        .accessibilityHidden(true)
    }
}

/// The app's mark in 3D, turning from `since` while `moving`.
struct PeachMark: View {
    var since: Date = .now
    var moving = true
    @Environment(\.displayScale) private var scale

    var body: some View {
        TimelineView(.animation(paused: !moving)) { context in
            let (y, x) = moving ? SplashTiming.spin(context.date.timeIntervalSince(since)) : (0, 0)
            GeometryReader { g in
                Rectangle()
                    .colorEffect(ShaderLibrary.peachMark(.float2(g.size), .float(Float(scale)), .float2(Float(y), Float(x))))
            }
        }
        .aspectRatio(1, contentMode: .fit)
        .accessibilityHidden(true)
    }
}

/// The splash: the field and the mark turning in it, then fading as the mark grows into
/// the app. A tap skips it; with Reduce Motion the mark is still and it's over sooner.
struct SplashView: View {
    let done: () -> Void
    @Environment(\.accessibilityReduceMotion) private var reduceMotion
    @State private var start = Date.now
    @State private var tappedAt: Double?

    var body: some View {
        let timing = SplashTiming.of(reduceMotion: reduceMotion)
        TimelineView(.animation) { context in
            let t = context.date.timeIntervalSince(start)
            let leaving = timing.leaving(at: t, tappedAt: tappedAt)
            let out = leaving.map { $0 * $0 * (3 - 2 * $0) } ?? 1
            let arrive = reduceMotion ? 1 : min(1, t / 0.4)
            ZStack {
                PeachField(moving: !reduceMotion)
                VStack(spacing: 16) {
                    PeachMark(since: start, moving: !reduceMotion)
                        .frame(width: 150, height: 150)
                        .scaleEffect((0.94 + 0.06 * arrive) * (1 + 0.14 * out))
                    Text(verbatim: "Peach Music").font(.title3.weight(.semibold))
                        .offset(y: -10 * out)
                }
                .opacity(arrive)
                .offset(y: -20)
            }
            .opacity(1 - out)
            .onChange(of: leaving == nil) { _, gone in if gone { done() } }
        }
        .contentShape(Rectangle())
        .onTapGesture { if tappedAt == nil { tappedAt = Date.now.timeIntervalSince(start) } }
        .accessibilityElement()
        .accessibilityLabel(Text(verbatim: "Peach Music"))
        .accessibilityAddTraits(.isButton)
        .accessibilityHint(Text("Skips the opening animation"))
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
    @State private var opened = Date.now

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
            PeachField(calm: 0.4, moving: !reduceMotion)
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
        page(spacing: 28) {
            PeachMark(since: opened, moving: !reduceMotion).frame(width: large ? 96 : 150, height: large ? 96 : 150)
            heading("Welcome to Peach Music", "Your music, your radio, and the shows you love. A few quick steps and you're in. Skip any of them.")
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
            PeachMark(since: opened, moving: !reduceMotion).frame(width: large ? 80 : 120, height: large ? 80 : 120)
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
