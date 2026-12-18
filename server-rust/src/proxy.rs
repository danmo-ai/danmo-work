use crate::json::Json;
use axum::extract::Path;
use axum::http::{header, HeaderMap, HeaderName, HeaderValue, StatusCode, Uri};
use axum::response::{IntoResponse, Response};

const INSPECT_SCRIPT: &str = concat!("<script>", include_str!("inspect_inject.js"), "</script>");

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProxyTarget {
    pub scheme: String,
    pub host: String,
    pub path: String,
}

impl ProxyTarget {
    pub fn url(&self, raw_query: Option<&str>) -> String {
        let path = if self.path.is_empty() {
            "/"
        } else {
            &self.path
        };
        let mut url = format!("{}://{}{}", self.scheme, self.host, path);
        if let Some(query) = raw_query.filter(|query| !query.is_empty()) {
            url.push('?');
            url.push_str(query);
        }
        url
    }
}

pub(crate) fn parse_proxy_target(raw: &str) -> Result<ProxyTarget, String> {
    let raw = raw.trim().trim_start_matches('/');
    if raw.is_empty() {
        return Err("target is required".into());
    }
    let mut scheme = "http";
    let mut rest = raw;
    if let Some(stripped) = rest.strip_prefix("https/") {
        scheme = "https";
        rest = stripped;
    } else if rest == "https" {
        scheme = "https";
        rest = "";
    } else if let Some(stripped) = rest.strip_prefix("http/") {
        scheme = "http";
        rest = stripped;
    } else if rest == "http" {
        rest = "";
    } else {
        rest = rest.trim_start_matches('/');
    }
    if rest.is_empty() {
        return Err("host is required".into());
    }
    let (host_part, path) = match rest.split_once('/') {
        Some((host, path)) => (host, format!("/{path}")),
        None => (rest, "/".to_string()),
    };
    let host = host_part.replacen('-', ":", 1);
    if host.is_empty() || host.contains("://") {
        return Err("invalid host".into());
    }
    let path = if path.is_empty() { "/".into() } else { path };
    Ok(ProxyTarget {
        scheme: scheme.into(),
        host,
        path,
    })
}

pub(crate) fn project_raw_base_tag(request_path: &str) -> String {
    let trimmed = request_path.trim_end_matches('/');
    let dir = match trimmed.rfind('/') {
        Some(0) => "/".to_string(),
        Some(index) if index > 0 => trimmed[..index].to_string(),
        _ => ".".to_string(),
    };
    let dir = if dir == "." || dir.is_empty() {
        "/".to_string()
    } else if dir.ends_with('/') {
        dir
    } else {
        format!("{dir}/")
    };
    format!(r#"<base href="{dir}">"#)
}

fn find_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(0);
    }
    haystack
        .windows(needle.len())
        .position(|window| window == needle)
}

fn rfind_bytes(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    if needle.is_empty() {
        return Some(haystack.len());
    }
    if needle.len() > haystack.len() {
        return None;
    }
    (0..=haystack.len() - needle.len())
        .rev()
        .find(|&index| &haystack[index..index + needle.len()] == needle)
}

pub(crate) fn inject_inspect_html(body: &[u8]) -> Vec<u8> {
    let lower = body.to_ascii_lowercase();
    if let Some(index) = rfind_bytes(&lower, b"</body>") {
        let mut out = Vec::with_capacity(body.len() + INSPECT_SCRIPT.len());
        out.extend_from_slice(&body[..index]);
        out.extend_from_slice(INSPECT_SCRIPT.as_bytes());
        out.extend_from_slice(&body[index..]);
        out
    } else {
        let mut out = body.to_vec();
        out.extend_from_slice(INSPECT_SCRIPT.as_bytes());
        out
    }
}

pub(crate) fn inject_base_and_inspect(body: &[u8], base_tag: &str) -> Vec<u8> {
    let lower = body.to_ascii_lowercase();
    let mut updated = body.to_vec();
    if !lower.windows(5).any(|window| window == b"<base") {
        if let Some(index) = find_bytes(&lower, b"<head>") {
            let insert_at = index + b"<head>".len();
            let mut out = Vec::with_capacity(updated.len() + base_tag.len());
            out.extend_from_slice(&updated[..insert_at]);
            out.extend_from_slice(base_tag.as_bytes());
            out.extend_from_slice(&updated[insert_at..]);
            updated = out;
        }
    }
    inject_inspect_html(&updated)
}

fn relax_frame_headers(headers: &mut HeaderMap) {
    headers.remove("x-frame-options");
    let Some(csp) = headers
        .get("content-security-policy")
        .and_then(|value| value.to_str().ok())
        .map(str::to_string)
    else {
        return;
    };
    let mut kept = Vec::new();
    for directive in csp.split(';') {
        let directive = directive.trim();
        if directive.is_empty() {
            continue;
        }
        let low = directive.to_ascii_lowercase();
        if low.starts_with("frame-ancestors") {
            kept.push("frame-ancestors *".to_string());
            continue;
        }
        if low.starts_with("script-src") && !low.contains("'unsafe-inline'") {
            kept.push(format!("{directive} 'unsafe-inline'"));
            continue;
        }
        kept.push(directive.to_string());
    }
    if let Ok(value) = HeaderValue::from_str(&kept.join("; ")) {
        headers.insert("content-security-policy", value);
    }
}

fn copy_proxy_response_headers(dst: &mut HeaderMap, src: &reqwest::header::HeaderMap) {
    for (name, value) in src {
        let lower = name.as_str().to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "content-length" | "content-encoding" | "transfer-encoding" | "connection"
        ) {
            continue;
        }
        let Ok(header_name) = HeaderName::from_bytes(name.as_str().as_bytes()) else {
            continue;
        };
        if let Ok(header_value) = HeaderValue::from_bytes(value.as_bytes()) {
            dst.append(header_name, header_value);
        }
    }
    relax_frame_headers(dst);
}

fn parse_request_header(
    reqwest_headers: &mut reqwest::header::HeaderMap,
    incoming: &HeaderMap,
    name: &str,
) {
    if let Some(value) = incoming.get(name).and_then(|value| value.to_str().ok()) {
        if !value.is_empty() {
            if let Ok(header_name) = reqwest::header::HeaderName::from_bytes(name.as_bytes()) {
                if let Ok(header_value) = reqwest::header::HeaderValue::from_str(value) {
                    reqwest_headers.insert(header_name, header_value);
                }
            }
        }
    }
}

pub(crate) async fn proxy_dev_server(
    Path(target): Path<String>,
    uri: Uri,
    incoming_headers: HeaderMap,
) -> Response {
    let target = match parse_proxy_target(&target) {
        Ok(target) => target,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({"error": error})),
            )
                .into_response()
        }
    };
    let target_url = target.url(uri.query());
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(30))
        .redirect(reqwest::redirect::Policy::custom(|attempt| {
            if attempt.previous().len() >= 5 {
                attempt.stop()
            } else {
                attempt.follow()
            }
        }))
        .build()
    {
        Ok(client) => client,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": error.to_string()})),
            )
                .into_response()
        }
    };
    let mut request = client.get(&target_url);
    let mut forwarded = reqwest::header::HeaderMap::new();
    for name in [
        "user-agent",
        "cookie",
        "authorization",
        "accept-language",
        "accept",
    ] {
        parse_request_header(&mut forwarded, &incoming_headers, name);
    }
    if incoming_headers.get("accept").is_none() {
        forwarded.insert(
            reqwest::header::ACCEPT,
            reqwest::header::HeaderValue::from_static(""),
        );
    }
    request = request.headers(forwarded);
    let response = match request.send().await {
        Ok(response) => response,
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": error.to_string()})),
            )
                .into_response()
        }
    };
    let status = response.status();
    let response_headers = response.headers().clone();
    let mut response_headers_out = HeaderMap::new();
    copy_proxy_response_headers(&mut response_headers_out, &response_headers);
    let content_type = response_headers
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .split(';')
        .next()
        .unwrap_or_default()
        .to_string();
    let mut body = match response.bytes().await {
        Ok(bytes) => bytes.to_vec(),
        Err(error) => {
            return (
                StatusCode::BAD_GATEWAY,
                Json(serde_json::json!({"error": error.to_string()})),
            )
                .into_response()
        }
    };
    if content_type == "text/html" {
        let base_tag = format!(r#"<base href="{}://{}/">"#, target.scheme, target.host);
        body = inject_base_and_inspect(&body, &base_tag);
    }
    if let Ok(value) = HeaderValue::from_str(&content_type) {
        response_headers_out.insert(header::CONTENT_TYPE, value);
    }
    let mut output = Response::new(axum::body::Body::from(body));
    *output.status_mut() = StatusCode::from_u16(status.as_u16()).unwrap_or(StatusCode::BAD_GATEWAY);
    *output.headers_mut() = response_headers_out;
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_target_and_base_tag_match_go_rules() {
        let target = parse_proxy_target("/localhost-5173/src/main.tsx").unwrap();
        assert_eq!(target.scheme, "http");
        assert_eq!(target.host, "localhost:5173");
        assert_eq!(target.path, "/src/main.tsx");
        assert_eq!(
            target.url(Some("x=1")),
            "http://localhost:5173/src/main.tsx?x=1"
        );
        let https = parse_proxy_target("https/example.com/app").unwrap();
        assert_eq!(https.scheme, "https");
        assert_eq!(https.host, "example.com");
        assert_eq!(https.path, "/app");
        assert!(parse_proxy_target("/").is_err());
        assert_eq!(
            project_raw_base_tag("/api/v1/projects/p/raw/docs/page/index.html"),
            r#"<base href="/api/v1/projects/p/raw/docs/page/">"#
        );
        assert_eq!(project_raw_base_tag("/file.html"), r#"<base href="/">"#);
    }

    #[test]
    fn html_injection_adds_base_once_and_inspect_before_body_end() {
        let body = b"<html><HEAD><title>x</title></head><body>hi</body></html>";
        let injected = inject_base_and_inspect(body, r#"<base href="http://localhost:3000/">"#);
        let text = String::from_utf8(injected).unwrap();
        assert!(text.contains(r#"<HEAD><base href="http://localhost:3000/">"#));
        assert!(text.contains("__dqInspectInstalled"));
        let body_end = text.find("</body>").unwrap();
        let script = text.find("__dqInspectInstalled").unwrap();
        assert!(script < body_end);
        let twice = inject_base_and_inspect(
            &inject_base_and_inspect(body, "<base href=\"/\">"),
            "<base href=\"/\">",
        );
        assert_eq!(twice.windows(5).filter(|w| *w == b"<base").count(), 1);
    }

    #[test]
    fn relax_frame_headers_matches_go_injection_policy() {
        let mut headers = HeaderMap::new();
        headers.insert("x-frame-options", HeaderValue::from_static("DENY"));
        headers.insert(
            "content-security-policy",
            HeaderValue::from_static(
                "default-src 'self'; script-src 'self'; frame-ancestors 'none'",
            ),
        );
        relax_frame_headers(&mut headers);
        assert!(headers.get("x-frame-options").is_none());
        let csp = headers
            .get("content-security-policy")
            .unwrap()
            .to_str()
            .unwrap();
        assert_eq!(
            csp,
            "default-src 'self'; script-src 'self' 'unsafe-inline'; frame-ancestors *"
        );
    }

    #[tokio::test]
    async fn proxy_forwards_html_and_relaxes_headers() {
        let server = wiremock::MockServer::start().await;
        wiremock::Mock::given(wiremock::matchers::method("GET"))
            .and(wiremock::matchers::path("/page.html"))
            .and(wiremock::matchers::query_param("a", "1"))
            .respond_with(
                wiremock::ResponseTemplate::new(200)
                    .insert_header("x-frame-options", "DENY")
                    .set_body_raw(
                        "<html><head></head><body>proxy</body></html>",
                        "text/html; charset=utf-8",
                    ),
            )
            .mount(&server)
            .await;
        let authority = server.uri().trim_start_matches("http://").to_string();
        let target = format!("{authority}/page.html");
        let uri: Uri = "/api/v1/proxy/x?a=1".parse().unwrap();
        let response = proxy_dev_server(Path(target), uri, HeaderMap::new()).await;
        assert_eq!(response.status(), StatusCode::OK);
        assert!(response.headers().get("x-frame-options").is_none());
        let content_type = response
            .headers()
            .get("content-type")
            .unwrap()
            .to_str()
            .unwrap()
            .to_string();
        assert_eq!(content_type, "text/html");
        let body = axum::body::to_bytes(response.into_body(), usize::MAX)
            .await
            .unwrap();
        let text = String::from_utf8(body.to_vec()).unwrap();
        assert!(text.contains(&format!(r#"<base href="http://{authority}/">"#)));
        assert!(text.contains("__dqInspectInstalled"));
    }
}
