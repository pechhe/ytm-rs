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

/// The three shell layouts to compare, picked with `-YtmShell a|b|c` or in Settings > Layout
/// (preview), in every build.
enum ShellStyle: String, CaseIterable, Identifiable {
    /// Tabs along the bottom, the player as the tab bar's accessory.
    case apple = "a"
    /// The player is the whole bottom bar; the areas are the title's menu.
    case pill = "b"
    /// Tabs along the bottom, the player a glass card above them that shrinks as a list scrolls.
    case card = "c"

    var id: Self { self }
    static let key = "YtmShell"

    var name: LocalizedStringResource {
        switch self {
        case .apple: "Tab bar with player accessory"
        case .pill: "Player bar, areas in the title"
        case .card: "Tab bar with player card"
        }
    }
}

/// The title's menu of areas, where the areas aren't tabs (layout B).
struct AreaSwitch {
    let current: Area
    let select: (Area) -> Void
}

extension EnvironmentValues {
    @Entry var areaSwitch: AreaSwitch?
    /// Only the shell that honors the layout preference opts in.
    @Entry var supportsShellStyles = false
    /// Told whether an area's list is scrolled away from its top (layout C).
    @Entry var reportScrolled: ((Bool) -> Void)?
    /// The height of the player B and C draw over an area. A bar outside the area's
    /// NavigationStack doesn't reach its lists' safe area, so they make room for it
    /// themselves, or their last rows and footers end up under it.
    @Entry var playerClearance: CGFloat = 0
}

extension View {
    /// On each area's top-level list: the title's area menu, and scroll reports. A page
    /// whose title is a control of its own (Radio's switch) has the menu as a button.
    func areaRoot(titleMenu: Bool = true) -> some View { modifier(AreaRoot(titleMenu: titleMenu)) }

    /// On a pushed list: scroll reports only.
    func areaList() -> some View { modifier(AreaScrollReport()) }
}

private struct AreaRoot: ViewModifier {
    @Environment(\.areaSwitch) private var areaSwitch
    let titleMenu: Bool

    func body(content: Content) -> some View {
        if let areaSwitch, titleMenu {
            content
                .toolbarTitleMenu { picker(areaSwitch) }
                // The title's menu shows only on an inline title.
                .toolbarTitleDisplayMode(.inline)
                .areaList()
        } else if let areaSwitch {
            content
                .toolbar {
                    ToolbarItem(placement: .topBarTrailing) {
                        Menu { picker(areaSwitch) } label: { Image(systemName: "square.grid.2x2") }
                            .accessibilityLabel("Areas")
                    }
                }
                .areaList()
        } else {
            content.areaList()
        }
    }

    private func picker(_ areaSwitch: AreaSwitch) -> some View {
        Picker("Area", selection: Binding(get: { areaSwitch.current }, set: areaSwitch.select)) {
            ForEach(Area.allCases) { area in
                Label(String(localized: area.title), systemImage: area.symbol).tag(area)
            }
        }
    }
}

/// An area's list: room at the end for the player over it, a hard edge under the bottom
/// bars, so the player stays legible over busy rows (the default soft edge leaves rows
/// showing through the accessory), and scroll reports for layout C.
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
    #if DEBUG
    @EnvironmentObject private var store: YtmCoreStore
    #endif
    @EnvironmentObject private var alerts: RadioAlerts
    @AppStorage(ShellStyle.key) private var styleKey = ShellStyle.apple.rawValue
    @State private var area: Area = .radio
    @State private var query = ""
    @State private var showNowPlaying = false
    @State private var artistRoute: ArtistRoute?
    @Namespace private var playerSpace

    private var style: ShellStyle { ShellStyle(rawValue: styleKey) ?? .apple }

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
        switch style {
        case .apple: AppleShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        case .pill: PillShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
        case .card: CardShell(area: $area, query: $query, space: playerSpace) { showNowPlaying = true }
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
        case .radio: RadioView(isActive: isSelected)
        case .library: LibraryView()
        case .smart: SmartPlaylistsView()
        case .search: SearchView(query: $query)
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

// MARK: - B: the player is the bottom bar, the areas the title's menu

@available(iOS 26.1, *)
private struct PillShell: View {
    @EnvironmentObject private var player: DjAudioEngine
    @EnvironmentObject private var radio: RadioModel
    @EnvironmentObject private var handoff: HandoffModel
    @Binding var area: Area
    @Binding var query: String
    let space: Namespace.ID
    let open: () -> Void
    @State private var barHeight: CGFloat = 0

    var body: some View {
        // One area at a time: switching is a choice from the title's menu, not a tab.
        AreaContent(area: area, query: $query)
            .id(area)
            .environment(\.areaSwitch, AreaSwitch(current: area) { next in area = next })
            .environment(\.playerClearance, barHeight)
            .safeAreaBar(edge: .bottom) {
                PlayerBar(playing: Playing.current(player, radio, handoff), open: open)
                    .matchedTransitionSource(id: NowPlayingTransition.id, in: space)
                    .padding(.horizontal, 16)
                    .padding(.bottom, 2)
                    .onGeometryChange(for: CGFloat.self) { $0.size.height } action: { barHeight = $0 }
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
