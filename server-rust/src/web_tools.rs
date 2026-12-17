use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use agent_core::ToolContext;
use agent_runtime::{RunError, ToolApprovalRequirement, ToolHandler, ToolResult};
use async_trait::async_trait;
use base64::Engine;
use danmo_agent::{AgentError, EmbeddedAgent};
use llm_client::{ContentPart, ImageSource, Tool};
use regex::Regex;
use reqwest::header::{HeaderMap, HeaderName, HeaderValue, CONTENT_TYPE, LOCATION};
use reqwest::{Method, Url};
use serde_json::{json, Map, Value};
use tokio_util::sync::CancellationToken;

use crate::llm_config::{ConfigManager, SearchConfig};
use crate::sandbox::SandboxRuntime;

const WEB_USER_AGENT: &str = "Mozilla/5.0 (Macintosh; Intel Mac OS X 10_15_7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";
const DEFAULT_TIMEOUT_MS: i64 = 15_000;
const MAX_TIMEOUT_MS: i64 = 60_000;
const MAX_FETCH_BYTES: usize = 10 * 1024 * 1024;
const ERROR_BODY_PREVIEW_BYTES: usize = 512;
const MAX_SLEEP_SECONDS: u64 = 300;
const MAX_IMAGE_BYTES: u64 = 20 * 1024 * 1024;

const DUCKDUCKGO_ENDPOINT: &str = "https://html.duckduckgo.com/html/";
const TAVILY_ENDPOINT: &str = "https://api.tavily.com/search";
const BOCHA_ENDPOINT: &str = "https://api.bochaai.com/v1/web-search";
const METASO_ENDPOINT: &str = "https://metaso.cn/api/v1";
const BAIDU_ENDPOINT: &str = "https://qianfan.baidubce.com/v2/ai_search/web_search";
const VOLCENGINE_ENDPOINT: &str = "https://ark.cn-beijing.volces.com/api/v3/responses";
const SOFYA_ENDPOINT: &str = "https://sofya.co/v1/search";
const BRAVE_ENDPOINT: &str = "https://api.search.brave.com/res/v1/web/search";

#[derive(Clone)]
struct WebSettings {
    provider: String,
    base_url: String,
    api_key: String,
    timeout_ms: i64,
    max_results: i64,
    proxy: String,
    user_agent: String,
    html_fallback: bool,
}

fn load_settings(config: Option<&ConfigManager>, sandbox: Option<&SandboxRuntime>) -> WebSettings {
    let cfg = config
        .and_then(|manager| manager.get_search_config().ok())
        .unwrap_or_else(default_search_config);
    let mut proxy = cfg.proxy.trim().to_string();
    if proxy.is_empty() {
        if let Some(runtime) = sandbox {
            if let Ok(synced) = runtime.sync() {
                if let Some(url) = synced.proxy_url() {
                    proxy = url;
                }
            }
        }
    }
    WebSettings {
        provider: if cfg.provider.trim().is_empty() {
            "duckduckgo".into()
        } else {
            cfg.provider.trim().to_lowercase()
        },
        base_url: cfg.base_url.trim().to_string(),
        api_key: cfg.api_key.trim().to_string(),
        timeout_ms: if cfg.timeout_ms > 0 {
            cfg.timeout_ms
        } else {
            DEFAULT_TIMEOUT_MS
        },
        max_results: if cfg.max_results > 0 {
            cfg.max_results
        } else {
            5
        },
        proxy,
        user_agent: cfg.user_agent.trim().to_string(),
        html_fallback: cfg.html_fallback.unwrap_or(true),
    }
}

fn default_search_config() -> SearchConfig {
    SearchConfig {
        provider: "duckduckgo".into(),
        base_url: String::new(),
        api_key: String::new(),
        timeout_ms: DEFAULT_TIMEOUT_MS,
        max_results: 5,
        proxy: String::new(),
        user_agent: String::new(),
        html_fallback: Some(true),
    }
}

#[derive(Clone)]
struct ClientOpts {
    timeout: Duration,
    proxy: Option<String>,
    user_agent: String,
    skip_ssrf: bool,
    skip_egress: bool,
    egress: Option<SandboxRuntime>,
}

impl ClientOpts {
    fn user_agent(&self) -> &str {
        if self.user_agent.trim().is_empty() {
            WEB_USER_AGENT
        } else {
            self.user_agent.trim()
        }
    }
}

fn validate_url(raw: &str) -> Result<Url, String> {
    let url = Url::parse(raw.trim()).map_err(|error| format!("invalid url: {error}"))?;
    if url.scheme() != "http" && url.scheme() != "https" {
        return Err("only http/https allowed".into());
    }
    if url.host_str().unwrap_or("").is_empty() {
        return Err("missing host".into());
    }
    Ok(url)
}

pub(crate) fn upgrade_to_https(raw: &str) -> String {
    let Ok(mut url) = Url::parse(raw.trim()) else {
        return raw.to_string();
    };
    if url.scheme() != "http" {
        return raw.to_string();
    }
    if let Some(port) = url.port() {
        if port != 80 {
            return raw.to_string();
        }
    }
    let _ = url.set_scheme("https");
    let _ = url.set_port(None);
    url.to_string()
}

fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let o = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_multicast()
                || v4.is_broadcast()
                || o[0] == 0
                || v4 == Ipv4Addr::new(169, 254, 169, 254))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public_ip(IpAddr::V4(v4));
            }
            let o = v6.octets();
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (o[0] & 0xfe) == 0xfc
                || (o[0] == 0xfe && (o[1] & 0xc0) == 0x80))
        }
    }
}

async fn verify_target(
    raw: &str,
    opts: &ClientOpts,
) -> Result<(Option<String>, Option<SocketAddr>), String> {
    let url = validate_url(raw)?;
    let host = url.host_str().unwrap_or("").to_string();
    if !opts.skip_egress {
        if let Some(egress) = &opts.egress {
            egress.check_host(&host)?;
        }
    }
    if opts.skip_ssrf {
        return Ok((None, None));
    }
    let port = url.port_or_known_default().unwrap_or(80);
    if let Ok(ip) = host.parse::<IpAddr>() {
        if !is_public_ip(ip) {
            return Err("blocked: requests to private or local addresses are not allowed".into());
        }
        return Ok((None, Some(SocketAddr::new(ip, port))));
    }
    let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), port))
        .await
        .map_err(|error| format!("dns lookup failed: {error}"))?
        .collect();
    let mut list = Vec::new();
    for addr in addrs {
        if !is_public_ip(addr.ip()) {
            return Err("blocked: host resolves to a private or local address".into());
        }
        list.push(addr);
    }
    if list.is_empty() {
        return Err("dns lookup returned no addresses".into());
    }
    if opts.proxy.is_some() {
        return Ok((None, None));
    }
    Ok((Some(host), Some(list[0])))
}

struct HttpOutcome {
    status: u16,
    status_text: String,
    url: String,
    headers: HeaderMap,
    body: Vec<u8>,
}

fn is_retryable_net_err(message: &str) -> bool {
    let lower = message.to_lowercase();
    lower.contains("timeout")
        || lower.contains("temporary")
        || lower.contains("connection reset")
        || lower.contains("eof")
        || lower.contains("connection closed")
}

fn parse_retry_after(value: Option<&HeaderValue>) -> Option<Duration> {
    let text = value?.to_str().ok()?.trim();
    let secs = text.parse::<u64>().ok()?;
    if secs == 0 {
        return None;
    }
    Some(Duration::from_secs(secs.min(30)))
}

async fn send_request(
    opts: &ClientOpts,
    method: &str,
    url: &str,
    headers: HeaderMap,
    body: Option<Vec<u8>>,
) -> Result<HttpOutcome, String> {
    let mut current_url = url.to_string();
    let mut current_method = method.to_uppercase();
    let mut current_body = body;
    for redirect in 0..=10 {
        let (pin_host, pin_addr) = verify_target(&current_url, opts).await?;
        let mut builder = reqwest::Client::builder()
            .timeout(opts.timeout)
            .redirect(reqwest::redirect::Policy::none());
        if let Some(proxy) = opts
            .proxy
            .as_deref()
            .map(str::trim)
            .filter(|proxy| !proxy.is_empty())
        {
            let proxy = reqwest::Proxy::all(proxy).map_err(|error| error.to_string())?;
            builder = builder.proxy(proxy);
        }
        if opts
            .proxy
            .as_deref()
            .map(str::trim)
            .unwrap_or("")
            .is_empty()
        {
            if let (Some(host), Some(addr)) = (&pin_host, pin_addr) {
                builder = builder.resolve(host, addr);
            }
        }
        let client = builder.build().map_err(|error| error.to_string())?;
        let mut attempts = 0;
        loop {
            attempts += 1;
            let parsed_method =
                Method::from_bytes(current_method.as_bytes()).map_err(|error| error.to_string())?;
            let mut request = client
                .request(parsed_method, &current_url)
                .headers(headers.clone());
            if let Some(body) = &current_body {
                request = request.body(body.clone());
            }
            match request.send().await {
                Ok(response) => {
                    let status = response.status().as_u16();
                    if (status == 429 || status == 503) && attempts < 3 {
                        let wait = parse_retry_after(response.headers().get("retry-after"))
                            .unwrap_or_else(|| Duration::from_secs(1 << (attempts - 1)));
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    if (300..400).contains(&status) {
                        if let Some(location) = response
                            .headers()
                            .get(LOCATION)
                            .and_then(|value| value.to_str().ok())
                        {
                            if redirect >= 10 {
                                let op = {
                                    let lower = current_method.to_ascii_lowercase();
                                    let mut chars = lower.chars();
                                    match chars.next() {
                                        Some(first) => {
                                            first.to_uppercase().collect::<String>()
                                                + chars.as_str()
                                        }
                                        None => "Get".into(),
                                    }
                                };
                                return Err(format!(
                                    "{op} \"{current_url}\": stopped after 10 redirects"
                                ));
                            }
                            let base =
                                Url::parse(&current_url).map_err(|error| error.to_string())?;
                            let next = base
                                .join(location)
                                .map_err(|error| format!("bad redirect: {error}"))?;
                            if matches!(status, 301..=303)
                                && current_method != "GET"
                                && current_method != "HEAD"
                            {
                                current_method = "GET".into();
                                current_body = None;
                            }
                            current_url = next.to_string();
                            break;
                        }
                    }
                    if status == 429 || status == 503 {
                        return Err(format!("HTTP {status}"));
                    }
                    let final_url = response.url().to_string();
                    let response_headers = response.headers().clone();
                    let status_text = format!(
                        "{} {}",
                        status,
                        response.status().canonical_reason().unwrap_or("")
                    )
                    .trim()
                    .to_string();
                    let body = response
                        .bytes()
                        .await
                        .map_err(|error| error.to_string())?
                        .to_vec();
                    return Ok(HttpOutcome {
                        status,
                        status_text,
                        url: final_url,
                        headers: response_headers,
                        body,
                    });
                }
                Err(error) => {
                    let message = error.to_string();
                    if attempts < 3 && is_retryable_net_err(&message) {
                        let wait = Duration::from_secs(1 << (attempts - 1));
                        tokio::time::sleep(wait).await;
                        continue;
                    }
                    return Err(message);
                }
            }
        }
    }
    Err("request failed after retries".into())
}

fn browser_get_headers(opts: &ClientOpts) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(opts.user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static(WEB_USER_AGENT)),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static(
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        ),
    );
    headers.insert(
        reqwest::header::ACCEPT_LANGUAGE,
        HeaderValue::from_static("en-US,en;q=0.9"),
    );
    headers.insert("Sec-Fetch-Dest", HeaderValue::from_static("document"));
    headers.insert("Sec-Fetch-Mode", HeaderValue::from_static("navigate"));
    headers.insert("Sec-Fetch-Site", HeaderValue::from_static("none"));
    headers.insert("Upgrade-Insecure-Requests", HeaderValue::from_static("1"));
    headers
}

async fn fetch_get(url: &str, opts: &ClientOpts) -> Result<HttpOutcome, String> {
    validate_url(url)?;
    let headers = browser_get_headers(opts);
    send_request(opts, "GET", url, headers, None).await
}

async fn post_json(
    url: &str,
    payload: &Value,
    extra_headers: &[(&str, String)],
    opts: &ClientOpts,
) -> Result<HttpOutcome, String> {
    validate_url(url)?;
    let mut headers = HeaderMap::new();
    headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(opts.user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static(WEB_USER_AGENT)),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static("application/json"),
    );
    for (name, value) in extra_headers {
        let header_name =
            HeaderName::from_bytes(name.as_bytes()).map_err(|error| error.to_string())?;
        let header_value = HeaderValue::from_str(value).map_err(|error| error.to_string())?;
        headers.insert(header_name, header_value);
    }
    let body = serde_json::to_vec(payload).map_err(|error| error.to_string())?;
    send_request(opts, "POST", url, headers, Some(body)).await
}

fn strip_html_tags(text: &str) -> String {
    let mut out = String::new();
    let bytes = text.as_bytes();
    let mut i = 0usize;
    let mut in_tag = false;
    while i < bytes.len() {
        if i + 7 <= bytes.len() && bytes[i..i + 7].eq_ignore_ascii_case(b"<script") {
            let lower = text[i..].to_ascii_lowercase();
            if let Some(end) = lower.find("</script>") {
                i += end + 9;
                continue;
            }
        }
        let Some(ch) = text[i..].chars().next() else {
            break;
        };
        let next = i + ch.len_utf8();
        if ch == '<' {
            in_tag = true;
        } else if ch == '>' {
            in_tag = false;
        } else if !in_tag {
            out.push(ch);
        }
        i = next;
    }
    out
}

fn decode_html_entities(text: &str) -> String {
    let re = Regex::new(r"&(?:#(\d+)|#x([0-9A-Fa-f]+)|([a-zA-Z]+));").unwrap();
    re.replace_all(text, |caps: &regex::Captures| {
        if let Some(dec) = caps.get(1) {
            if let Ok(value) = dec.as_str().parse::<u32>() {
                if let Some(ch) = char::from_u32(value) {
                    return ch.to_string();
                }
            }
        }
        if let Some(hex) = caps.get(2) {
            if let Ok(value) = u32::from_str_radix(hex.as_str(), 16) {
                if let Some(ch) = char::from_u32(value) {
                    return ch.to_string();
                }
            }
        }
        if let Some(name) = caps.get(3) {
            return match name.as_str() {
                "amp" => "&".into(),
                "lt" => "<".into(),
                "gt" => ">".into(),
                "quot" => "\"".into(),
                "apos" => "'".into(),
                "nbsp" => " ".into(),
                "copy" => "\u{00A9}".into(),
                "reg" => "\u{00AE}".into(),
                "mdash" => "\u{2014}".into(),
                "ndash" => "\u{2013}".into(),
                "lsquo" => "\u{2018}".into(),
                "rsquo" => "\u{2019}".into(),
                "ldquo" => "\u{201C}".into(),
                "rdquo" => "\u{201D}".into(),
                "hellip" => "\u{2026}".into(),
                _ => name.as_str().to_string(),
            };
        }
        caps.get(0)
            .map(|m| m.as_str().to_string())
            .unwrap_or_default()
    })
    .into_owned()
}

fn html_unescape_basic(text: &str) -> String {
    text.replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ")
}

fn normalize_text(text: &str) -> String {
    let unescaped = html_unescape_basic(text);
    let stripped = strip_html_tags(&unescaped);
    stripped.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn truncate_error_body(body: &str) -> String {
    let visible = strip_html_tags(body)
        .chars()
        .filter(|ch| !(*ch < ' ' && *ch != '\n' && *ch != '\r' && *ch != '\t'))
        .collect::<String>();
    let re = Regex::new(r"(?i)\bBearer\s+[A-Za-z0-9._~+/=-]+").unwrap();
    let redacted = re.replace_all(&visible, "Bearer [REDACTED]").into_owned();
    if redacted.len() <= ERROR_BODY_PREVIEW_BYTES {
        redacted
    } else {
        let mut cut = ERROR_BODY_PREVIEW_BYTES;
        while cut > 0 && !redacted.is_char_boundary(cut) {
            cut -= 1;
        }
        format!("{}...", &redacted[..cut])
    }
}

fn looks_like_html(content: &str) -> bool {
    let trimmed = content.trim().to_lowercase();
    trimmed.starts_with("<!doctype") || trimmed.starts_with("<html")
}

fn is_rejected_content_type(content_type: &str) -> bool {
    let lower = content_type.to_lowercase();
    [
        "image/",
        "audio/",
        "video/",
        "application/octet-stream",
        "application/zip",
        "application/gzip",
        "application/x-tar",
        "application/pdf",
        "application/msword",
        "application/vnd.ms",
        "application/vnd.openxml",
    ]
    .iter()
    .any(|prefix| lower.contains(prefix))
}

fn extract_readable_text(html: &str) -> String {
    let mut replaced = html.to_string();
    for (from, to) in [
        ("</p>", "\n\n"),
        ("</div>", "\n\n"),
        ("</section>", "\n\n"),
        ("</article>", "\n\n"),
        ("<br>", "\n"),
        ("<br/>", "\n"),
        ("<br />", "\n"),
    ] {
        replaced = replaced.replace(from, to);
        replaced = replaced.replace(&from.to_uppercase(), to);
    }
    let text = normalize_text(&replaced);
    let lines: Vec<&str> = text
        .split('\n')
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect();
    lines.join("\n\n")
}

fn extract_title(html: &str) -> String {
    let re = Regex::new(r"(?is)<title[^>]*>(.*?)</title>").unwrap();
    re.captures(html)
        .and_then(|caps| caps.get(1))
        .map(|m| normalize_text(&decode_html_entities(m.as_str())))
        .unwrap_or_default()
}

fn is_spa_shell(html: &str, extracted: &str) -> bool {
    if extracted.trim().len() >= 200 {
        return false;
    }
    let lower = html.to_lowercase();
    let script_count = lower.matches("<script").count();
    let has_root = lower.contains("id=\"root\"")
        || lower.contains("id='root'")
        || lower.contains("id=\"app\"")
        || lower.contains("id='app'")
        || lower.contains("id=\"__next\"")
        || lower.contains("__next");
    script_count >= 3 || has_root
}

fn sorted_json_value(value: &Value) -> Value {
    match value {
        Value::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            let mut out = Map::new();
            for key in keys {
                out.insert(key.clone(), sorted_json_value(&map[key]));
            }
            Value::Object(out)
        }
        Value::Array(items) => Value::Array(items.iter().map(sorted_json_value).collect()),
        other => other.clone(),
    }
}

fn go_json_string(value: &Value, sort_keys: bool) -> String {
    let value = if sort_keys {
        sorted_json_value(value)
    } else {
        value.clone()
    };
    value
        .to_string()
        .replace('<', "\\u003c")
        .replace('>', "\\u003e")
        .replace('&', "\\u0026")
        .replace('\u{2028}', "\\u2028")
        .replace('\u{2029}', "\\u2029")
}

fn strip_html_blocks(input: &str, tag: &str) -> String {
    let pattern = format!("(?is)<{tag}\\b[^>]*>.*?</{tag}>");
    let re = Regex::new(&pattern).unwrap();
    re.replace_all(input, "").into_owned()
}

fn html_fragment_text(fragment: &str) -> String {
    let mut cleaned = Regex::new(r"(?s)<!--.*?-->")
        .unwrap()
        .replace_all(fragment, "")
        .into_owned();
    for tag in [
        "script", "style", "noscript", "svg", "template", "nav", "footer", "header", "aside",
        "form", "iframe",
    ] {
        cleaned = strip_html_blocks(&cleaned, tag);
    }
    let tags = Regex::new(r"(?s)<[^>]+>").unwrap();
    let plain = tags.replace_all(&cleaned, "");
    decode_html_entities(&plain).trim().to_string()
}

fn extract_readability(html: &str) -> Option<(String, String)> {
    let mut scope: Option<String> = None;
    for tag in ["article", "main"] {
        let pattern = format!("(?is)<{tag}\\b[^>]*>(.*?)</{tag}>");
        let re = Regex::new(&pattern).unwrap();
        let mut best = String::new();
        for caps in re.captures_iter(html) {
            if let Some(content) = caps.get(1) {
                let candidate = content.as_str().to_string();
                if html_fragment_text(&candidate).len() > html_fragment_text(&best).len() {
                    best = candidate;
                }
            }
        }
        if !html_fragment_text(&best).is_empty() {
            scope = Some(best);
            break;
        }
    }
    let body = if scope.is_none() {
        let body_re = Regex::new(r"(?is)<body\b[^>]*>(.*?)</body>").unwrap();
        body_re
            .captures(html)
            .and_then(|caps| caps.get(1))
            .map(|m| m.as_str().to_string())
    } else {
        scope
    };
    let body = body?;
    let text = html_fragment_text(&body);
    if text.trim().is_empty() {
        return None;
    }
    let title = extract_title(html);
    Some((text, title))
}

fn extract_page_content(html: &str) -> (String, String, String, bool) {
    if let Some((text, title)) = extract_readability(html) {
        let spa = is_spa_shell(html, &text);
        return (text, "readability".into(), title, spa);
    }
    let text = extract_readable_text(html);
    let spa = is_spa_shell(html, &text);
    (text, "html".into(), String::new(), spa)
}

#[allow(clippy::too_many_arguments)]
fn pack_fetch_result(
    url: &str,
    final_url: &str,
    status: u16,
    extractor: &str,
    title: &str,
    message: &str,
    mut content: String,
    max_chars: usize,
    rendered: bool,
) -> ToolResult {
    let mut truncated = false;
    if content.len() > max_chars {
        let mut cut = max_chars;
        while cut > 0 && !content.is_char_boundary(cut) {
            cut -= 1;
        }
        content.truncate(cut);
        truncated = true;
    }
    let mut result = Map::new();
    result.insert("url".into(), json!(url));
    result.insert("finalUrl".into(), json!(final_url));
    result.insert("status".into(), json!(status));
    result.insert("extractor".into(), json!(extractor));
    result.insert("truncated".into(), json!(truncated));
    result.insert("length".into(), json!(content.len()));
    result.insert("content".into(), json!(content));
    result.insert("rendered".into(), json!(rendered));
    if !title.is_empty() {
        result.insert("title".into(), json!(title));
    }
    if !message.is_empty() {
        result.insert("message".into(), json!(message));
    }
    ToolResult {
        content: go_json_string(&Value::Object(result), true),
        parts: vec![],
        meta: Value::Null,
    }
}

fn string_arg(arguments: &Value, key: &str) -> String {
    arguments
        .get(key)
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_string()
}

fn int_arg(arguments: &Value, key: &str) -> Option<i64> {
    arguments.get(key).and_then(Value::as_i64)
}

pub(crate) fn tool_schema(name: &str, description: &str, parameters: Value) -> Tool {
    Tool {
        name: name.into(),
        description: Some(description.into()),
        parameters,
    }
}

pub(crate) fn model_supports_image(
    registry: &crate::llm_config::ModelConfigRegistry,
    context: &ToolContext,
) -> bool {
    if context.model_id.trim().is_empty() {
        return true;
    }
    registry.supports_vision(&context.model_ref())
}

fn apply_context_grants(sandbox: &Option<SandboxRuntime>, context: &ToolContext) {
    let Some(sandbox) = sandbox else {
        return;
    };
    if context.network_approved && context.approval_scope == "session" {
        sandbox.grant_session_network(&context.session_id);
    }
    if !context.approved_domain.is_empty() {
        if context.approval_scope == "session" {
            sandbox.grant_session_domains(
                &context.session_id,
                std::slice::from_ref(&context.approved_domain),
            );
        } else {
            sandbox.grant_turn_domains(
                &context.turn_id,
                std::slice::from_ref(&context.approved_domain),
            );
        }
    }
}

fn network_skip_egress(
    base_skip: bool,
    sandbox: &Option<SandboxRuntime>,
    context: &ToolContext,
) -> bool {
    base_skip
        || context.network_approved
        || sandbox
            .as_ref()
            .is_some_and(|runtime| runtime.has_session_network(&context.session_id))
}

fn host_requirement(
    sandbox: &Option<SandboxRuntime>,
    context: &ToolContext,
    host: &str,
) -> Option<ToolApprovalRequirement> {
    let sandbox = sandbox.as_ref()?;
    if host.trim().is_empty() || sandbox.has_session_network(&context.session_id) {
        return None;
    }
    let synced = sandbox.sync().ok()?;
    let cfg = &synced.config;
    if !cfg.enabled || cfg.mode == "danger-full-access" {
        return None;
    }
    match cfg.network.as_str() {
        "allow" => None,
        "allowlist" => {
            if sandbox.check_host(host).is_ok() {
                None
            } else {
                Some(ToolApprovalRequirement {
                    reason: "network_domain".into(),
                    domain: host.to_string(),
                })
            }
        }
        _ => Some(ToolApprovalRequirement {
            reason: "network".into(),
            domain: String::new(),
        }),
    }
}

fn url_request_host(arguments: &Value) -> Option<String> {
    let raw = string_arg(arguments, "url");
    if raw.is_empty() {
        return None;
    }
    let url = Url::parse(&upgrade_to_https(&raw)).ok()?;
    url.host_str().map(str::to_string)
}

fn search_provider_host(settings: &WebSettings) -> Option<String> {
    if !settings.base_url.is_empty() {
        return Url::parse(&settings.base_url)
            .ok()
            .and_then(|url| url.host_str().map(str::to_string));
    }
    let host = match settings.provider.as_str() {
        "tavily" => "api.tavily.com",
        "bocha" => "api.bochaai.com",
        "metaso" => "metaso.cn",
        "baidu" => "qianfan.baidubce.com",
        "volcengine" => "ark.cn-beijing.volces.com",
        "sofya" => "sofya.co",
        "brave" => "api.search.brave.com",
        "bing" => "www.bing.com",
        "searxng" => return None,
        _ => "html.duckduckgo.com",
    };
    Some(host.to_string())
}

async fn fetch_via_browser(
    browser: &Option<crate::browser::BrowserManager>,
    url: &str,
    timeout: Duration,
    http_status: u16,
    hint_final: &str,
    opts: &ClientOpts,
    max_chars: usize,
) -> Result<ToolResult, String> {
    verify_target(url, opts).await?;
    let Some(manager) = browser else {
        return Err(
            "browser render required but unavailable: install Chrome/Edge/Chromium or set runtime.browser.cdp_url"
                .into(),
        );
    };
    let status = manager.status_value();
    if !status["enabled"].as_bool().unwrap_or(false)
        || !status["available"].as_bool().unwrap_or(false)
    {
        let reason = status["degradedReason"]
            .as_str()
            .filter(|value| !value.is_empty())
            .unwrap_or("install Chrome/Edge/Chromium or set runtime.browser.cdp_url");
        return Err(format!("browser render required but unavailable: {reason}"));
    }
    let (html, rendered_url) = manager.render_html(url, timeout).await?;
    let final_url = if rendered_url.is_empty() {
        if hint_final.is_empty() {
            url
        } else {
            hint_final
        }
    } else {
        rendered_url.as_str()
    };
    let (content, extractor, title, _) = extract_page_content(&html);
    let status_code = if http_status == 0 { 200 } else { http_status };
    Ok(pack_fetch_result(
        url,
        final_url,
        status_code,
        &format!("{extractor}+browser"),
        &title,
        "",
        content,
        max_chars,
        true,
    ))
}

struct WebFetchTool {
    config: Option<ConfigManager>,
    sandbox: Option<SandboxRuntime>,
    browser: Option<crate::browser::BrowserManager>,
    skip_ssrf: bool,
    skip_egress: bool,
}

#[async_trait]
impl ToolHandler for WebFetchTool {
    fn name(&self) -> &str {
        "web_fetch"
    }
    fn describe(&self, arguments: &Value) -> String {
        let url = string_arg(arguments, "url");
        if url.chars().count() > 80 {
            format!("{}...", url.chars().take(80).collect::<String>())
        } else {
            url
        }
    }
    fn approval_requirement(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        let host = url_request_host(arguments)?;
        host_requirement(&self.sandbox, context, &host)
    }
    fn schema(&self) -> Tool {
        tool_schema(
            "web_fetch",
            "Fetch the content of a web page or API endpoint and return readable text.\n\n- url: must be a valid HTTP/HTTPS URL (required).\n- max_chars: limits returned content length (default 8000, min 100).\n- timeout_ms: timeout in milliseconds (default 15000, max 60000).\n- render: auto (default) | always | never. auto uses a headless browser when the HTTP response looks like a JS SPA shell; always requires a browser; never is HTTP-only.\n- HTML pages are extracted via readability (with a simple HTML fallback); JSON is returned as-is.\n- Use after web_search to get full content from interesting results.\n- HTTP URLs on port 80 are automatically upgraded to HTTPS.\n- Private/local addresses are blocked (SSRF protection).\n- JavaScript rendering requires a local Chrome/Edge/Chromium or runtime.browser.cdp_url.",
            json!({
                "type":"object",
                "properties":{
                    "url":{"type":"string","description":"URL to fetch"},
                    "max_chars":{"type":"integer","description":"Maximum characters to return (default 8000)"},
                    "timeout_ms":{"type":"integer","description":"Timeout in milliseconds (default 15000)"},
                    "render":{"type":"string","description":"auto | always | never (default auto)","enum":["auto","always","never"]}
                },
                "required":["url"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        apply_context_grants(&self.sandbox, context);
        let raw_url = string_arg(&arguments, "url");
        if raw_url.is_empty() {
            return Err(RunError::Tool("url is required".into()));
        }
        let url = upgrade_to_https(&raw_url);
        let max_chars = int_arg(&arguments, "max_chars").unwrap_or(8000).max(100) as usize;
        let timeout_ms = int_arg(&arguments, "timeout_ms")
            .unwrap_or(DEFAULT_TIMEOUT_MS)
            .clamp(1000, MAX_TIMEOUT_MS);
        let render_mode = match string_arg(&arguments, "render").to_lowercase().as_str() {
            "always" => "always",
            "never" => "never",
            _ => "auto",
        };
        let settings = load_settings(self.config.as_ref(), self.sandbox.as_ref());
        let opts = ClientOpts {
            timeout: Duration::from_millis(timeout_ms as u64),
            proxy: if settings.proxy.is_empty() {
                None
            } else {
                Some(settings.proxy.clone())
            },
            user_agent: settings.user_agent.clone(),
            skip_ssrf: self.skip_ssrf,
            skip_egress: network_skip_egress(self.skip_egress, &self.sandbox, context),
            egress: self.sandbox.clone(),
        };
        if render_mode == "always" {
            return fetch_via_browser(
                &self.browser,
                &url,
                Duration::from_millis(timeout_ms as u64),
                0,
                "",
                &opts,
                max_chars,
            )
            .await
            .map_err(RunError::Tool);
        }
        let response = fetch_get(&url, &opts).await.map_err(RunError::Tool)?;
        let mut body = response.body;
        if body.len() > MAX_FETCH_BYTES {
            body.truncate(MAX_FETCH_BYTES);
        }
        let content_type = response
            .headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        if is_rejected_content_type(&content_type) {
            return Err(RunError::Tool(format!(
                "content type {content_type} is not supported"
            )));
        }
        let content = String::from_utf8_lossy(&body).into_owned();
        let final_url = response.url.clone();
        let status = response.status;
        let mut extractor = "raw";
        let mut title = String::new();
        let mut message = String::new();
        let page_content;
        if content_type.contains("application/json") {
            extractor = "json";
            page_content = content;
        } else if content_type.contains("text/html") || looks_like_html(&content) {
            let (extracted, ext, page_title, spa_hint) = extract_page_content(&content);
            page_content = extracted;
            extractor = if ext == "readability" {
                "readability"
            } else {
                "html"
            };
            title = page_title;
            if spa_hint && render_mode == "auto" {
                let browser_available = self
                    .browser
                    .as_ref()
                    .map(|manager| {
                        let status = manager.status_value();
                        status["enabled"].as_bool().unwrap_or(false)
                            && status["available"].as_bool().unwrap_or(false)
                    })
                    .unwrap_or(false);
                if browser_available {
                    match fetch_via_browser(
                        &self.browser,
                        &url,
                        Duration::from_millis(timeout_ms as u64),
                        status,
                        &final_url,
                        &opts,
                        max_chars,
                    )
                    .await
                    {
                        Ok(rendered) => return Ok(rendered),
                        Err(error) => {
                            message = format!(
                                "Page content looks like a JavaScript-rendered shell; browser render failed: {error}"
                            );
                        }
                    }
                } else {
                    message = "Page content looks like a JavaScript-rendered shell; little readable text was extracted. Pass render=always when a headless browser is available.".into();
                }
            } else if spa_hint && render_mode == "never" {
                message = "Page content looks like a JavaScript-rendered shell; little readable text was extracted. Pass render=always when a headless browser is available.".into();
            }
        } else {
            page_content = content;
        }
        Ok(pack_fetch_result(
            &url,
            &final_url,
            status,
            extractor,
            &title,
            &message,
            page_content,
            max_chars,
            false,
        ))
    }
}

struct HttpRequestTool {
    config: Option<ConfigManager>,
    sandbox: Option<SandboxRuntime>,
    skip_ssrf: bool,
    skip_egress: bool,
}

fn allowed_http_method(method: &str) -> bool {
    matches!(
        method,
        "GET" | "HEAD" | "POST" | "PUT" | "PATCH" | "DELETE" | "OPTIONS"
    )
}

fn parse_string_headers(value: Option<&Value>) -> Result<HeaderMap, String> {
    let Some(value) = value else {
        return Ok(HeaderMap::new());
    };
    if value.is_null() {
        return Ok(HeaderMap::new());
    }
    let object = value
        .as_object()
        .ok_or_else(|| "headers must be an object of string values".to_string())?;
    let mut headers = HeaderMap::new();
    for (key, raw) in object {
        let text = raw
            .as_str()
            .ok_or_else(|| format!("headers.{key} must be a string"))?;
        let name = HeaderName::from_bytes(key.as_bytes()).map_err(|error| error.to_string())?;
        let value = HeaderValue::from_str(text).map_err(|error| error.to_string())?;
        headers.insert(name, value);
    }
    Ok(headers)
}

fn is_non_text_http_body(content_type: &str, body: &[u8]) -> bool {
    let ct = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if ct.is_empty() {
        return !looks_like_utf8_text(body);
    }
    if ct.starts_with("text/")
        || ct.starts_with("application/json")
        || ct.starts_with("application/ld+json")
        || ct.starts_with("application/xml")
        || ct.starts_with("application/xhtml+xml")
        || ct.starts_with("application/javascript")
        || ct.starts_with("application/x-www-form-urlencoded")
        || ct.starts_with("application/graphql")
        || ct.starts_with("application/problem+json")
        || ct.ends_with("+json")
        || ct.ends_with("+xml")
    {
        return false;
    }
    if ct.starts_with("image/")
        || ct.starts_with("audio/")
        || ct.starts_with("video/")
        || ct.starts_with("multipart/")
        || matches!(
            ct.as_str(),
            "application/octet-stream"
                | "application/pdf"
                | "application/zip"
                | "application/gzip"
                | "application/x-tar"
                | "application/protobuf"
                | "application/x-protobuf"
        )
    {
        return true;
    }
    if ct.starts_with("application/") {
        return !looks_like_utf8_text(body);
    }
    !looks_like_utf8_text(body)
}

fn looks_like_utf8_text(body: &[u8]) -> bool {
    if body.is_empty() {
        return true;
    }
    if body.contains(&0) {
        return false;
    }
    if std::str::from_utf8(body).is_err() {
        return false;
    }
    let sample = &body[..body.len().min(4096)];
    let bad = sample
        .iter()
        .filter(|byte| **byte < 0x09 || (**byte > 0x0d && **byte < 0x20))
        .count();
    bad * 20 <= sample.len()
}

#[async_trait]
impl ToolHandler for HttpRequestTool {
    fn name(&self) -> &str {
        "http_request"
    }
    fn describe(&self, arguments: &Value) -> String {
        let mut method = string_arg(arguments, "method").to_uppercase();
        if method.is_empty() {
            method = "GET".into();
        }
        let url = string_arg(arguments, "url");
        let trimmed = if url.chars().count() > 80 {
            format!("{}...", url.chars().take(80).collect::<String>())
        } else {
            url
        };
        format!("{method} {trimmed}")
    }
    fn approval_requirement(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        let host = url_request_host(arguments)?;
        host_requirement(&self.sandbox, context, &host)
    }
    fn schema(&self) -> Tool {
        tool_schema(
            "http_request",
            "Call an external HTTP/HTTPS API and return status + text body.\n\n- method: GET (default), HEAD, POST, PUT, PATCH, DELETE, OPTIONS.\n- url: HTTP/HTTPS URL (required). Private/local addresses are blocked (SSRF).\n- headers: optional string map (e.g. Authorization, Content-Type, Accept).\n- body: optional UTF-8 text body (JSON/XML/form-urlencoded). Binary and multipart uploads are not supported.\n- timeout_ms / max_chars: request timeout and response truncation.\n- Prefer this over exec_shell curl for REST APIs. Prefer web_fetch for reading web pages.\n- Non-text responses return Content-Type and byte length only (no base64).\n- HTTP URLs on port 80 are automatically upgraded to HTTPS.",
            json!({
                "type":"object",
                "properties":{
                    "method":{"type":"string","description":"HTTP method (default GET)","enum":["GET","HEAD","POST","PUT","PATCH","DELETE","OPTIONS"]},
                    "url":{"type":"string","description":"HTTP/HTTPS URL"},
                    "headers":{"type":"object","description":"Optional request headers (string values)","additionalProperties":{"type":"string"}},
                    "body":{"type":"string","description":"Optional UTF-8 request body"},
                    "timeout_ms":{"type":"integer","description":"Timeout in milliseconds (default 15000)"},
                    "max_chars":{"type":"integer","description":"Maximum response body characters (default 8000)"}
                },
                "required":["url"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        apply_context_grants(&self.sandbox, context);
        let raw_url = string_arg(&arguments, "url");
        if raw_url.is_empty() {
            return Err(RunError::Tool("url is required".into()));
        }
        let url = upgrade_to_https(&raw_url);
        let mut method = string_arg(&arguments, "method").to_uppercase();
        if method.is_empty() {
            method = "GET".into();
        }
        if !allowed_http_method(&method) {
            return Err(RunError::Tool(format!(
                "unsupported method \"{method}\" (allowed: GET HEAD POST PUT PATCH DELETE OPTIONS)"
            )));
        }
        let body = string_arg(&arguments, "body");
        if !body.is_empty() {
            if body.contains('\0') {
                return Err(RunError::Tool(
                    "body must be UTF-8 text without null bytes; binary payloads are not supported"
                        .into(),
                ));
            }
            if method == "GET" || method == "HEAD" {
                return Err(RunError::Tool(format!("body is not allowed for {method}")));
            }
        }
        let mut headers = parse_string_headers(arguments.get("headers")).map_err(RunError::Tool)?;
        let settings = load_settings(self.config.as_ref(), self.sandbox.as_ref());
        let timeout_ms = int_arg(&arguments, "timeout_ms")
            .filter(|value| *value > 0)
            .unwrap_or(settings.timeout_ms)
            .clamp(1, MAX_TIMEOUT_MS);
        let max_chars = int_arg(&arguments, "max_chars")
            .unwrap_or(8000)
            .clamp(100, 100_000) as usize;
        let opts = ClientOpts {
            timeout: Duration::from_millis(timeout_ms as u64),
            proxy: if settings.proxy.is_empty() {
                None
            } else {
                Some(settings.proxy.clone())
            },
            user_agent: settings.user_agent.clone(),
            skip_ssrf: self.skip_ssrf,
            skip_egress: network_skip_egress(self.skip_egress, &self.sandbox, context),
            egress: self.sandbox.clone(),
        };
        headers
            .entry(reqwest::header::USER_AGENT)
            .or_insert_with(|| {
                HeaderValue::from_str(opts.user_agent())
                    .unwrap_or_else(|_| HeaderValue::from_static(WEB_USER_AGENT))
            });
        headers.entry(reqwest::header::ACCEPT).or_insert_with(|| {
            HeaderValue::from_static(
                "application/json, text/plain, text/*, application/xml, */*;q=0.1",
            )
        });
        if !body.is_empty() && !headers.contains_key(CONTENT_TYPE) {
            let trimmed = body.trim();
            let content_type = if trimmed.starts_with('{') || trimmed.starts_with('[') {
                "application/json"
            } else {
                "text/plain; charset=utf-8"
            };
            headers.insert(CONTENT_TYPE, HeaderValue::from_static(content_type));
        }
        let body_bytes = if body.is_empty() {
            None
        } else {
            Some(body.into_bytes())
        };
        let response = send_request(&opts, &method, &url, headers, body_bytes)
            .await
            .map_err(RunError::Tool)?;
        let mut raw = response.body;
        if raw.len() > MAX_FETCH_BYTES {
            raw.truncate(MAX_FETCH_BYTES);
        }
        let content_type = response
            .headers
            .get(CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_string();
        let mut out = Map::new();
        out.insert("status".into(), json!(response.status));
        out.insert("status_text".into(), json!(response.status_text));
        out.insert("url".into(), json!(response.url));
        out.insert("content_type".into(), json!(content_type));
        out.insert("bytes".into(), json!(raw.len()));
        if is_non_text_http_body(&content_type, &raw) {
            out.insert("body".into(), json!(""));
            out.insert("truncated".into(), json!(true));
            out.insert(
                "message".into(),
                json!(format!(
                    "non-text response ({}, {} bytes); binary bodies are not returned",
                    if content_type.trim().is_empty() {
                        "unknown"
                    } else {
                        content_type.as_str()
                    },
                    raw.len()
                )),
            );
        } else {
            match String::from_utf8(raw.clone()) {
                Err(_) => {
                    out.insert("body".into(), json!(""));
                    out.insert("truncated".into(), json!(true));
                    out.insert(
                        "message".into(),
                        json!(format!(
                            "response is not valid UTF-8 ({} bytes); binary bodies are not returned",
                            raw.len()
                        )),
                    );
                }
                Ok(mut text) => {
                    let mut truncated = false;
                    if text.len() > max_chars {
                        let mut cut = max_chars;
                        while cut > 0 && !text.is_char_boundary(cut) {
                            cut -= 1;
                        }
                        text.truncate(cut);
                        truncated = true;
                    }
                    out.insert("body".into(), json!(text));
                    out.insert("truncated".into(), json!(truncated));
                }
            }
        }
        if let Some(location) = response
            .headers
            .get(LOCATION)
            .and_then(|value| value.to_str().ok())
            .filter(|value| !value.is_empty())
        {
            out.insert("location".into(), json!(location));
        }
        Ok(ToolResult {
            content: go_json_string(&Value::Object(out), true),
            parts: vec![],
            meta: Value::Null,
        })
    }
}

struct WebSearchTool {
    config: Option<ConfigManager>,
    sandbox: Option<SandboxRuntime>,
    skip_egress: bool,
}

#[derive(Clone, Debug)]
struct SearchEntry {
    title: String,
    url: String,
    snippet: String,
}

fn extract_search_query(arguments: &Value) -> String {
    for key in ["query", "q"] {
        let value = string_arg(arguments, key);
        if !value.is_empty() {
            return value;
        }
    }
    if let Some(items) = arguments.get("search_query").and_then(Value::as_array) {
        for item in items {
            for key in ["q", "query"] {
                let value = string_arg(item, key);
                if !value.is_empty() {
                    return value;
                }
            }
        }
    }
    String::new()
}

fn extract_query_param(raw: &str, key: &str) -> String {
    let Some((_, query)) = raw.split_once('?') else {
        return String::new();
    };
    for part in query.split('&') {
        if let Some((name, value)) = part.split_once('=') {
            if name == key {
                return percent_decode(value);
            }
        }
    }
    String::new()
}

fn percent_decode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(value) = u8::from_str_radix(
                std::str::from_utf8(&bytes[i + 1..i + 3]).unwrap_or("zz"),
                16,
            ) {
                out.push(value);
                i += 3;
                continue;
            }
        }
        if bytes[i] == b'+' {
            out.push(b' ');
        } else {
            out.push(bytes[i]);
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn normalize_duckduckgo_url(href: &str) -> String {
    let uddg = extract_query_param(href, "uddg");
    if !uddg.is_empty() {
        return uddg;
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if href.starts_with('/') {
        return format!("https://duckduckgo.com{href}");
    }
    href.to_string()
}

fn normalize_bing_url(href: &str) -> String {
    let href = decode_html_entities(href);
    let encoded = extract_query_param(&href, "u");
    if !encoded.is_empty() {
        let mut decoded = percent_decode(&encoded);
        if decoded.starts_with("a1") {
            decoded = decoded[2..].to_string();
        }
        let mut padded = decoded.replace('-', "+").replace('_', "/");
        while !padded.len().is_multiple_of(4) {
            padded.push('=');
        }
        if let Ok(raw) = base64::engine::general_purpose::STANDARD.decode(padded) {
            let text = String::from_utf8_lossy(&raw);
            if text.starts_with("http://") || text.starts_with("https://") {
                return text.into_owned();
            }
        }
    }
    if href.starts_with("//") {
        return format!("https:{href}");
    }
    if href.starts_with('/') {
        return format!("https://www.bing.com{href}");
    }
    href
}

fn parse_duckduckgo_results(html: &str, max: usize) -> Vec<SearchEntry> {
    let anchor_re =
        Regex::new(r#"(?is)<a[^>]*class="[^"]*result__a[^"]*"[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#)
            .unwrap();
    let snippet_re =
        Regex::new(r#"(?is)class="[^"]*result__snippet[^"]*"[^>]*>(.*?)</(?:a|div)>"#).unwrap();
    let matches: Vec<_> = anchor_re.captures_iter(html).collect();
    let mut results = Vec::new();
    for (index, caps) in matches.iter().enumerate() {
        if results.len() >= max {
            break;
        }
        let href = decode_html_entities(caps.get(1).map(|m| m.as_str()).unwrap_or(""));
        let title = normalize_text(&decode_html_entities(
            caps.get(2).map(|m| m.as_str()).unwrap_or(""),
        ));
        if href.is_empty() || title.is_empty() {
            continue;
        }
        let match_start = caps.get(0).map(|m| m.end()).unwrap_or(0);
        let next_start = matches
            .get(index + 1)
            .and_then(|next| next.get(0))
            .map(|m| m.start())
            .unwrap_or(html.len());
        let block = if match_start < next_start && next_start <= html.len() {
            &html[match_start..next_start]
        } else {
            ""
        };
        let snippet = snippet_re
            .captures(block)
            .and_then(|sc| sc.get(1))
            .map(|m| normalize_text(&decode_html_entities(m.as_str())))
            .unwrap_or_default();
        results.push(SearchEntry {
            title,
            url: normalize_duckduckgo_url(&href),
            snippet,
        });
    }
    results
}

fn parse_bing_results(html: &str, max: usize) -> Vec<SearchEntry> {
    let li_re = Regex::new(r#"(?is)<li[^>]*class="[^"]*b_algo[^"]*"[^>]*>(.*?)</li>"#).unwrap();
    let link_re = Regex::new(r#"(?is)<h2[^>]*>.*?<a[^>]*href="([^"]+)"[^>]*>(.*?)</a>"#).unwrap();
    let p_re = Regex::new(r#"(?is)<p[^>]*>(.*?)</p>"#).unwrap();
    let mut results = Vec::new();
    for caps in li_re.captures_iter(html) {
        if results.len() >= max {
            break;
        }
        let block = caps.get(1).map(|m| m.as_str()).unwrap_or("");
        let Some(link) = link_re.captures(block) else {
            continue;
        };
        let href = decode_html_entities(link.get(1).map(|m| m.as_str()).unwrap_or(""));
        let title = normalize_text(&decode_html_entities(
            link.get(2).map(|m| m.as_str()).unwrap_or(""),
        ));
        if href.is_empty() || title.is_empty() {
            continue;
        }
        let snippet = p_re
            .captures(block)
            .and_then(|pc| pc.get(1))
            .map(|m| normalize_text(&decode_html_entities(m.as_str())))
            .unwrap_or_default();
        results.push(SearchEntry {
            title,
            url: normalize_bing_url(&href),
            snippet,
        });
    }
    results
}

async fn search_duckduckgo(
    query: &str,
    max: usize,
    opts: &ClientOpts,
    base_url: &str,
    endpoint: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut url = Url::parse(if base_url.trim().is_empty() {
        endpoint
    } else {
        base_url.trim()
    })
    .map_err(|error| format!("invalid duckduckgo base_url: {error}"))?;
    url.query_pairs_mut().append_pair("q", query);
    let response = fetch_get(url.as_str(), opts).await?;
    if response.status != 200 {
        return Err(format!(
            "duckduckgo search failed: HTTP {}",
            response.status
        ));
    }
    let html = String::from_utf8_lossy(&response.body);
    let results = parse_duckduckgo_results(&html, max);
    if results.is_empty()
        && (html.contains("anomaly-modal")
            || html.contains("Unfortunately, bots use DuckDuckGo too"))
    {
        return Err("duckduckgo returned a bot challenge".into());
    }
    Ok(results)
}

async fn search_bing(
    query: &str,
    max: usize,
    opts: &ClientOpts,
    endpoint: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut url = Url::parse(endpoint).map_err(|error| error.to_string())?;
    url.query_pairs_mut()
        .append_pair("q", query)
        .append_pair("setmkt", "en-US")
        .append_pair("setlang", "en");
    let response = fetch_get(url.as_str(), opts).await?;
    if response.status != 200 {
        return Err(format!("bing search failed: HTTP {}", response.status));
    }
    let html = String::from_utf8_lossy(&response.body);
    Ok(parse_bing_results(&html, max))
}

fn first_string(map: &Value, keys: &[&str]) -> String {
    for key in keys {
        if let Some(value) = map.get(*key).and_then(Value::as_str) {
            let trimmed = value.trim();
            if !trimmed.is_empty() {
                return trimmed.to_string();
            }
        }
    }
    String::new()
}

fn entries_from_array(
    items: &[Value],
    title_keys: &[&str],
    url_keys: &[&str],
    snippet_keys: &[&str],
    max: usize,
) -> Vec<SearchEntry> {
    let mut results = Vec::new();
    for item in items {
        if results.len() >= max {
            break;
        }
        let title = first_string(item, title_keys);
        let url = first_string(item, url_keys);
        if title.is_empty() || url.is_empty() {
            continue;
        }
        results.push(SearchEntry {
            title,
            url,
            snippet: first_string(item, snippet_keys),
        });
    }
    results
}

async fn run_tavily_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
    region: &str,
) -> Result<(Vec<SearchEntry>, String), String> {
    if api_key.is_empty() {
        return Err("Tavily search requires an API key".into());
    }
    let mut payload = Map::new();
    payload.insert("api_key".into(), json!(api_key));
    payload.insert("query".into(), json!(query));
    payload.insert("search_depth".into(), json!("advanced"));
    payload.insert("include_answer".into(), json!(true));
    payload.insert("max_results".into(), json!(max));
    if !region.is_empty() {
        payload.insert("country".into(), json!(region));
    }
    let response = post_json(endpoint, &Value::Object(payload), &[], opts).await?;
    if response.status != 200 {
        return Err(format!(
            "Tavily search failed: HTTP {} — {}",
            response.status,
            truncate_error_body(&String::from_utf8_lossy(&response.body))
        ));
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Tavily response: {error}"))?;
    let mut results = Vec::new();
    if let Some(items) = parsed.get("results").and_then(Value::as_array) {
        for item in items {
            if results.len() >= max {
                break;
            }
            let title = first_string(item, &["title"]);
            let url = first_string(item, &["url"]);
            if title.is_empty() || url.is_empty() {
                continue;
            }
            let mut snippet = first_string(item, &["content"]);
            if snippet.is_empty() {
                snippet = first_string(item, &["snippet"]);
            }
            results.push(SearchEntry {
                title,
                url,
                snippet,
            });
        }
    }
    Ok((results, first_string(&parsed, &["answer"])))
}

async fn run_brave_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
    region: &str,
    language: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut key = api_key.to_string();
    if key.is_empty() {
        key = std::env::var("BRAVE_SEARCH_API_KEY").unwrap_or_default();
    }
    if key.is_empty() {
        key = std::env::var("BRAVE_API_KEY").unwrap_or_default();
    }
    if key.is_empty() {
        return Err("Brave search requires an API key".into());
    }
    let mut url = Url::parse(endpoint).map_err(|error| error.to_string())?;
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("q", query);
        pairs.append_pair("count", &max.to_string());
        if !region.is_empty() {
            pairs.append_pair("country", region);
        }
        if !language.is_empty() {
            pairs.append_pair("search_lang", language);
        }
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        "X-Subscription-Token",
        HeaderValue::from_str(&key).map_err(|error| error.to_string())?,
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(opts.user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static(WEB_USER_AGENT)),
    );
    let response = send_request(opts, "GET", url.as_str(), headers, None).await?;
    if response.status != 200 {
        let message = match response.status {
            401 | 403 => "Brave search API key rejected".to_string(),
            429 => "Brave search rate-limited".to_string(),
            _ => format!(
                "Brave search failed: HTTP {} — {}",
                response.status,
                truncate_error_body(&String::from_utf8_lossy(&response.body))
            ),
        };
        return Err(message);
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Brave response: {error}"))?;
    let items = parsed
        .pointer("/web/results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["title"],
        &["url"],
        &["description"],
        max,
    ))
}

async fn run_bocha_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
) -> Result<Vec<SearchEntry>, String> {
    if api_key.is_empty() {
        return Err("Bocha search requires an API key".into());
    }
    let payload = json!({"query": query, "freshness": "noLimit", "summary": true, "count": max});
    let response = post_json(
        endpoint,
        &payload,
        &[("Authorization", format!("Bearer {api_key}"))],
        opts,
    )
    .await?;
    if response.status != 200 {
        if response.status == 429 {
            return Err("Bocha search rate-limited".into());
        }
        return Err(format!(
            "Bocha search failed: HTTP {} — {}",
            response.status,
            truncate_error_body(&String::from_utf8_lossy(&response.body))
        ));
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Bocha response: {error}"))?;
    if let Some(code) = parsed.get("code").and_then(Value::as_f64) {
        if code != 0.0 && code != 200.0 {
            let msg = first_string(&parsed, &["msg", "message"]);
            return Err(format!(
                "Bocha search API error (code {}: {})",
                code as i64,
                if msg.is_empty() {
                    "unknown error".into()
                } else {
                    msg
                }
            ));
        }
    }
    let items = parsed
        .pointer("/data/webPages/value")
        .or_else(|| parsed.pointer("/data/pages"))
        .or_else(|| parsed.get("pages"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["name", "title"],
        &["url", "link"],
        &["summary", "snippet", "description"],
        max,
    ))
}

async fn run_metaso_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut key = api_key.to_string();
    if key.is_empty() {
        key = std::env::var("METASO_API_KEY").unwrap_or_default();
    }
    if key.is_empty() {
        return Err("Metaso search requires an API key".into());
    }
    let size = max.clamp(1, 100);
    let payload = json!({"q": query, "scope": "webpage", "size": size});
    let url = format!("{}/search", endpoint.trim_end_matches('/'));
    let response = post_json(
        &url,
        &payload,
        &[("Authorization", format!("Bearer {key}"))],
        opts,
    )
    .await?;
    if response.status != 200 {
        let message = match response.status {
            401 | 403 => "Metaso API key rejected".to_string(),
            429 => "Metaso rate-limited".to_string(),
            _ => format!("Metaso search failed: HTTP {}", response.status),
        };
        return Err(message);
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Metaso response: {error}"))?;
    if let Some(code) = parsed.get("code").and_then(Value::as_f64) {
        if code != 0.0 {
            let mut msg = first_string(&parsed, &["message"]);
            if msg.is_empty() {
                msg = match code as i64 {
                    3003 => "Metaso: daily search limit reached".into(),
                    2005 => "Metaso API key rejected".into(),
                    _ => "unknown error".into(),
                };
            }
            return Err(format!("Metaso API error (code {}: {msg})", code as i64));
        }
    }
    let items = parsed
        .get("webpages")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["title"],
        &["link", "url"],
        &["snippet", "summary"],
        size,
    ))
}

async fn run_searxng_search(
    query: &str,
    max: usize,
    opts: &ClientOpts,
    base_url: &str,
    language: &str,
) -> Result<Vec<SearchEntry>, String> {
    if base_url.trim().is_empty() {
        return Err("SearXNG search requires a configured base_url".into());
    }
    let mut url = Url::parse(base_url.trim())
        .map_err(|error| format!("invalid searxng base_url: {error}"))?;
    let path = url.path().trim_end_matches('/').to_string();
    if path.is_empty() {
        url.set_path("/search");
    } else if path != "/search" && !path.ends_with("/search") {
        url.set_path(&format!("{path}/search"));
    }
    {
        let mut pairs = url.query_pairs_mut();
        pairs.append_pair("q", query);
        pairs.append_pair("format", "json");
        if !language.is_empty() {
            pairs.append_pair("language", language);
        }
    }
    let mut headers = HeaderMap::new();
    headers.insert(
        reqwest::header::USER_AGENT,
        HeaderValue::from_str(opts.user_agent())
            .unwrap_or_else(|_| HeaderValue::from_static(WEB_USER_AGENT)),
    );
    headers.insert(
        reqwest::header::ACCEPT,
        HeaderValue::from_static("application/json"),
    );
    let response = send_request(opts, "GET", url.as_str(), headers, None).await?;
    if response.status != 200 {
        return Err(format!("SearXNG search failed: HTTP {}", response.status));
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse SearXNG response: {error}"))?;
    let items = parsed
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["title"],
        &["url"],
        &["content", "snippet"],
        max,
    ))
}

async fn run_baidu_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut key = api_key.to_string();
    if key.is_empty() {
        key = std::env::var("BAIDU_SEARCH_API_KEY").unwrap_or_default();
    }
    if key.is_empty() {
        return Err("Baidu search requires an API key".into());
    }
    let payload = json!({
        "messages": [{"role":"user","content":query}],
        "search_source": "baidu_search_v2",
        "resource_type_filter": [{"type":"web","top_k":max}]
    });
    let response = post_json(
        endpoint,
        &payload,
        &[("Authorization", format!("Bearer {key}"))],
        opts,
    )
    .await?;
    if response.status != 200 {
        let message = match response.status {
            401 | 403 => "Baidu search API key rejected".to_string(),
            429 => "Baidu search rate-limited".to_string(),
            _ => format!("Baidu search failed: HTTP {}", response.status),
        };
        return Err(message);
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Baidu response: {error}"))?;
    let code = parsed
        .get("error_code")
        .or_else(|| parsed.get("code"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if code != 0.0 {
        let mut msg = first_string(&parsed, &["error_msg", "message"]);
        if msg.is_empty() {
            msg = "unknown error".into();
        }
        return Err(format!(
            "Baidu search API error (code {}: {msg})",
            code as i64
        ));
    }
    let items = parsed
        .get("references")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["title", "name"],
        &["url", "link"],
        &["content", "snippet", "summary"],
        max,
    ))
}

fn extract_json_block(text: &str) -> String {
    let fence = "\x60\x60\x60";
    if let Some(start) = text.find(&format!("{fence}json")) {
        let inner = &text[start + fence.len() + 4..];
        if let Some(end) = inner.find(fence) {
            return inner[..end].trim().to_string();
        }
    }
    if let Some(start) = text.find('{') {
        if let Some(end) = text.rfind('}') {
            if end >= start {
                return text[start..=end].to_string();
            }
        }
    }
    String::new()
}

async fn run_volcengine_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut key = api_key.to_string();
    for env_key in [
        "VOLCENGINE_API_KEY",
        "VOLCENGINE_ARK_API_KEY",
        "ARK_API_KEY",
    ] {
        if !key.is_empty() {
            break;
        }
        key = std::env::var(env_key).unwrap_or_default();
    }
    if key.is_empty() {
        return Err("Volcengine search requires an API key".into());
    }
    let schema = "{\"results\":[{\"title\":\"...\",\"url\":\"https://...\",\"snippet\":\"...\"}]}";
    let prompt = format!(
        "Search the web for: {query}\n\nCRITICAL: Respond ONLY with a valid JSON object. No markdown, no explanation.\nSchema: {schema}\n- results: 1-{max} most relevant pages\n- title: page title (required)\n- url: full URL starting with https:// (required)\n- snippet: 1-2 sentence factual summary (required)\n- If zero results: {{\"results\":[]}}\n- Your entire response must be valid, parseable JSON."
    );
    let payload = json!({
        "model": "doubao-seed-2-0-lite-260428",
        "stream": false,
        "tools": [{"type": "web_search"}],
        "input": [{"role":"user","content":[{"type":"input_text","text":prompt}]}]
    });
    let mut last_error = String::new();
    for attempt in 0..3 {
        if attempt > 0 {
            tokio::time::sleep(Duration::from_secs(1 << (attempt - 1))).await;
        }
        let response = match post_json(
            endpoint,
            &payload,
            &[("Authorization", format!("Bearer {key}"))],
            opts,
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                last_error = error;
                continue;
            }
        };
        if response.status != 200 {
            return Err(format!(
                "Volcengine search failed: HTTP {} — {}",
                response.status,
                truncate_error_body(&String::from_utf8_lossy(&response.body))
            ));
        }
        let parsed: Value = serde_json::from_slice(&response.body)
            .map_err(|error| format!("failed to parse Volcengine response: {error}"))?;
        if let Some(err) = parsed.get("error") {
            return Err(format!(
                "Volcengine API error (code {}: {})",
                err.get("code").and_then(Value::as_str).unwrap_or("unknown"),
                err.get("message")
                    .and_then(Value::as_str)
                    .unwrap_or("no details")
            ));
        }
        let mut text = String::new();
        if let Some(output) = parsed.get("output").and_then(Value::as_array) {
            for item in output.iter().rev() {
                if item.get("type").and_then(Value::as_str) != Some("message") {
                    continue;
                }
                if let Some(content) = item.get("content").and_then(Value::as_array) {
                    for part in content {
                        if let Some(value) = part.get("text").and_then(Value::as_str) {
                            text = value.to_string();
                            break;
                        }
                    }
                }
                if !text.is_empty() {
                    break;
                }
            }
        }
        if text.is_empty() {
            return Err("Volcengine response contains no output text".into());
        }
        let json_text = extract_json_block(&text);
        let raw = if json_text.is_empty() {
            text.as_str()
        } else {
            json_text.as_str()
        };
        let parsed_results: Value = serde_json::from_str(raw).unwrap_or(Value::Null);
        let items = parsed_results
            .get("results")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        return Ok(entries_from_array(
            &items,
            &["title"],
            &["url"],
            &["snippet"],
            max,
        ));
    }
    Err(format!("Volcengine search request failed: {last_error}"))
}

async fn run_sofya_search(
    endpoint: &str,
    query: &str,
    max: usize,
    opts: &ClientOpts,
    api_key: &str,
) -> Result<Vec<SearchEntry>, String> {
    let mut key = api_key.to_string();
    if key.is_empty() {
        key = std::env::var("SOFYA_API_KEY").unwrap_or_default();
    }
    if key.is_empty() {
        return Err("Sofya search requires an API key".into());
    }
    let payload = json!({"query": query, "max_results": max});
    let response = post_json(
        endpoint,
        &payload,
        &[("Authorization", format!("Bearer {key}"))],
        opts,
    )
    .await?;
    if response.status != 200 {
        return Err(format!(
            "Sofya search failed: HTTP {} — {}",
            response.status,
            truncate_error_body(&String::from_utf8_lossy(&response.body))
        ));
    }
    let parsed: Value = serde_json::from_slice(&response.body)
        .map_err(|error| format!("failed to parse Sofya response: {error}"))?;
    let items = parsed
        .get("results")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(entries_from_array(
        &items,
        &["title"],
        &["url"],
        &["content", "description"],
        max,
    ))
}

fn is_api_search_provider(provider: &str) -> bool {
    matches!(
        provider,
        "tavily" | "bocha" | "metaso" | "searxng" | "baidu" | "volcengine" | "sofya" | "brave"
    )
}

async fn duckduckgo_with_bing_fallback(
    query: &str,
    max: usize,
    opts: &ClientOpts,
    base_url: &str,
) -> Result<(Vec<SearchEntry>, String), String> {
    let ddg = search_duckduckgo(query, max, opts, base_url, DUCKDUCKGO_ENDPOINT).await;
    match ddg {
        Ok(results) if !results.is_empty() => {
            let source = if base_url.is_empty() {
                "duckduckgo".into()
            } else {
                Url::parse(base_url)
                    .ok()
                    .and_then(|url| {
                        let host = url.host_str()?;
                        let host = if host.contains(':') && !host.starts_with('[') {
                            format!("[{host}]")
                        } else {
                            host.to_string()
                        };
                        Some(match url.port() {
                            Some(port) => format!("{host}:{port}"),
                            None => host,
                        })
                    })
                    .unwrap_or_else(|| "duckduckgo".into())
            };
            Ok((results, source))
        }
        Ok(empty) => {
            let fallback = search_bing(query, max, opts, "https://www.bing.com/search").await;
            if let Ok(results) = fallback {
                if !results.is_empty() {
                    return Ok((results, "bing".into()));
                }
            }
            Ok((empty, "duckduckgo".into()))
        }
        Err(error) => {
            let fallback = search_bing(query, max, opts, "https://www.bing.com/search").await;
            if let Ok(results) = fallback {
                if !results.is_empty() {
                    return Ok((results, "bing".into()));
                }
            }
            Err(error)
        }
    }
}

async fn run_provider(
    settings: &WebSettings,
    opts: &ClientOpts,
    query: &str,
    max: usize,
    region: &str,
    language: &str,
) -> Result<(Vec<SearchEntry>, String, String), String> {
    let provider = if settings.provider.is_empty() {
        "duckduckgo"
    } else {
        settings.provider.as_str()
    };
    let base_url = settings.base_url.as_str();
    let api_key = settings.api_key.as_str();
    match provider {
        "tavily" => {
            let (results, answer) =
                run_tavily_search(TAVILY_ENDPOINT, query, max, opts, api_key, region).await?;
            Ok((results, "tavily".into(), answer))
        }
        "bocha" => Ok((
            run_bocha_search(BOCHA_ENDPOINT, query, max, opts, api_key).await?,
            "bocha".into(),
            String::new(),
        )),
        "metaso" => Ok((
            run_metaso_search(METASO_ENDPOINT, query, max, opts, api_key).await?,
            "metaso".into(),
            String::new(),
        )),
        "searxng" => Ok((
            run_searxng_search(query, max, opts, base_url, language).await?,
            "searxng".into(),
            String::new(),
        )),
        "baidu" => Ok((
            run_baidu_search(BAIDU_ENDPOINT, query, max, opts, api_key).await?,
            "baidu".into(),
            String::new(),
        )),
        "volcengine" => Ok((
            run_volcengine_search(VOLCENGINE_ENDPOINT, query, max, opts, api_key).await?,
            "volcengine".into(),
            String::new(),
        )),
        "sofya" => Ok((
            run_sofya_search(SOFYA_ENDPOINT, query, max, opts, api_key).await?,
            "sofya".into(),
            String::new(),
        )),
        "brave" => Ok((
            run_brave_search(BRAVE_ENDPOINT, query, max, opts, api_key, region, language).await?,
            "brave".into(),
            String::new(),
        )),
        "bing" => {
            let mut results = search_bing(query, max, opts, "https://www.bing.com/search").await?;
            let mut source = "bing".to_string();
            if results.is_empty() {
                if let Ok(fallback) =
                    search_duckduckgo(query, max, opts, "", DUCKDUCKGO_ENDPOINT).await
                {
                    if !fallback.is_empty() {
                        results = fallback;
                        source = "duckduckgo".into();
                    }
                }
            }
            Ok((results, source, String::new()))
        }
        _ => {
            let (results, source) =
                duckduckgo_with_bing_fallback(query, max, opts, base_url).await?;
            Ok((results, source, String::new()))
        }
    }
}

#[async_trait]
impl ToolHandler for WebSearchTool {
    fn name(&self) -> &str {
        "web_search"
    }
    fn describe(&self, arguments: &Value) -> String {
        let query = extract_search_query(arguments);
        if query.chars().count() > 80 {
            format!("{}...", query.chars().take(80).collect::<String>())
        } else {
            query
        }
    }
    fn approval_requirement(
        &self,
        arguments: &Value,
        context: &ToolContext,
    ) -> Option<ToolApprovalRequirement> {
        if extract_search_query(arguments).is_empty() {
            return None;
        }
        let settings = load_settings(self.config.as_ref(), self.sandbox.as_ref());
        let host = search_provider_host(&settings)?;
        host_requirement(&self.sandbox, context, &host)
    }
    fn schema(&self) -> Tool {
        tool_schema(
            "web_search",
            "Search the web and return ranked results with URLs and snippets.\n\n- query: search query string (required).\n- max_results: result count (default 5, max 10).\n- timeout_ms: timeout in milliseconds (default 15000, max 60000).\n- region / language: optional locale hints (honored by Brave, Tavily, SearXNG when set).\n- Use for accessing current events, latest docs, or best practices beyond your knowledge cutoff.\n- Results include title, URL, and snippet for each match.\n- Provider is configurable (DuckDuckGo default; also supports Bing, Brave, Tavily, SearXNG, Baidu, Volcengine, Sofya, Metaso, Bocha).",
            json!({
                "type":"object",
                "properties":{
                    "query":{"type":"string","description":"Search query"},
                    "q":{"type":"string","description":"Search query alias"},
                    "max_results":{"type":"integer","description":"Maximum number of results (default 5, max 10)"},
                    "timeout_ms":{"type":"integer","description":"Timeout in milliseconds (default 15000, max 60000)"},
                    "region":{"type":"string","description":"Optional region/country code (e.g. us, cn)"},
                    "language":{"type":"string","description":"Optional language code (e.g. en, zh)"}
                },
                "required":["query"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        apply_context_grants(&self.sandbox, context);
        let query = extract_search_query(&arguments);
        if query.is_empty() {
            return Err(RunError::Tool("query is required".into()));
        }
        let settings = load_settings(self.config.as_ref(), self.sandbox.as_ref());
        let max = int_arg(&arguments, "max_results")
            .unwrap_or(settings.max_results)
            .clamp(1, 10) as usize;
        let timeout_ms = int_arg(&arguments, "timeout_ms")
            .filter(|value| *value > 0)
            .unwrap_or(settings.timeout_ms)
            .clamp(1000, MAX_TIMEOUT_MS);
        let region = string_arg(&arguments, "region");
        let language = string_arg(&arguments, "language");
        let opts = ClientOpts {
            timeout: Duration::from_millis(timeout_ms as u64),
            proxy: if settings.proxy.is_empty() {
                None
            } else {
                Some(settings.proxy.clone())
            },
            user_agent: settings.user_agent.clone(),
            skip_ssrf: true,
            skip_egress: network_skip_egress(self.skip_egress, &self.sandbox, context),
            egress: self.sandbox.clone(),
        };
        if !settings.base_url.is_empty()
            && settings.provider != "duckduckgo"
            && settings.provider != "searxng"
        {
            return Err(RunError::Tool(
                "base_url is only supported with provider \"duckduckgo\" or \"searxng\"".into(),
            ));
        }
        let mut outcome = run_provider(&settings, &opts, &query, max, &region, &language).await;
        if (outcome.is_err() || matches!(&outcome, Ok((results, _, _)) if results.is_empty()))
            && settings.html_fallback
            && is_api_search_provider(&settings.provider)
        {
            if let Ok((results, source)) =
                duckduckgo_with_bing_fallback(&query, max, &opts, &settings.base_url).await
            {
                if !results.is_empty() {
                    let answer = match &outcome {
                        Ok((_, _, answer)) if !answer.is_empty() => answer.clone(),
                        _ => {
                            "Fell back to HTML search after primary provider returned no usable results"
                                .into()
                        }
                    };
                    outcome = Ok((results, source, answer));
                }
            }
        }
        let (results, source, answer) = outcome.map_err(RunError::Tool)?;
        let mut message = if results.is_empty() {
            "No results found".to_string()
        } else {
            format!("Found {} result(s)", results.len())
        };
        if !answer.is_empty() {
            message = answer;
        }
        let results_value: Vec<Value> = results
            .iter()
            .map(|entry| json!({"title": entry.title, "url": entry.url, "snippet": entry.snippet}))
            .collect();
        let out = json!({
            "query": query,
            "source": source,
            "count": results.len(),
            "message": message,
            "results": results_value
        });
        Ok(ToolResult {
            content: go_json_string(&out, false),
            parts: vec![],
            meta: Value::Null,
        })
    }
}

struct SleepTool;

#[async_trait]
impl ToolHandler for SleepTool {
    fn name(&self) -> &str {
        "sleep"
    }
    fn describe(&self, arguments: &Value) -> String {
        let seconds = arguments
            .get("seconds")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        format!("{seconds} s")
    }
    fn schema(&self) -> Tool {
        tool_schema(
            "sleep",
            "Pause execution for a specified number of seconds. Use this to:\n- Wait between API calls to respect rate limits\n- Poll for async operation completion (e.g. build, deploy, external task)\n- Add backoff delay after errors before retrying\n\nConstraints:\n- Maximum: 300 seconds (5 minutes). Longer values will be truncated.\n- Interruptible: if the session is cancelled, sleep stops immediately.\n- Do NOT use sleep as a substitute for proper async handling.",
            json!({
                "type":"object",
                "properties":{"seconds":{"type":"integer","description":"Number of seconds to sleep (1-300)"}},
                "required":["seconds"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        _context: &ToolContext,
        cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let seconds = arguments
            .get("seconds")
            .and_then(Value::as_u64)
            .ok_or_else(|| RunError::Tool("seconds is required and must be an integer".into()))?
            .clamp(1, MAX_SLEEP_SECONDS);
        let start = std::time::Instant::now();
        tokio::select! {
            _ = tokio::time::sleep(Duration::from_secs(seconds)) => Ok(ToolResult {
                content: format!("Slept for {seconds} second(s)."),
                parts: vec![],
                meta: Value::Null,
            }),
            _ = cancellation.cancelled() => Err(RunError::Tool(format!(
                "Sleep interrupted after {} second(s): session cancelled.",
                start.elapsed().as_secs()
            ))),
        }
    }
}

struct ReadImageTool {
    config: Option<ConfigManager>,
}

fn detect_image_mime(data: &[u8]) -> &'static str {
    if data.len() >= 8 && &data[..8] == b"\x89PNG\r\n\x1a\n" {
        "image/png"
    } else if data.len() >= 3 && data[..3] == [0xff, 0xd8, 0xff] {
        "image/jpeg"
    } else if data.len() >= 6 && (&data[..6] == b"GIF87a" || &data[..6] == b"GIF89a") {
        "image/gif"
    } else if data.len() >= 12 && &data[..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        "image/webp"
    } else {
        ""
    }
}

fn image_dimensions(data: &[u8], mime: &str) -> (u32, u32) {
    match mime {
        "image/png" if data.len() >= 24 => {
            let width = u32::from_be_bytes([data[16], data[17], data[18], data[19]]);
            let height = u32::from_be_bytes([data[20], data[21], data[22], data[23]]);
            (width, height)
        }
        "image/gif" if data.len() >= 10 => {
            let width = u16::from_le_bytes([data[6], data[7]]) as u32;
            let height = u16::from_le_bytes([data[8], data[9]]) as u32;
            (width, height)
        }
        "image/jpeg" => jpeg_dimensions(data),
        _ => (0, 0),
    }
}

fn jpeg_dimensions(data: &[u8]) -> (u32, u32) {
    let mut i = 2usize;
    while i + 9 < data.len() {
        if data[i] != 0xff {
            i += 1;
            continue;
        }
        let marker = data[i + 1];
        i += 2;
        if marker == 0xd8 || marker == 0xd9 || (0xd0..=0xd7).contains(&marker) {
            continue;
        }
        if i + 2 > data.len() {
            break;
        }
        let len = u16::from_be_bytes([data[i], data[i + 1]]) as usize;
        if matches!(
            marker,
            0xc0 | 0xc1
                | 0xc2
                | 0xc3
                | 0xc5
                | 0xc6
                | 0xc7
                | 0xc9
                | 0xca
                | 0xcb
                | 0xcd
                | 0xce
                | 0xcf
        ) && i + 7 < data.len()
        {
            let height = u16::from_be_bytes([data[i + 3], data[i + 4]]) as u32;
            let width = u16::from_be_bytes([data[i + 5], data[i + 6]]) as u32;
            return (width, height);
        }
        if len < 2 {
            break;
        }
        i += len;
    }
    (0, 0)
}

#[async_trait]
impl ToolHandler for ReadImageTool {
    fn name(&self) -> &str {
        "read_image"
    }
    fn describe(&self, arguments: &Value) -> String {
        let path = string_arg(arguments, "path");
        if path.is_empty() {
            "read_image".into()
        } else {
            format!("read_image {path}")
        }
    }
    fn schema(&self) -> Tool {
        tool_schema(
            "read_image",
            "Reads an image file (PNG, JPEG, GIF, WebP) from the local filesystem and returns it to the model for visual analysis.\n\n**Important**: All paths are relative to the project root directory. Use relative paths like 'docs/screenshot.png' instead of absolute paths.\n\n- Only use this when you actually need to SEE the image (visual inspection, screenshots, UI mockups, charts).\n- Not for reading text files — use read_file for text.\n- Files larger than 20 MB are refused; resize or crop externally if needed.\n- The current model must accept image input.",
            json!({
                "type":"object",
                "properties":{"path":{"type":"string","description":"Relative image file path from project root (e.g., 'docs/screenshot.png')"}},
                "required":["path"]
            }),
        )
    }
    async fn execute(
        &self,
        arguments: Value,
        context: &ToolContext,
        _cancellation: CancellationToken,
    ) -> Result<ToolResult, RunError> {
        let path = string_arg(&arguments, "path");
        if path.is_empty() {
            return Err(RunError::Tool("path is required".into()));
        }
        if let Some(config) = &self.config {
            if !context.model_id.trim().is_empty()
                && !model_supports_image(&config.registry(), context)
            {
                return Err(RunError::Tool(format!(
                    "the current model ({}) does not accept image input — read_image is unavailable",
                    context.model_ref()
                )));
            }
        }
        let workspace = context.require_workspace().map_err(RunError::Tool)?;
        let resolved = workspace
            .resolve_path(&path, false)
            .map_err(RunError::Tool)?;
        let metadata = tokio::fs::metadata(&resolved)
            .await
            .map_err(|error| RunError::Tool(format!("cannot read image \"{path}\": {error}")))?;
        if metadata.is_dir() {
            return Err(RunError::Tool(format!(
                "\"{path}\" is a directory, not an image file"
            )));
        }
        if metadata.len() > MAX_IMAGE_BYTES {
            return Err(RunError::Tool(format!(
                "image \"{path}\" is {} bytes — larger than the {} MB read_image cap. Resize it externally and retry",
                metadata.len(),
                MAX_IMAGE_BYTES / (1024 * 1024)
            )));
        }
        let data = tokio::fs::read(&resolved)
            .await
            .map_err(|error| RunError::Tool(format!("cannot read image \"{path}\": {error}")))?;
        let mime = detect_image_mime(&data);
        if mime.is_empty() {
            return Err(RunError::Tool(format!(
                "\"{path}\" is not a supported image (PNG, JPEG, GIF, WebP)"
            )));
        }
        let (width, height) = image_dimensions(&data, mime);
        let desc = if width > 0 {
            format!(
                "Read image \"{path}\" ({width}x{height}, {} bytes, {mime})",
                data.len()
            )
        } else {
            format!("Read image \"{path}\" ({} bytes, {mime})", data.len())
        };
        let encoded = base64::engine::general_purpose::STANDARD.encode(&data);
        Ok(ToolResult {
            content: desc,
            parts: vec![ContentPart::Image {
                image: ImageSource::Base64 {
                    media_type: mime.to_string(),
                    data: encoded,
                },
            }],
            meta: json!({
                "path": path,
                "mime_type": mime,
                "width": width,
                "height": height,
                "bytes": data.len(),
                "op": "read_image"
            }),
        })
    }
}

fn register_descriptor(
    agent: &EmbeddedAgent,
    id: &str,
    description: &str,
    risk: &str,
    kind: agent_core::ToolKind,
    access: Vec<agent_core::ToolAccess>,
    handler: Arc<dyn ToolHandler>,
) -> Result<(), AgentError> {
    crate::tool_schemas::register_tool(
        agent,
        agent_tool_registry::ToolDescriptor {
            id: id.into(),
            name: id.into(),
            description: description.into(),
            parameters: handler.schema().parameters,
            risk_level: risk.into(),
            kind,
            access,
            trust: agent_core::ToolTrust::TrustedLocal,
            executor_url: format!("local://{id}"),
            scope: String::new(),
            version: 1,
            enabled: true,
            source: "builtin".into(),
        },
        handler,
    )?;
    Ok(())
}

pub fn web_tool_ids() -> Vec<String> {
    [
        "web_fetch",
        "web_search",
        "http_request",
        "sleep",
        "read_image",
    ]
    .into_iter()
    .map(String::from)
    .collect()
}

pub fn register_web_tools(
    agent: &EmbeddedAgent,
    config: ConfigManager,
    sandbox: SandboxRuntime,
) -> Result<(), AgentError> {
    register_web_tools_with_browser(agent, config, sandbox, None)
}

pub fn register_web_tools_with_browser(
    agent: &EmbeddedAgent,
    config: ConfigManager,
    sandbox: SandboxRuntime,
    browser: Option<crate::browser::BrowserManager>,
) -> Result<(), AgentError> {
    register_descriptor(
        agent,
        "web_fetch",
        "Fetch web pages and return readable text or JSON",
        "low",
        agent_core::ToolKind::Read,
        vec![agent_core::ToolAccess::NetworkRead],
        Arc::new(WebFetchTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            browser,
            skip_ssrf: false,
            skip_egress: false,
        }),
    )?;
    register_descriptor(
        agent,
        "web_search",
        "Search the web with configurable providers",
        "low",
        agent_core::ToolKind::Read,
        vec![agent_core::ToolAccess::NetworkRead],
        Arc::new(WebSearchTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            skip_egress: false,
        }),
    )?;
    register_descriptor(
        agent,
        "http_request",
        "Call an external HTTP/HTTPS API",
        "medium",
        agent_core::ToolKind::External,
        vec![
            agent_core::ToolAccess::NetworkRead,
            agent_core::ToolAccess::NetworkWrite,
            agent_core::ToolAccess::ExternalState,
        ],
        Arc::new(HttpRequestTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox),
            skip_ssrf: false,
            skip_egress: false,
        }),
    )?;
    register_descriptor(
        agent,
        "sleep",
        "Pause execution for a specified number of seconds",
        "low",
        agent_core::ToolKind::Utility,
        vec![],
        Arc::new(SleepTool),
    )?;
    register_descriptor(
        agent,
        "read_image",
        "Read an image file and return it as a multimodal part",
        "low",
        agent_core::ToolKind::Read,
        vec![agent_core::ToolAccess::FilesystemRead],
        Arc::new(ReadImageTool {
            config: Some(config),
        }),
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_context() -> ToolContext {
        ToolContext::default()
    }

    #[test]
    fn url_and_ssrf_helpers_match_go_rules() {
        assert!(validate_url("https://example.com/a").is_ok());
        assert!(validate_url("ftp://example.com").is_err());
        assert!(validate_url("https://").is_err());
        assert!(upgrade_to_https("http://example.com/a").starts_with("https://example.com/a"));
        assert_eq!(
            upgrade_to_https("http://example.com:8080/a"),
            "http://example.com:8080/a"
        );
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.10".parse().unwrap()));
        assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(is_public_ip("8.8.8.8".parse().unwrap()));
        assert!(
            strip_html_tags("<p>Hello <script>var x=1;</script> world</p>")
                .contains("Hello  world")
        );
        assert_eq!(normalize_text("  a &amp; b   <b>c</b> "), "a & b c");
        assert_eq!(
            decode_html_entities("a &amp; b &#39; c &copy;"),
            "a & b ' c \u{00A9}"
        );
    }

    #[test]
    fn html_extraction_detects_spa_and_parses_results() {
        let html =
            "<html><head><title>Example</title>\n</head><body><p>Hello <b>world</b></p></body></html>";
        let (text, extractor, title, spa) = extract_page_content(html);
        assert_eq!(text, "Hello world");
        assert_eq!(extractor, "readability");
        assert_eq!(title, "Example");
        assert!(!spa);
        let fallback_html =
            "<html><head><title>Shell</title></head><body><div id=\"root\"></div></body></html>";
        let (text, extractor, title, spa) = extract_page_content(fallback_html);
        assert_eq!(text, "Shell");
        assert_eq!(extractor, "html");
        assert_eq!(title, "");
        assert!(spa);
        let spa_html = "<html><head><script src=a></script><script src=b></script><script src=c></script></head><body><div id=\"root\"></div></body></html>";
        let (_, _, _, spa) = extract_page_content(spa_html);
        assert!(spa);

        let ddg = r#"<div class="result"><a class="result__a" href="//duckduckgo.com/l/?uddg=https%3A%2F%2Fexample.com%2Fa">Example</a><a class="result__snippet">Snippet text</a></div>"#;
        let results = parse_duckduckgo_results(ddg, 5);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].title, "Example");
        assert_eq!(results[0].url, "https://example.com/a");
        assert_eq!(results[0].snippet, "Snippet text");

        let bing = r#"<li class="b_algo"><h2><a href="https://example.com/b">Bing Result</a></h2><p>Bing snippet</p></li>"#;
        let results = parse_bing_results(bing, 5);
        assert_eq!(results.len(), 1);
        assert_eq!(results[0].url, "https://example.com/b");
        assert_eq!(results[0].snippet, "Bing snippet");
    }

    #[tokio::test]
    async fn verify_target_blocks_private_addresses() {
        let opts = ClientOpts {
            timeout: Duration::from_secs(5),
            proxy: None,
            user_agent: String::new(),
            skip_ssrf: false,
            skip_egress: true,
            egress: None,
        };
        assert!(verify_target("http://127.0.0.1:9/", &opts).await.is_err());
        assert!(verify_target("http://localhost:9/", &opts).await.is_err());
    }

    #[tokio::test]
    async fn http_request_web_fetch_and_search_against_mock_server() {
        use wiremock::matchers::{method, path as mock_path, query_param};
        use wiremock::{Mock, MockServer, ResponseTemplate};

        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(mock_path("/json"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "application/json")
                    .set_body_string(r#"{"ok":true}"#),
            )
            .mount(&server)
            .await;
        Mock::given(method("POST"))
            .and(mock_path("/echo"))
            .respond_with(|request: &wiremock::Request| {
                let body = String::from_utf8_lossy(&request.body).into_owned();
                let header = request
                    .headers
                    .get("x-test")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/plain")
                    .set_body_string(format!("{header}:{body}"))
            })
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(mock_path("/page"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/html")
                    .set_body_string(
                        "<html><head><title>Page</title></head><body><p>Read me</p></body></html>",
                    ),
            )
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(mock_path("/ddg"))
            .and(query_param("q", "rust"))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("content-type", "text/html")
                    .set_body_string(
                        r#"<a class="result__a" href="https://example.com/rust">Rust</a><a class="result__snippet">Fast</a>"#,
                    ),
            )
            .mount(&server)
            .await;

        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_config(&json!({"search": {
                "provider": "duckduckgo",
                "baseUrl": format!("{}/ddg", server.uri()),
                "apiKey": "",
                "timeoutMs": 5000,
                "maxResults": 5
            }}))
            .unwrap();
        let sandbox = SandboxRuntime::new(config.clone());

        let http = HttpRequestTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            skip_ssrf: true,
            skip_egress: true,
        };
        let result = http
            .execute(
                json!({"url": format!("{}/json", server.uri())}),
                &test_context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(value["status"], 200);
        assert_eq!(value["body"], r#"{"ok":true}"#);

        let result = http
            .execute(
                json!({
                    "url": format!("{}/echo", server.uri()),
                    "method": "POST",
                    "headers": {"X-Test": "yes"},
                    "body": "payload"
                }),
                &test_context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(value["body"], "yes:payload");

        let fetch = WebFetchTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            browser: None,
            skip_ssrf: true,
            skip_egress: true,
        };
        let result = fetch
            .execute(
                json!({"url": format!("{}/page", server.uri())}),
                &test_context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(value["status"], 200);
        assert!(value["content"].as_str().unwrap().contains("Read me"));
        assert_eq!(value["title"], "Page");

        let search = WebSearchTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            skip_egress: true,
        };
        let result = search
            .execute(
                json!({"query": "rust", "max_results": 3}),
                &test_context(),
                CancellationToken::new(),
            )
            .await
            .unwrap();
        let value: Value = serde_json::from_str(&result.content).unwrap();
        assert_eq!(
            value["source"],
            format!("127.0.0.1:{}", server.address().port())
        );
        assert_eq!(value["count"], 1);
        assert_eq!(value["results"][0]["url"], "https://example.com/rust");

        let sleep = SleepTool;
        let cancellation = CancellationToken::new();
        cancellation.cancel();
        let error = sleep
            .execute(json!({"seconds": 60}), &test_context(), cancellation)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("Sleep interrupted"));
    }

    #[tokio::test]
    async fn read_image_returns_parts_and_metadata() {
        use crate::product::ProductStore;
        use crate::project::{CreateProjectRequest, ProjectManager, WorkWorkspaceResolver};
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Images".into(),
                directory: "images".into(),
            })
            .unwrap();
        let png = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 2, 0, 0, 0, 3, 8, 2, 0, 0, 0,
        ];
        projects
            .write_file_bytes(&project.id, "shot.png", &png)
            .unwrap();
        let context = ToolContext {
            project_id: project.id.clone(),
            workspace: WorkWorkspaceResolver::new(projects.clone())
                .workspace_for_project(&project.id),
            ..Default::default()
        };
        let handler = ReadImageTool { config: None };
        let result = handler
            .execute(
                json!({"path": "shot.png"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("2x3"));
        assert_eq!(result.meta["mime_type"], "image/png");
        assert_eq!(result.meta["width"], 2);
        assert_eq!(result.meta["height"], 3);
        assert_eq!(result.parts.len(), 1);
        let error = handler
            .execute(
                json!({"path": "../escape.png"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("path") || error.to_string().contains("outside"));
    }
    #[test]
    fn web_tools_require_network_approval_by_sandbox_policy() {
        let temp = tempfile::tempdir().unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        let sandbox = SandboxRuntime::new(config.clone());
        let tool = WebFetchTool {
            config: Some(config.clone()),
            sandbox: Some(sandbox.clone()),
            browser: None,
            skip_ssrf: false,
            skip_egress: false,
        };
        let context = ToolContext::default();
        let requirement = tool
            .approval_requirement(&json!({"url": "https://example.com/a"}), &context)
            .unwrap();
        assert_eq!(requirement.reason, "network");
        assert!(requirement.domain.is_empty());

        config
            .update_config(&json!({"runtime": {"sandbox": {
                "enabled": true,
                "mode": "workspace-write",
                "network": "allowlist",
                "allowlistDomains": ["allowed.example"]
            }}}))
            .unwrap();
        assert!(tool
            .approval_requirement(&json!({"url": "https://allowed.example/a"}), &context)
            .is_none());
        let requirement = tool
            .approval_requirement(&json!({"url": "https://denied.example/a"}), &context)
            .unwrap();
        assert_eq!(requirement.reason, "network_domain");
        assert_eq!(requirement.domain, "denied.example");

        config
            .update_config(&json!({"runtime": {"sandbox": {
                "enabled": true,
                "mode": "workspace-write",
                "network": "allow",
                "allowlistDomains": []
            }}}))
            .unwrap();
        assert!(tool
            .approval_requirement(&json!({"url": "https://anything.example/a"}), &context)
            .is_none());
    }
    #[tokio::test]
    async fn read_image_enforces_model_vision_capability() {
        use crate::product::ProductStore;
        use crate::project::{CreateProjectRequest, ProjectManager, WorkWorkspaceResolver};
        let temp = tempfile::tempdir().unwrap();
        let store = Arc::new(ProductStore::in_memory().unwrap());
        let projects = ProjectManager::new(store, temp.path());
        let project = projects
            .create(CreateProjectRequest {
                name: "Images".into(),
                directory: "images".into(),
            })
            .unwrap();
        let png = [
            0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A, 0, 0, 0, 13, b'I', b'H', b'D', b'R', 0,
            0, 0, 2, 0, 0, 0, 3, 8, 2, 0, 0, 0,
        ];
        projects
            .write_file_bytes(&project.id, "shot.png", &png)
            .unwrap();
        let config = ConfigManager::open(temp.path().join("config.yaml")).unwrap();
        config
            .update_model_configs(vec![crate::llm_config::ModelConfig {
                model: "text-only".into(),
                vision: false,
                ..Default::default()
            }])
            .unwrap();
        let handler = ReadImageTool {
            config: Some(config.clone()),
        };
        let context = ToolContext {
            project_id: project.id.clone(),
            provider_id: "mock".into(),
            model_id: "text-only".into(),
            workspace: WorkWorkspaceResolver::new(projects.clone())
                .workspace_for_project(&project.id),
            ..Default::default()
        };
        let error = handler
            .execute(
                json!({"path": "shot.png"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap_err();
        assert!(error.to_string().contains("does not accept image input"));
        config
            .update_model_configs(vec![crate::llm_config::ModelConfig {
                model: "text-only".into(),
                vision: true,
                ..Default::default()
            }])
            .unwrap();
        let result = handler
            .execute(
                json!({"path": "shot.png"}),
                &context,
                CancellationToken::new(),
            )
            .await
            .unwrap();
        assert!(result.content.contains("2x3"));
    }
}
