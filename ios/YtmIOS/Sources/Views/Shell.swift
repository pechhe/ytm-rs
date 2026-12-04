import SwiftUI

/// The app's areas, in tab order. Search comes last, as the system's search tab.
enum Area: String, CaseIterable, Identifiable, Hashable {
    case radio, library, smart, search

    var id: Self { self }

    var title: LocalizedStringResource {
        switch self {
        case .radio: "Radio"
        case .library: "Library"
        case .smart: "Smart Playlists"
        case .search: "Search"
        }
    }

    /// The tab bar's shorter name.
    var tabTitle: LocalizedStringResource {
        self == .smart ? "Smart" : title
    }

    var symbol: String {
        switch self {
        case .radio: "dot.radiowaves.left.and.right"
        case .library: "music.note.list"
        case .smart: "sparkles"
        case .search: "magnifyingglass"
        }
    }

    static var browsable: [Area] { allCases.filter { $0 != .search } }
}

/// The shell layouts, picked with `-YtmShell bar|tabs|card` or in Settings > Layout, in
/// every build.
enum ShellStyle: String, CaseIterable, Identifiable {
    /// One row along the bottom, as Apple Music's minimized tab bar: the areas' menu, the
    /// player and Search.
    case bar
    /// Tabs along the bottom, the player as the tab bar's accessory.
    case apple = "tabs"
    /// Tabs along the bottom, the player a glass card above them that shrinks as a list scrolls.
    case card

    var id: Self { self }
    static let key = "YtmShell"

    /// The layout a stored preference picks. The bar replaced the earlier default ("a") and
    /// the player bar ("b"), so those, and anything unknown, are the bar.
    init(stored: String) {
        self = stored == "c" ? .card : ShellStyle(rawValue: stored) ?? .bar
    }

    var name: LocalizedStringResource {
        switch self {
        case .bar: "Areas, player and Search in one row"
        case .apple: "Tab bar with player accessory"
        case .card: "Tab bar with player card"
        }
    }
}

extension EnvironmentValues {
    /// Only the shell that honors the layout preference opts in.
    @Entry var supportsShellStyles = false
    /// Told whether an area's list is scrolled away from its top (layout C).
    @Entry var reportScrolled: ((Bool) -> Void)?
    /// The height of the bar or card drawn over an area. A bar outside the area's
    /// NavigationStack doesn't reach its lists' safe area, so they make room for it
    /// themselves, or their last rows and footers end up under it.
    @Entry var playerClearance: CGFloat = 0
}

extension View {
    /// On an area's list: room for the bar over it, and scroll reports.
    func areaList() -> some View { modifier(AreaScrollReport()) }
}

/// An area's list: room at the end for the player over it, a hard edge under the bottom
/// bars, so the player stays legible over busy rows (the default soft edge leaves rows'
/// text showing through the player's glass), and scroll reports for the card layout.
private struct AreaScrollReport: ViewModifier {
    @Environment(\.reportScrolled) private var report
    @Environment(\.playerClearance) private var clearance

    func body(content: Content) -> some View {
        let cleared = content.safeAreaPadding(.bottom, clearance)
        if #available(iOS 26.0, *) {
            reporting(cleared.scrollEdgeEffectStyle(.hard, for: .bottom))
        } else {
            reporting(cleared)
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
    @EnvironmentObject private var alerts: RadioAlerts
    @AppStorage(ShellStyle.key) private var styleKey = ShellStyle.bar.rawValue
    @State private var area: Area = .radio
    @State private var query = ""
    @State private var focusSearch = false
    @State private var showNowPlaying = false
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
            .nowPlaying(isPresented: $showNowPlaying, from: playerSpace)
            // A preference from before the bar is kept as the layout it now means.
            .onAppear {
                let style = ShellStyle(stored: styleKey)
                if style.rawValue != styleKey { styleKey = style.rawValue }
            }
            #if DEBUG
            .onAppear {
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
        switch ShellStyle(stored: styleKey) {
        case .bar: BarShell(area: $area, query: $query, focusSearch: $focusSearch, space: playerSpace) { showNowPlaying = true }
        case .apple: AppleShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        case .card: CardShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        }
    }
}

/// What each area shows. Radio opens on On air each time it's picked.
struct AreaContent: View {
    let area: Area
    var isSelected = true
    @Binding var query: String
    /// Set to put the cursor in Search's field; Search clears it once it has.
    var focusSearch: Binding<Bool> = .constant(false)

    var body: some View {
        switch area {
        case .radio: RadioView(isActive: isSelected)
        case .library: LibraryView()
        case .smart: SmartPlaylistsView()
        case .search: SearchView(query: $query, focus: focusSearch)
        }
    }
}

// MARK: - The bar: areas, player and Search in one row

/// Apple Music's minimized tab bar, always: the current area's button, whose menu picks
/// another, the player between, and Search. The areas are tabs whose bar is hidden, so each
/// keeps its place while another shows.
@available(iOS 26.1, *)
private struct BarShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Binding var area: Area
    @Binding var query: String
    @Binding var focusSearch: Bool
    let space: Namespace.ID
    let open: () -> Void
    /// The area the menu's button shows while Search is open: the one Search was opened from.
    @State private var browsed: Area = .radio
    @State private var barHeight: CGFloat = 0

    var body: some View {
        TabView(selection: $area) {
            ForEach(Area.allCases) { tab in
                Tab(String(localized: tab.tabTitle), systemImage: tab.symbol, value: tab) {
                    AreaContent(area: tab, isSelected: area == tab, query: $query, focusSearch: $focusSearch)
                        .toolbarVisibility(.hidden, for: .tabBar)
                }
            }
        }
        .environment(\.playerClearance, barHeight)
        .safeAreaBar(edge: .bottom) {
            BottomBar(area: area, browsed: browsed, playing: Playing.current(player, radio, handoff), space: space,
                      select: { area = $0 }, search: {
                          area = .search
                          focusSearch = true
                      }, open: open)
                .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { barHeight = $0 }
        }
        // The keyboard covers the bar, as it does a tab bar, rather than lifting it over
        // what's being searched for.
        .ignoresSafeArea(.keyboard, edges: .bottom)
        .onChange(of: area, initial: true) { _, now in
            if now != .search { browsed = now }
        }
    }
}

// MARK: - A: tab bar with the player as its accessory

@available(iOS 26.1, *)
private struct AppleShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Binding var area: Area
    @Binding var query: String
    let space: Namespace.ID
    let open: () -> Void

    var body: some View {
        TabView(selection: $area) {
            ForEach(Area.browsable) { tab in
                Tab(String(localized: tab.tabTitle), systemImage: tab.symbol, value: tab) {
                    AreaContent(area: tab, isSelected: area == tab, query: $query)
                }
            }
            Tab(value: Area.search, role: .search) {
                AreaContent(area: .search, query: $query)
            }
        }
        .tabBarMinimizeBehavior(.onScrollDown)
        .tabViewBottomAccessory(isEnabled: Playing.current(player, radio, handoff) != nil) {
            if let playing = Playing.current(player, radio, handoff) {
                MiniPlayer(playing: playing, layout: .accessory)
                    .contentShape(Rectangle())
                    .onTapGesture(perform: open)
                    .matchedTransitionSource(id: NowPlayingTransition.id, in: space)
            }
        }
    }
}

// MARK: - C: tab bar with a player card that shrinks to a pill as a list scrolls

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
                Tab(String(localized: tab.tabTitle), systemImage: tab.symbol, value: tab) {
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
                    PlayerCard(playing: playing, expanded: !scrolled, open: open)
                        .matchedTransitionSource(id: NowPlayingTransition.id, in: space)
                        .padding(.horizontal, 16)
                        .padding(.bottom, 6)
                        .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { cardHeight = $0 }
                }
            }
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
                            MiniPlayer(playing: playing, layout: .floating)
                                .contentShape(Rectangle())
                                .onTapGesture(perform: open)
                                .nowPlayingSource(in: space)
                                .padding(.horizontal, 12)
                                .padding(.bottom, 6)
                        }
                    }
                    .tabItem { Label(String(localized: tab.tabTitle), systemImage: tab.symbol) }
                    .tag(tab)
            }
        }
    }
}
