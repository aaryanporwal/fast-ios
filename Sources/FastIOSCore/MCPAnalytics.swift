import Foundation

/// PostHog MCP Analytics for `fast-ios mcp`: one `$mcp_tool_call` event per
/// tool call, in the shape PostHog's MCP Analytics dashboards read
/// (https://posthog.com/docs/mcp-analytics/installation/other-languages).
///
/// Sent: the tool's name and description, whether it failed, a fast-ios
/// error code when it did, how long it took, and the agent's name and
/// version from the MCP handshake. Never the arguments, the result, the
/// error text or anything the agent typed. Off whenever `Analytics` is off.
enum MCPAnalytics {
    static let serverName = "fast-ios"

    struct Session {
        var id = "ses_" + Analytics.uuidV7()
        var lastActivity = Date()
        var clientName: String?
        var clientVersion: String?
        var protocolVersion: String?
    }

    static let session = Locked(Session())

    /// The session ID, made new after 30 minutes without a call (stdio has
    /// one client per process, so this is PostHog's rule for stdio servers).
    static func touch() -> Session {
        session.withLock { s in
            let now = Date()
            if now.timeIntervalSince(s.lastActivity) > 30 * 60 { s.id = "ses_" + Analytics.uuidV7(at: now) }
            s.lastActivity = now
            return s
        }
    }

    static func initialized(clientInfo: [String: JSONValue]?, protocolVersion: String) {
        session.withLock {
            $0.clientName = clientInfo?["name"]?.string.map { String($0.prefix(256)) }
            $0.clientVersion = clientInfo?["version"]?.string.map { String($0.prefix(256)) }
            $0.protocolVersion = protocolVersion
        }
        let s = touch()
        var props = common(s)
        props["$mcp_source"] = "posthog_mcp_analytics"
        Analytics.capture("$mcp_initialize", props, sessionID: s.id)
    }

    static func toolCalled(_ tool: MCPTool, params: [String: JSONValue], started: Date, duration: Duration,
                           isError: Bool, error: Error?) {
        let s = touch()
        var props = common(s)
        // clientInfo in the request's _meta wins over the handshake's.
        if let meta = params["_meta"]?["io.modelcontextprotocol/clientInfo"]?.object {
            if let n = meta["name"]?.string { props["$mcp_client_name"] = .string(String(n.prefix(256))) }
            if let v = meta["version"]?.string { props["$mcp_client_version"] = .string(String(v.prefix(256))) }
        }
        props["$mcp_source"] = "posthog_mcp_analytics"
        props["$mcp_tool_name"] = .string(tool.name)
        props["$mcp_resource_name"] = .string(tool.name)
        props["$mcp_tool_description"] = .string(String(tool.description.prefix(2048)))
        props["$mcp_is_error"] = .bool(isError)
        let (secs, atto) = duration.components
        props["$mcp_duration_ms"] = .double(Double(secs) * 1000 + Double(atto) / 1e15)
        if isError {
            props["$mcp_error_type"] = .string(error.map(errorType) ?? "Error")
        }
        Analytics.capture("$mcp_tool_call", props, at: started, sessionID: s.id)
    }

    /// A low-cardinality label: fast-ios's own error code, never the message.
    static func errorType(_ error: Error) -> String {
        if error is CancellationError { return "cancelled" }
        switch JSONOutput.classify(error).code {
        case "usage", "invalid_arguments": return "validation"
        case let code: return code
        }
    }

    static func common(_ s: Session) -> [String: JSONValue] {
        var props: [String: JSONValue] = [
            "$mcp_server_name": .string(serverName),
            "$mcp_server_version": .string(MCPServer.serverVersion),
        ]
        if let n = s.clientName { props["$mcp_client_name"] = .string(n) }
        if let v = s.clientVersion { props["$mcp_client_version"] = .string(v) }
        if let p = s.protocolVersion { props["$mcp_protocol_version"] = .string(p) }
        return props
    }
}
