import SwiftUI

// MARK: - YouTube Music Song Comments Model & Loader

struct SongCommentDTO: Identifiable, Hashable {
    let id: String
    let author: String
    let avatarURL: String?
    let published: String
    let text: String
    let likes: String
    let replyCount: String?
}

struct SongCommentsPage {
    let totalLabel: String?
    let comments: [SongCommentDTO]
    let topToken: String?
    let newestToken: String?
    let nextToken: String?
}

extension YTMClient {
    /// Fetch YouTube Music comments for `videoId` (or a sort/continuation token).
    func fetchComments(videoId: String, continuation: String? = nil) async -> SongCommentsPage? {
        do {
            let payload: [String: Any]
            if let continuation {
                payload = try await api.call("next", ["continuation": continuation])
            } else {
                let watch = try await api.call("next", ["videoId": videoId])
                guard let token = Self.extractCommentsToken(from: watch) else { return nil }
                payload = try await api.call("next", ["continuation": token])
            }
            return Self.parseCommentsPage(payload)
        } catch {
            return nil
        }
    }

    private static func extractCommentsToken(from watch: [String: Any]) -> String? {
        let tabs = (((watch["contents"] as? [String: Any])?["singleColumnMusicWatchNextResultsRenderer"] as? [String: Any])?["tabbedRenderer"] as? [String: Any])?["watchNextTabbedResultsRenderer"] as? [String: Any]
        guard let list = tabs?["tabs"] as? [[String: Any]] else { return nil }
        for tab in list {
            guard let tr = tab["tabRenderer"] as? [String: Any],
                  let content = tr["content"] as? [String: Any],
                  let sl = content["sectionListRenderer"] as? [String: Any],
                  let sections = sl["contents"] as? [[String: Any]]
            else { continue }
            for sec in sections {
                if let ir = sec["itemSectionRenderer"] as? [String: Any],
                   let items = ir["contents"] as? [[String: Any]] {
                    for it in items {
                        if let cont = (((it["continuationItemRenderer"] as? [String: Any])?["continuationEndpoint"] as? [String: Any])?["continuationCommand"] as? [String: Any])?["token"] as? String {
                            return cont
                        }
                    }
                }
                if let cont = (((sec["continuationItemRenderer"] as? [String: Any])?["continuationEndpoint"] as? [String: Any])?["continuationCommand"] as? [String: Any])?["token"] as? String {
                    return cont
                }
            }
        }
        // Fallback: scan engagementPanels for comments continuation
        if let panels = watch["engagementPanels"] as? [[String: Any]] {
            for p in panels {
                if let ep = p["engagementPanelSectionListRenderer"] as? [String: Any],
                   let id = ep["panelIdentifier"] as? String,
                   id.localizedCaseInsensitiveContains("comment"),
                   let sl = (ep["content"] as? [String: Any])?["sectionListRenderer"] as? [String: Any],
                   let secs = sl["contents"] as? [[String: Any]] {
                    for sec in secs {
                        if let ir = sec["itemSectionRenderer"] as? [String: Any],
                           let items = ir["contents"] as? [[String: Any]] {
                            for it in items {
                                if let cont = (((it["continuationItemRenderer"] as? [String: Any])?["continuationEndpoint"] as? [String: Any])?["continuationCommand"] as? [String: Any])?["token"] as? String {
                                    return cont
                                }
                            }
                        }
                    }
                }
            }
        }
        return nil
    }

    private static func parseCommentsPage(_ root: [String: Any]) -> SongCommentsPage {
        var totalLabel: String?
        var topToken: String?
        var newestToken: String?
        var nextToken: String?

        // 1. Modern YouTube InnerTube comments come in `frameworkUpdates.entityBatchUpdate.mutations` as `commentEntityPayload`.
        var entityPayloads: [String: [String: Any]] = [:]
        if let mutations = ((root["frameworkUpdates"] as? [String: Any])?["entityBatchUpdate"] as? [String: Any])?["mutations"] as? [[String: Any]] {
            for m in mutations {
                if let key = m["entityKey"] as? String,
                   let payload = (m["payload"] as? [String: Any])?["commentEntityPayload"] as? [String: Any] {
                    entityPayloads[key] = payload
                }
            }
        }

        var comments: [SongCommentDTO] = []
        var seen = Set<String>()

        func appendFromItem(_ item: [String: Any]) {
            if let cont = (((item["continuationItemRenderer"] as? [String: Any])?["continuationEndpoint"] as? [String: Any])?["continuationCommand"] as? [String: Any])?["token"] as? String {
                nextToken = cont
                return
            }
            if let header = item["commentsHeaderRenderer"] as? [String: Any] {
                totalLabel = extractRunsText(header["countText"]) ?? extractRunsText(header["commentsCount"])
                if let sortItems = (((header["sortMenu"] as? [String: Any])?["sortFilterSubMenuRenderer"] as? [String: Any])?["subMenuItems"] as? [[String: Any]]) {
                    for (idx, s) in sortItems.enumerated() {
                        let tok = ((s["serviceEndpoint"] as? [String: Any])?["continuationCommand"] as? [String: Any])?["token"] as? String
                        if idx == 0 { topToken = tok }
                        if idx == 1 { newestToken = tok }
                    }
                }
                return
            }
            if let thread = item["commentThreadRenderer"] as? [String: Any] {
                if let cvm = thread["commentViewModel"] as? [String: Any],
                   let vm = cvm["commentViewModel"] as? [String: Any],
                   let key = vm["commentKey"] as? String,
                   let payload = entityPayloads[key] {
                    let props = payload["properties"] as? [String: Any]
                    let authorObj = payload["author"] as? [String: Any]
                    let toolbar = payload["toolbar"] as? [String: Any]
                    let cid = (props?["commentId"] as? String) ?? key
                    let text = ((props?["content"] as? [String: Any])?["content"] as? String) ?? ""
                    let author = (authorObj?["displayName"] as? String) ?? "Listener"
                    let avatar = authorObj?["avatarThumbnailUrl"] as? String
                    let published = (props?["publishedTime"] as? String) ?? ""
                    let likes = (toolbar?["likeCountNotliked"] as? String) ?? (toolbar?["likeCountA11y"] as? String) ?? ""
                    let replies = (toolbar?["replyCount"] as? String).flatMap { $0.isEmpty ? nil : $0 }
                    if !text.isEmpty, seen.insert(cid).inserted {
                        comments.append(SongCommentDTO(id: cid, author: author, avatarURL: avatar, published: published, text: text, likes: likes, replyCount: replies))
                    }
                    return
                }
                if let cr = (thread["comment"] as? [String: Any])?["commentRenderer"] as? [String: Any] {
                    let cid = (cr["commentId"] as? String) ?? UUID().uuidString
                    let text = extractRunsText(cr["contentText"]) ?? ""
                    let author = extractRunsText(cr["authorText"]) ?? "Listener"
                    let avatar = (((cr["authorThumbnail"] as? [String: Any])?["thumbnails"] as? [[String: Any]])?.last)?["url"] as? String
                    let published = extractRunsText(cr["publishedTimeText"]) ?? ""
                    let likes = extractRunsText(cr["voteCount"]) ?? ""
                    let replies: String? = (cr["replyCount"] as? Int).flatMap { $0 > 0 ? "\($0)" : nil }
                    if !text.isEmpty, seen.insert(cid).inserted {
                        comments.append(SongCommentDTO(id: cid, author: author, avatarURL: avatar, published: published, text: text, likes: likes, replyCount: replies))
                    }
                }
            }
        }

        if let endpoints = root["onResponseReceivedEndpoints"] as? [[String: Any]] {
            for ep in endpoints {
                if let reload = ep["reloadContinuationItemsCommand"] as? [String: Any],
                   let items = reload["continuationItems"] as? [[String: Any]] {
                    for it in items { appendFromItem(it) }
                }
                if let append = ep["appendContinuationItemsAction"] as? [String: Any],
                   let items = append["continuationItems"] as? [[String: Any]] {
                    for it in items { appendFromItem(it) }
                }
            }
        }

        // Fallback if entity payloads exist without thread wrappers
        if comments.isEmpty && !entityPayloads.isEmpty {
            for (key, payload) in entityPayloads {
                let props = payload["properties"] as? [String: Any]
                let authorObj = payload["author"] as? [String: Any]
                let toolbar = payload["toolbar"] as? [String: Any]
                let cid = (props?["commentId"] as? String) ?? key
                let text = ((props?["content"] as? [String: Any])?["content"] as? String) ?? ""
                guard !text.isEmpty, seen.insert(cid).inserted else { continue }
                comments.append(SongCommentDTO(
                    id: cid,
                    author: (authorObj?["displayName"] as? String) ?? "Listener",
                    avatarURL: authorObj?["avatarThumbnailUrl"] as? String,
                    published: (props?["publishedTime"] as? String) ?? "",
                    text: text,
                    likes: (toolbar?["likeCountNotliked"] as? String) ?? "",
                    replyCount: (toolbar?["replyCount"] as? String).flatMap { $0.isEmpty ? nil : $0 }
                ))
            }
        }

        return SongCommentsPage(
            totalLabel: totalLabel,
            comments: comments,
            topToken: topToken,
            newestToken: newestToken,
            nextToken: nextToken
        )
    }

    private static func extractRunsText(_ value: Any?) -> String? {
        guard let dict = value as? [String: Any] else { return nil }
        if let simple = dict["simpleText"] as? String { return simple }
        if let runs = dict["runs"] as? [[String: Any]] {
            let joined = runs.compactMap { $0["text"] as? String }.joined()
            return joined.isEmpty ? nil : joined
        }
        return nil
    }
}

// MARK: - Comments Sheet (iOS Now Playing)

struct CommentsSheet: View {
    @EnvironmentObject private var client: YTMClient
    @Environment(\.dismiss) private var dismiss
    let videoId: String
    let songTitle: String

    @State private var comments: [SongCommentDTO] = []
    @State private var totalLabel: String?
    @State private var topToken: String?
    @State private var newestToken: String?
    @State private var nextToken: String?
    @State private var sortNewest = false
    @State private var loading = true
    @State private var loadingMore = false

    var body: some View {
        NavigationStack {
            Group {
                if loading && comments.isEmpty {
                    ProgressView("Loading comments…")
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                } else if comments.isEmpty {
                    ContentUnavailableView(
                        "No Comments",
                        systemImage: "bubble.left.and.bubble.right",
                        description: Text("YouTube Music has no comments for this track.")
                    )
                } else {
                    List {
                        if topToken != nil || newestToken != nil {
                            HStack(spacing: 8) {
                                sortChip("Top", selected: !sortNewest) {
                                    guard sortNewest, let tok = topToken else { return }
                                    sortNewest = false
                                    Task { await load(continuation: tok, replace: true) }
                                }
                                sortChip("Newest", selected: sortNewest) {
                                    guard !sortNewest, let tok = newestToken else { return }
                                    sortNewest = true
                                    Task { await load(continuation: tok, replace: true) }
                                }
                                Spacer()
                            }
                            .listRowSeparator(.hidden)
                        }

                        ForEach(comments) { c in
                            HStack(alignment: .top, spacing: 12) {
                                ArtworkView(url: c.avatarURL, placeholder: "person.crop.circle.fill", size: 34, corner: 17)
                                VStack(alignment: .leading, spacing: 4) {
                                    HStack(spacing: 6) {
                                        Text(c.author).font(.caption.weight(.semibold)).lineLimit(1)
                                        if !c.published.isEmpty {
                                            Text(c.published).font(.caption2).foregroundStyle(.secondary)
                                        }
                                    }
                                    Text(c.text)
                                        .font(.subheadline)
                                        .fixedSize(horizontal: false, vertical: true)
                                    HStack(spacing: 14) {
                                        if !c.likes.isEmpty {
                                            Label(c.likes, systemImage: "hand.thumbsup")
                                                .font(.caption2)
                                                .foregroundStyle(.secondary)
                                        }
                                        if let r = c.replyCount {
                                            Label("\(r) replies", systemImage: "bubble.right")
                                                .font(.caption2)
                                                .foregroundStyle(.secondary)
                                        }
                                    }
                                    .padding(.top, 2)
                                }
                            }
                            .padding(.vertical, 4)
                        }

                        if let next = nextToken {
                            HStack {
                                Spacer()
                                if loadingMore {
                                    ProgressView()
                                } else {
                                    Button("Load more comments") {
                                        Task { await load(continuation: next, replace: false) }
                                    }
                                    .font(.subheadline.weight(.medium))
                                }
                                Spacer()
                            }
                            .listRowSeparator(.hidden)
                        }
                    }
                    .listStyle(.plain)
                }
            }
            .navigationTitle(totalLabel.map { "\($0) Comments" } ?? "Comments")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarTrailing) {
                    Button("Done") { dismiss() }
                }
            }
        }
        .task(id: videoId) {
            await load(continuation: nil, replace: true)
        }
    }

    @ViewBuilder
    private func sortChip(_ title: String, selected: Bool, action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.caption.weight(.semibold))
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(selected ? Color.accentColor : Color.secondary.opacity(0.16), in: Capsule())
                .foregroundStyle(selected ? .white : .primary)
        }
        .buttonStyle(.plain)
    }

    private func load(continuation: String?, replace: Bool) async {
        if replace { loading = true } else { loadingMore = true }
        defer { loading = false; loadingMore = false }
        guard let page = await client.fetchComments(videoId: videoId, continuation: continuation) else { return }
        if replace {
            comments = page.comments
        } else {
            var seen = Set(comments.map(\.id))
            comments.append(contentsOf: page.comments.filter { seen.insert($0.id).inserted })
        }
        if let total = page.totalLabel { totalLabel = total }
        if let top = page.topToken { topToken = top }
        if let newest = page.newestToken { newestToken = newest }
        nextToken = page.nextToken
    }
}
