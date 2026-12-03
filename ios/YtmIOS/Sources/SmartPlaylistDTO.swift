import Foundation

/// Retain keys this version of the editor doesn't understand, including those inside
/// groups, output settings, and individual rules.
public enum SmartJSON: Codable, Hashable {
    case null, bool(Bool), integer(Int64), unsigned(UInt64), number(Decimal)
    case string(String), array([SmartJSON]), object([String: SmartJSON])

    public init(from decoder: Decoder) throws {
        let c = try decoder.singleValueContainer()
        if c.decodeNil() { self = .null }
        else if let value = try? c.decode(Bool.self) { self = .bool(value) }
        else if let value = try? c.decode(Int64.self) { self = .integer(value) }
        else if let value = try? c.decode(UInt64.self) { self = .unsigned(value) }
        else if let value = try? c.decode(Decimal.self) { self = .number(value) }
        else if let value = try? c.decode(String.self) { self = .string(value) }
        else if let value = try? c.decode([SmartJSON].self) { self = .array(value) }
        else { self = .object(try c.decode([String: SmartJSON].self)) }
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.singleValueContainer()
        switch self {
        case .null: try c.encodeNil()
        case .bool(let value): try c.encode(value)
        case .integer(let value): try c.encode(value)
        case .unsigned(let value): try c.encode(value)
        case .number(let value): try c.encode(value)
        case .string(let value): try c.encode(value)
        case .array(let value): try c.encode(value)
        case .object(let value): try c.encode(value)
        }
    }

    fileprivate var string: String? { if case .string(let value) = self { value } else { nil } }
    fileprivate var bool: Bool? { if case .bool(let value) = self { value } else { nil } }
    fileprivate var integer: Int64? { if case .integer(let value) = self { value } else { nil } }
    fileprivate var object: [String: SmartJSON]? { if case .object(let value) = self { value } else { nil } }
    fileprivate var nodes: [SmartRuleNodeDTO]? { if case .array(let value) = self { value.map(SmartRuleNodeDTO.init(raw:)) } else { nil } }
}

public struct SmartRuleDTO: Hashable {
    fileprivate var fields: [String: SmartJSON]

    fileprivate init(fields: [String: SmartJSON]) { self.fields = fields }

    public init(field: String, op: String, value: String, value2: String = "") {
        fields = ["field": .string(field), "op": .string(op), "value": .string(value), "value2": .string(value2)]
    }

    public var field: String {
        get { fields["field"]?.string ?? "" }
        set { fields["field"] = .string(newValue) }
    }
    public var op: String {
        get { fields["op"]?.string ?? "" }
        set { fields["op"] = .string(newValue) }
    }
    public var value: String {
        get { fields["value"]?.string ?? "" }
        set { fields["value"] = .string(newValue) }
    }
    public var value2: String {
        get { fields["value2"]?.string ?? "" }
        set { fields["value2"] = .string(newValue) }
    }
    public var negate: Bool {
        get { fields["negate"]?.bool ?? false }
        set { fields["negate"] = .bool(newValue) }
    }
}

/// Rust's node is untagged: a rule, a recursive group, or a future shape this editor
/// must carry through unchanged. The editor only modifies the flat rules it displays.
public struct SmartRuleNodeDTO: Codable, Hashable {
    fileprivate var raw: SmartJSON
    fileprivate init(raw: SmartJSON) { self.raw = raw }
    public init(_ rule: SmartRuleDTO) { raw = .object(rule.fields) }
    public init(from decoder: Decoder) throws { raw = try SmartJSON(from: decoder) }
    public func encode(to encoder: Encoder) throws { try raw.encode(to: encoder) }

    public var rule: SmartRuleDTO? {
        get {
            guard let fields = raw.object, fields["field"]?.string != nil, fields["op"]?.string != nil,
                  fields["value"]?.string != nil else { return nil }
            return SmartRuleDTO(fields: fields)
        }
        set { if let newValue { raw = .object(newValue.fields) } }
    }
    public var group: SmartRuleGroupDTO? {
        guard let fields = raw.object, fields["match_all"]?.bool != nil, fields["rules"]?.nodes != nil else { return nil }
        return SmartRuleGroupDTO(fields: fields)
    }
}

public struct SmartRuleGroupDTO: Hashable {
    fileprivate let fields: [String: SmartJSON]
    public var match_all: Bool { fields["match_all"]?.bool ?? true }
    public var negate: Bool { fields["negate"]?.bool ?? false }
    public var rules: [SmartRuleNodeDTO] { fields["rules"]?.nodes ?? [] }
}

public struct SmartPlaylistDTO: Codable, Identifiable, Hashable {
    private var fields: [String: SmartJSON]

    public init(id: String, name: String, match_all: Bool, rules: [SmartRuleNodeDTO], sort_by: String,
                sort_desc: Bool, limit: Int?, ytm_mirror_playlist_id: String?, created_at: Int64, updated_at: Int64) {
        fields = ["id": .string(id), "name": .string(name), "match_all": .bool(match_all),
                  "rules": .array(rules.map(\.raw)), "sort_by": .string(sort_by), "sort_desc": .bool(sort_desc),
                  "limit": limit.map { .integer(Int64($0)) } ?? .null,
                  "ytm_mirror_playlist_id": ytm_mirror_playlist_id.map(SmartJSON.string) ?? .null,
                  "created_at": .integer(created_at), "updated_at": .integer(updated_at)]
    }

    public init(from decoder: Decoder) throws { fields = try [String: SmartJSON](from: decoder) }
    public func encode(to encoder: Encoder) throws { try fields.encode(to: encoder) }

    public var id: String { fields["id"]?.string ?? "" }
    public var name: String {
        get { fields["name"]?.string ?? "" }
        set { fields["name"] = .string(newValue) }
    }
    public var match_all: Bool {
        get { fields["match_all"]?.bool ?? true }
        set { fields["match_all"] = .bool(newValue) }
    }
    public var rules: [SmartRuleNodeDTO] {
        get { fields["rules"]?.nodes ?? [] }
        set { fields["rules"] = .array(newValue.map(\.raw)) }
    }
    public var sort_by: String { fields["sort_by"]?.string ?? "" }
    public var sort_desc: Bool { fields["sort_desc"]?.bool ?? true }
    public var limit: Int? { fields["limit"]?.integer.flatMap(Int.init(exactly:)) }
    public var ytm_mirror_playlist_id: String? { fields["ytm_mirror_playlist_id"]?.string }
    public var output: SmartJSON? { fields["output"] }
    public var created_at: Int64 { fields["created_at"]?.integer ?? 0 }
    public var updated_at: Int64 {
        get { fields["updated_at"]?.integer ?? 0 }
        set { fields["updated_at"] = .integer(newValue) }
    }
}
