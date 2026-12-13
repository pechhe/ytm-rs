import SwiftUI

/// The app's areas, in tab order. Search comes last, as the system's search tab.
enum Area: String, CaseIterable, Identifiable, Hashable {
    case home, radio, library, search

    var id: Self { self }

    var title: LocalizedStringResource {
        switch self {
        case .home: "Home"
        case .radio: "Radio"
        case .library: "Library"
        case .search: "Search"
        }
    }

    var symbol: String {
        switch self {
        case .home: "house.fill"
        case .radio: "dot.radiowaves.left.and.right"
        case .library: "music.note.list"
        case .search: "magnifyingglass"
        }
    }

    static var browsable: [Area] { allCases.filter { $0 != .search } }
}

extension EnvironmentValues {
    /// Only the shell that honors the layout preference opts in.
    @Entry var supportsShellStyles = false
    /// Told whether an area's list is scrolled away from its top (the card layout).
    @Entry var reportScrolled: ((Bool) -> Void)?
    /// The height of what's drawn over an area's bottom above its safe area: the card, or
    /// the compact bar. Drawn outside the area's NavigationStack, it doesn't reach its
    /// lists' safe area, so they make room for it themselves, or their last rows and
    /// footers end up under it.
    @Entry var playerClearance: CGFloat = 0
}

extension View {
    /// On an area's list: room for what's over it, and scroll reports.
    func areaList() -> some View { modifier(AreaScrollReport()) }
}

/// An area's list: room at the end for what's over it, with the system's soft edge under
/// that (no band behind the glass), and scroll reports for the card layout.
private struct AreaScrollReport: ViewModifier {
    @Environment(\.reportScrolled) private var report
    @Environment(\.playerClearance) private var clearance

    func body(content: Content) -> some View {
        if #available(iOS 26.0, *) {
            // A clear bar as tall as what's over the list: room at the end, and the system's
            // soft edge under it.
            reporting(content.safeAreaBar(edge: .bottom) {
                if clearance > 0 { Color.clear.frame(height: clearance) }
            })
        } else {
            reporting(content.safeAreaPadding(.bottom, clearance))
        }
    }

    @ViewBuilder private func reporting(_ content: some View) -> some View {
        if #available(iOS 18.0, *), let report {
            content.onScrollGeometryChange(for: Bool.self) { geo in
                geo.contentOffset.y + geo.contentInsets.top > 24
            } action: { _, scrolled in
                report(scrolled)
            }
        } else {
            content
        }
    }
}

/// The app's root: the areas, the player, and Now Playing coming out of it.
struct RootView: View {
    @EnvironmentObject private var client: YTMClient
    #if DEBUG
    @EnvironmentObject private var store: YtmCoreStore
    #endif
    @EnvironmentObject private var alerts: RadioAlerts
    @AppStorage(ShellStyle.key) private var storedStyle: String?
    @State private var area: Area = .home
    @State private var query = ""
    @State private var showNowPlaying = false
    @State private var artistRoute: ArtistRoute?
    @Namespace private var playerSpace

    var body: some View {
        shell
            // A song heard on the radio that isn't in the library is looked for in Search.
            .environment(\.searchFor) { found in
                query = found
                area = .search
                Task { await client.search(query: found) }
            }
            .tint(.pink)
            // A followed show's notification, tapped: Radio, on its station.
            .onChange(of: alerts.opened) { area = .radio }
            .songNotices()
            .artistPages($artistRoute)
            .nowPlaying(isPresented: $showNowPlaying, from: playerSpace)
            .background { NowPlayingPrefetch() }
            // An older preference is kept as the layout it now means.
            .onAppear {
                if let storedStyle, ShellStyle(stored: storedStyle).rawValue != storedStyle {
                    self.storedStyle = ShellStyle(stored: storedStyle).rawValue
                }
            }
            #if DEBUG
            .onAppear {
                if let demo = Demo.artist(in: store) { artistRoute = demo }
                if let demo = Demo.area { area = demo }
                if Demo.area == .search { query = Demo.searchQuery }
                if Demo.opensNowPlaying { showNowPlaying = true }
            }
            #endif
    }

    @ViewBuilder private var shell: some View {
        if #available(iOS 26.1, *) {
            modernShell.environment(\.supportsShellStyles, true)
        } else {
            ClassicShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        }
    }

    @available(iOS 26.1, *)
    @ViewBuilder private var modernShell: some View {
        switch ShellStyle(stored: storedStyle) {
        case .tabs: CompactShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        case .card: CardShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        }
    }
}

/// Fetches Now Playing's cover and its backdrop colour while a song is in the player, so
/// Now Playing opens out of the player with both from its first frame. Apart from the
/// shell, so the player's ticks redraw nothing else.
private struct NowPlayingPrefetch: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var handoff: HandoffModel

    var body: some View {
        let art = handoff.remoteIsThePlayer ? handoff.remote?.track?.artwork_url : player.currentTrack?.art_url
        let upcoming = handoff.remoteIsThePlayer ? nil : player.upcomingTrack?.art_url
        Color.clear
            .task(id: art) { await ArtworkLoader.shared.prepareNowPlaying(art) }
            .task(id: upcoming, priority: .utility) {
                guard let upcoming, upcoming != art else { return }
                await ArtworkLoader.shared.prepareNowPlaying(upcoming)
            }
    }
}

/// What each area shows. Radio opens on On air each time it's picked.
struct AreaContent: View {
    let area: Area
    var isSelected = true
    @Binding var query: String

    var body: some View {
        switch area {
        case .home: HomeView()
        case .radio: RadioView(isActive: isSelected)
        case .library: LibraryView()
        case .search: SearchView(query: $query)
        }
    }
}

// MARK: - Compact: the tabs' button, the player and Search in one row

/// While something plays, the tabs as one circle, the player beside it and Search in a
/// circle at the other end: the system's tab bar minimized, held that way. Its tab bar
/// can't be kept minimized, so it's hidden and this bar drawn in its place. A tap on the
/// tabs' circle opens it in place into Home, Radio and Library; picking one,
/// scrolling or a few seconds left alone close it again. With nothing playing, the tabs
/// stay open beside Search, as the system's tab bar.
@available(iOS 26.1, *)
private struct CompactShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Environment(\.accessibilityVoiceOverEnabled) private var voiceOver
    @Binding var area: Area
    @Binding var query: String
    let space: Namespace.ID
    let open: () -> Void
    @State private var choosing = false
    /// The area the tabs' circle shows: the one open, or in Search the one before it.
    @State private var browsed: Area = .home
    /// The bottom's safe area: the home indicator's margin, or the keyboard.
    @State private var screenInset: CGFloat = 0

    var body: some View {
        let playing = Playing.current(player, radio, handoff)
        TabView(selection: $area) {
            ForEach(Area.allCases) { tab in
                Tab(String(localized: tab.title), systemImage: tab.symbol, value: tab) {
                    AreaContent(area: tab, isSelected: area == tab, query: $query)
                        .toolbarVisibility(.hidden, for: .tabBar)
                }
            }
        }
        // A bar outside a NavigationStack doesn't reach its lists' safe area, so they make
        // room for it themselves (`areaList`).
        .environment(\.playerClearance, max(0, BarMetrics.clearance - screenInset))
        .onGeometryChange(for: CGFloat.self) { $0.safeAreaInsets.bottom } action: { screenInset = $0 }
        // Scrolling, or any drag, closes the tabs.
        .simultaneousGesture(DragGesture(minimumDistance: 10).onChanged { _ in close() },
                             including: choosing ? .all : .subviews)
        // Just over the bar, where its tabs open to.
        .queueConfirmations(clearance: max(0, BarMetrics.clearance - screenInset), margin: BarMetrics.edge)
        // As far from the screen's bottom as from its sides, behind the keyboard.
        .overlay(alignment: .bottom) {
            CompactBar(playing: playing, area: $area, browsed: browsed,
                       choosing: $choosing, space: space, open: open)
                .padding(.bottom, BarMetrics.edge)
                .ignoresSafeArea(edges: .bottom)
                // Something starting or stopping folds the tabs into their circle beside
                // the player, or opens them out.
                .animation(.bouncy(duration: 0.35), value: playing == nil)
        }
        // The tabs are closed, under the player, whenever playing starts or stops.
        .onChange(of: playing == nil) { close() }
        .onAppear { if area != .search { browsed = area } }
        .onChange(of: area) { _, now in if now != .search { browsed = now } }
        // Left alone, the tabs close; not while VoiceOver reads them.
        .task(id: choosing) {
            guard choosing, !voiceOver, (try? await Task.sleep(for: idle)) != nil else { return }
            close()
        }
    }

    /// How long the tabs stay open left alone. UI tests that read them at length make it
    /// longer with `-YtmBarIdle <seconds>`, in Debug builds.
    private var idle: Duration {
        #if DEBUG
        let seconds = UserDefaults.standard.double(forKey: "YtmBarIdle")
        if seconds > 0 { return .seconds(seconds) }
        #endif
        return .seconds(4)
    }

    private func close() {
        if choosing { withAnimation(.bouncy(duration: 0.35)) { choosing = false } }
    }
}

/// The row along the bottom: the tabs' circle and the player while something plays (or,
/// opened from the circle, the tabs), the tabs with nothing playing, and Search.
@available(iOS 26.0, *)
private struct CompactBar: View {
    let playing: Playing?
    @Binding var area: Area
    let browsed: Area
    @Binding var choosing: Bool
    let space: Namespace.ID
    let open: () -> Void
    @Namespace private var glass

    var body: some View {
        GlassEffectContainer(spacing: BarMetrics.spacing) {
            HStack(spacing: BarMetrics.spacing) {
                if let playing, !choosing {
                    tabsButton
                    // Inside its glass: marked after it, the container draws the glass and
                    // Now Playing finds no player to come out of.
                    BarPlayer(playing: playing, open: open)
                        .nowPlayingSource(in: space, corner: BarMetrics.height / 2)
                        .glassEffect(.regular.interactive(), in: .capsule)
                        .glassEffectID("player", in: glass)
                } else {
                    tabs
                }
                circle(Area.search.symbol, selected: area == .search) {
                    change { choosing = false; area = .search }
                }
                .glassEffectID("search", in: glass)
                .accessibilityLabel(Text(Area.search.title))
                .accessibilityAddTraits(area == .search ? .isSelected : [])
            }
        }
        // The circles' height: the taller tabs stand out above and below them on the same
        // middle line, as the system's tab bar, so Search doesn't move as they open or close
        // and they reach no higher than the lists' clearance.
        .frame(height: BarMetrics.height)
        .padding(.horizontal, BarMetrics.edge)
    }

    /// The area open (in Search, the one before it), as a circle that opens the tabs.
    private var tabsButton: some View {
        circle(browsed.symbol, selected: area != .search) {
            change { choosing = true }
        }
        .glassEffectID("tabs", in: glass)
        .accessibilityLabel(Text(browsed.title))
        .accessibilityHint("Shows the tabs")
        .accessibilityIdentifier("Tabs")
    }

    /// Home, Radio and Library, the one open marked, as the system's tab bar
    /// shows them: its fixed sizes at any text size, and held, shown larger.
    private var tabs: some View {
        HStack(spacing: 0) {
            ForEach(Area.browsable) { tab in
                Button {
                    change { area = tab; choosing = false }
                } label: {
                    VStack(spacing: 2) {
                        Image(systemName: tab.symbol)
                            .font(.system(size: 19, weight: .medium))
                            .frame(height: 24)
                        Text(tab.title)
                            .font(.system(size: 10, weight: .semibold))
                            .lineLimit(1)
                    }
                    .foregroundStyle(tab == area ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .background {
                        if tab == area { Capsule().fill(.fill.tertiary) }
                    }
                    .contentShape(.capsule)
                }
                .buttonStyle(.plain)
                .accessibilityAddTraits(tab == area ? .isSelected : [])
                .accessibilityShowsLargeContentViewer()
            }
        }
        .padding(4)
        .frame(maxWidth: .infinity)
        .frame(height: BarMetrics.chooserHeight)
        .glassEffect(.regular.interactive(), in: .capsule)
        .glassEffectID("tabs", in: glass)
        .accessibilityElement(children: .contain)
        .accessibilityIdentifier("Tab choices")
    }

    /// A glass circle with a symbol, tinted while what it opens is showing.
    private func circle(_ symbol: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Image(systemName: symbol)
                .font(.system(size: 20, weight: .medium))
                .foregroundStyle(selected ? AnyShapeStyle(.tint) : AnyShapeStyle(.primary))
                .frame(width: BarMetrics.height, height: BarMetrics.height)
                .contentShape(.circle)
        }
        .buttonStyle(.plain)
        .glassEffect(.regular.interactive(), in: .circle)
        .accessibilityShowsLargeContentViewer()
    }

    private func change(_ body: () -> Void) {
        withAnimation(.bouncy(duration: 0.35), body)
    }
}

// MARK: - Card: tab bar with a player card that shrinks to a pill as a list scrolls

@available(iOS 26.1, *)
private struct CardShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Binding var area: Area
    @Binding var query: String
    let space: Namespace.ID
    let open: () -> Void
    @State private var scrolled = false
    @State private var cardHeight: CGFloat = 0

    var body: some View {
        TabView(selection: $area) {
            ForEach(Area.browsable) { tab in
                Tab(String(localized: tab.title), systemImage: tab.symbol, value: tab) {
                    withCard(AreaContent(area: tab, isSelected: area == tab, query: $query))
                }
            }
            Tab(value: Area.search, role: .search) {
                withCard(AreaContent(area: .search, query: $query))
            }
        }
        .tabBarMinimizeBehavior(.onScrollDown)
        .environment(\.reportScrolled) { now in
            if now != scrolled { withAnimation(.smooth(duration: 0.35)) { scrolled = now } }
        }
        .onChange(of: area) { _, _ in withAnimation(.smooth) { scrolled = false } }
    }

    private func withCard(_ content: some View) -> some View {
        let playing = Playing.current(player, radio, handoff)
        return content
            .environment(\.playerClearance, playing == nil ? 0 : cardHeight)
            .safeAreaBar(edge: .bottom) {
                if let playing {
                    PlayerCard(playing: playing, expanded: !scrolled, space: space, open: open)
                        .padding(.horizontal, 16)
                        .padding(.bottom, 6)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { cardHeight = $0 }
                }
            }
            .queueConfirmations(clearance: playing == nil ? 0 : cardHeight)
    }
}

// MARK: - Before iOS 26.1: tabs, and the player in each tab's bottom safe area

private struct ClassicShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Binding var area: Area
    @Binding var query: String
    let space: Namespace.ID
    let open: () -> Void

    var body: some View {
        TabView(selection: $area) {
            ForEach(Area.allCases) { tab in
                AreaContent(area: tab, isSelected: area == tab, query: $query)
                    .safeAreaInset(edge: .bottom, spacing: 0) {
                        if let playing = Playing.current(player, radio, handoff) {
                            MiniPlayer(playing: playing)
                                .contentShape(Rectangle())
                                .onTapGesture(perform: open)
                                .nowPlayingSource(in: space, corner: MiniPlayer.height / 2)
                                .padding(.horizontal, 12)
                                .padding(.bottom, 6)
                        }
                    }
                    .queueConfirmations(clearance: Playing.current(player, radio, handoff) == nil ? 0 : MiniPlayer.height + 6,
                                        margin: 12)
                    .tabItem { Label(String(localized: tab.title), systemImage: tab.symbol) }
                    .tag(tab)
            }
        }
    }
}
