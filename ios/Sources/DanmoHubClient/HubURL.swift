import Foundation

public enum HubURL {
    public static let defaultHub = "https://hub.danmo.work"

    /// Accepts `hub.danmo.work`, `https://hub.example.com/`, or a dev `http://` origin.
    public static func normalize(_ raw: String) throws -> URL {
        var text = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if text.isEmpty { text = defaultHub }
        if !text.contains("://") {
            text = "https://\(text)"
        }
        guard var components = URLComponents(string: text), let host = components.host, !host.isEmpty else {
            throw HubClientError.invalidURL
        }
        components.path = ""
        components.query = nil
        components.fragment = nil
        guard let url = components.url else { throw HubClientError.invalidURL }
        return url
    }
}
