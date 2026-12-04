import SwiftUI

/// The splash at each launch and, once (for an install from before it too), the welcome:
/// a few steps, each skippable, to sign in, pick stations and follow shows, each through
/// what the app has for it already. Leaving partway opens on the same step next launch;
/// Settings shows it again.
@MainActor
final class WelcomeModel: ObservableObject {
    /// The step showing, or nil once it's been seen.
    @Published private(set) var step: WelcomeStep?
    /// Which way the last move went, for the step's slide.
    private(set) var forward = true

    init() {
        let saved = UserDefaults.standard.string(forKey: WelcomeProgress.key)
        step = WelcomeProgress.step(saved: saved)
        #if DEBUG
        // Screenshot runs: `-YtmWelcome <step>` opens on that step, `-YtmWelcome seen` on the
        // app. Other fixture runs (`-YtmDemo`, `--radio-debug`) skip it.
        if let asked = UserDefaults.standard.string(forKey: "YtmWelcome") {
            step = WelcomeStep(rawValue: asked)
        } else if Demo.isOn || ProcessInfo.processInfo.arguments.contains("--radio-debug") {
            step = nil
        }
        #endif
    }

    func go(_ to: WelcomeStep?) {
        forward = to.map { new in step.map { WelcomeStep.allCases.firstIndex(of: new)! >= WelcomeStep.allCases.firstIndex(of: $0)! } ?? true } ?? true
        step = to
        UserDefaults.standard.set(WelcomeProgress.saved(to), forKey: WelcomeProgress.key)
    }

    func finish() { go(nil) }

    /// Settings › Show Welcome Again.
    func restart() { go(.welcome) }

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
    @State private var showingSignIn = false
    @State private var opened = Date.now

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
            Spacer()
            if step != .done {
                Button("Skip Setup") { move(nil) }
                    .font(.subheadline.weight(.semibold))
                    .foregroundStyle(.secondary)
            }
        }
        .overlay { dots(step) }
        .frame(height: 44)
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
        case .stations: !radio.picks.isEmpty
        case .shows: !alerts.follows.isEmpty
        case .welcome, .done: false
        }
    }

    private func footer(_ step: WelcomeStep) -> some View {
        HStack {
            if step.back != nil {
                Button { move(step.back) } label: { Label("Back", systemImage: "chevron.left") }
                    .buttonStyle(.bordered)
                    .tint(.primary)
            }
            Spacer()
            switch step {
            case .welcome:
                Button("Get Started") { move(step.next) }.buttonStyle(.borderedProminent)
            case .done:
                Button("Start Listening") { move(nil) }.buttonStyle(.borderedProminent)
            default:
                if isDone(step) {
                    Button("Next") { move(step.next) }.buttonStyle(.borderedProminent)
                } else {
                    Button("Skip") { move(step.next) }.buttonStyle(.bordered).tint(.primary)
                }
            }
        }
        .buttonBorderShape(.capsule)
        .controlSize(.large)
        .frame(maxWidth: 560)
        .padding(.bottom, 8)
    }

    private func heading(_ title: LocalizedStringKey, _ line: LocalizedStringKey) -> some View {
        VStack(spacing: 10) {
            Text(title).font(.largeTitle.bold()).multilineTextAlignment(.center)
            Text(line).font(.body).foregroundStyle(.secondary).multilineTextAlignment(.center)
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
        Label { text.foregroundStyle(on ? .primary : .secondary) } icon: {
            Image(systemName: on ? "checkmark.circle.fill" : "circle").foregroundStyle(on ? Color.peach : .secondary)
        }
        .font(.body.weight(.semibold))
    }

    private var intro: some View {
        VStack(spacing: 28) {
            Spacer()
            PeachMark(since: opened, moving: !reduceMotion).frame(width: 150, height: 150)
            heading("Welcome to Peach Music", "Your music, your radio, and the shows you love. A few quick steps and you're in. Skip any of them.")
            Spacer()
        }
    }

    private var youtube: some View {
        VStack(spacing: 24) {
            Spacer()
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
            Spacer()
        }
    }

    private var stations: some View {
        ScrollView {
            VStack(spacing: 24) {
                heading("Pick the Stations You Like", "They'll come first in Radio. Pick as many as you like.")
                    .padding(.top, 24)
                LazyVGrid(columns: [GridItem(.adaptive(minimum: 96, maximum: 140), spacing: 16)], spacing: 18) {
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
        // Their schedules start reading now, for the next step.
        .onAppear { radio.wantShows(showStations.map(\.url)) }
    }

    /// The stations whose shows the Shows step lists: those picked that list their shows,
    /// or with none picked, the built-in ones that do.
    private var showStations: [RadioStation] {
        let listed = radio.stations.filter { RadioAlerts.canFollow(on: $0.url) }
        return radio.picks.isEmpty ? listed.filter { !$0.added } : RadioPicks.pickedFirst(listed.filter { radio.picks.contains($0.url) }, picks: radio.picks, url: \.url)
    }

    private var shows: some View {
        let stations = showStations
        let now = Int64(Date.now.timeIntervalSince1970 * 1000)
        let lists = stations.map { s in
            (s, WelcomeShows.upcoming(radio.lineups[s.url] ?? [], nowMs: now, most: 5, title: \.title, endMs: \.end_ms))
        }.filter { !$0.1.isEmpty }
        return VStack(spacing: 16) {
            heading("Follow a Few Shows", "Get a notification when a show you follow is on.")
                .padding(.top, 24)
            if alerts.denied {
                Text("Notifications are off for Peach Music. Turn them on in Settings.").font(.footnote).foregroundStyle(.secondary)
            }
            if stations.isEmpty {
                Spacer()
                Text("None of these stations list their shows yet. You can follow shows later from Radio.")
                    .foregroundStyle(.secondary).multilineTextAlignment(.center)
                Spacer()
            } else if lists.isEmpty {
                Spacer()
                ProgressView()
                Text("Reading the schedules…").foregroundStyle(.secondary)
                Spacer()
            } else {
                List {
                    ForEach(lists, id: \.0.url) { station, upcoming in
                        Section {
                            ForEach(upcoming, id: \.start_ms) { show in
                                HStack {
                                    VStack(alignment: .leading, spacing: 2) {
                                        Text(verbatim: RadioFormat.title(show)).font(.body.weight(.semibold)).lineLimit(1)
                                        Text(verbatim: show.isOn(at: now) ? String(localized: "On now") : RadioFormat.day(show.start_ms))
                                            .font(.subheadline).foregroundStyle(.secondary)
                                    }
                                    Spacer()
                                    FollowButton(show: show, station: station)
                                }
                                .listRowBackground(Color.primary.opacity(0.05))
                            }
                        } header: {
                            Text(verbatim: station.name)
                        }
                    }
                }
                .listStyle(.insetGrouped)
                .scrollContentBackground(.hidden)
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

    private var done: some View {
        VStack(spacing: 24) {
            Spacer()
            PeachMark(since: opened, moving: !reduceMotion).frame(width: 120, height: 120)
            heading("You're All Set", "Here's what's ready.")
            VStack(alignment: .leading, spacing: 12) {
                if client.isSignedIn {
                    ticked(Text("Signed in to YouTube Music"), true)
                } else {
                    ticked(Text("Not signed in: sign in any time from Settings"), false)
                }
                if !radio.picks.isEmpty {
                    ticked(Text("^[\(radio.picks.count) station](inflect: true) picked"), true)
                }
                if !alerts.follows.isEmpty {
                    ticked(Text("Following ^[\(alerts.follows.count) show](inflect: true)"), true)
                }
            }
            Spacer()
        }
    }
}

/// A station's tile to pick: its logo and name, ringed and ticked once picked.
private struct PickTile: View {
    let station: RadioStation
    let picked: Bool
    let toggle: () -> Void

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
                                Image(systemName: "checkmark.circle.fill")
                                    .font(.title3)
                                    .symbolRenderingMode(.palette)
                                    .foregroundStyle(.white, Color.peach)
                                    .padding(6)
                                    .transition(.scale.combined(with: .opacity))
                            }
                        }
                }
                .aspectRatio(1, contentMode: .fit)
                Text(verbatim: station.name).font(.caption.weight(.semibold)).lineLimit(1)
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
