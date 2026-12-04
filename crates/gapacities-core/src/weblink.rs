use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use dom_query::Document;
use reqwest::dns::{Addrs, Name, Resolve, Resolving};
use reqwest::header::{ACCEPT, ACCEPT_LANGUAGE, CONTENT_TYPE, LOCATION, USER_AGENT};
use reqwest::redirect::Policy;
use reqwest::Client;
use url::Url;

use crate::error::{AppError, AppResult};
use crate::models::WeblinkMetadata;
use crate::security;

const MAX_HTML_BYTES: usize = 1_500_000; // 1.5 MiB cap for HTML metadata parsing
const MAX_THUMBNAIL_BYTES: usize = 6 * 1024 * 1024; // 6 MiB cap for thumbnail image
const MAX_FAVICON_BYTES: usize = 256 * 1024; // 256 KiB cap for favicon
const MAX_REDIRECTS: usize = 5;
const OVERALL_MAIN_DEADLINE_SECS: u64 = 15;
const OVERALL_ASSET_DEADLINE_SECS: u64 = 10;

static SHARED_HTTP_CLIENT: OnceLock<Result<Client, String>> = OnceLock::new();

const BROWSER_UA: &str =
    "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Normalize a user-provided URL string and strictly allow only `http://` or `https://`.
pub fn normalize_http_url(raw: &str) -> AppResult<Url> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::Validation("URLを入力してください。".into()));
    }
    if trimmed.len() > 2048 {
        return Err(AppError::Validation("URLが長すぎます（最大2048文字）。".into()));
    }
    if trimmed.chars().any(|c| c.is_control()) {
        return Err(AppError::Validation("URLに無効な制御文字が含まれています。".into()));
    }

    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else if trimmed.starts_with("www.") || looks_like_domain(trimmed) {
        format!("https://{trimmed}")
    } else {
        return Err(AppError::Validation(
            "有効な http:// または https:// のURLを入力してください。".into(),
        ));
    };

    let parsed = Url::parse(&candidate)
        .map_err(|_| AppError::Validation("URLの形式が正しくありません。".into()))?;

    match parsed.scheme() {
        "http" | "https" => {}
        other => {
            return Err(AppError::Validation(format!(
                "安全のため '{other}://' スキームは許可されていません（http / https のみ）。"
            )));
        }
    }

    if parsed.host_str().map(|h| h.is_empty()).unwrap_or(true) {
        return Err(AppError::Validation("URLにホスト名が含まれていません。".into()));
    }

    Ok(parsed)
}

fn looks_like_domain(s: &str) -> bool {
    let host_part = s.split(&['/', '?', '#'][..]).next().unwrap_or("");
    let host_only = host_part.split(':').next().unwrap_or("");
    if !host_only.contains('.') || host_only.starts_with('.') || host_only.ends_with('.') {
        return false;
    }
    let parts: Vec<&str> = host_only.split('.').collect();
    if parts.len() < 2 {
        return false;
    }
    let tld = parts.last().copied().unwrap_or("");
    tld.len() >= 2
        && tld.chars().all(|c| c.is_ascii_alphabetic())
        && parts.iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-')
        })
}

pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_ipv4(v4),
        IpAddr::V6(v6) => is_public_ipv6(v6),
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    let oct = ip.octets();
    let is_this_network = oct[0] == 0; // 0.0.0.0/8 ("this host on this network")
    let is_cgnat = oct[0] == 100 && (oct[1] & 0b1100_0000) == 64; // 100.64.0.0/10
    let is_benchmark = oct[0] == 198 && (oct[1] == 18 || oct[1] == 19); // 198.18.0.0/15
    let is_reserved = oct[0] >= 240;

    !is_this_network
        && !ip.is_private()
        && !ip.is_loopback()
        && !ip.is_link_local()
        && !ip.is_broadcast()
        && !ip.is_documentation()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !is_cgnat
        && !is_benchmark
        && !is_reserved
}

fn is_public_ipv6(ip: Ipv6Addr) -> bool {
    if let Some(v4) = ip.to_ipv4_mapped() {
        return is_public_ipv4(v4);
    }
    let segs = ip.segments();
    let is_unique_local = (segs[0] & 0xfe00) == 0xfc00; // fc00::/7
    let is_link_local = (segs[0] & 0xffc0) == 0xfe80; // fe80::/10
    let is_site_local = (segs[0] & 0xffc0) == 0xfec0; // fec0::/10 (deprecated site-local)
    let is_doc = segs[0] == 0x2001 && segs[1] == 0x0db8;
    let is_nat64 = segs[0] == 0x0064 && segs[1] == 0xff9b; // 64:ff9b::/96 (embeds IPv4)
    let is_6to4 = segs[0] == 0x2002; // 2002::/16 (embeds IPv4)

    !ip.is_loopback()
        && !ip.is_unspecified()
        && !ip.is_multicast()
        && !is_unique_local
        && !is_link_local
        && !is_site_local
        && !is_doc
        && !is_nat64
        && !is_6to4
}

fn is_blocked_hostname(lower: &str) -> bool {
    lower == "localhost"
        || lower.ends_with(".localhost")
        || lower.ends_with(".local")
        || lower.ends_with(".internal")
        || lower.ends_with(".home.arpa")
}

/// Synchronous precheck for direct IP literals & internal hostnames (before reqwest invokes DNS).
fn precheck_public_url(url: &Url) -> AppResult<()> {
    let host = url
        .host_str()
        .ok_or_else(|| AppError::Validation("URLにホスト名がありません。".into()))?;
    let lower = host.to_ascii_lowercase();
    if is_blocked_hostname(&lower) {
        return Err(AppError::Validation(
            "安全のためローカル・内部ネットワークのURLは自動解析できません。".into(),
        ));
    }
    let bare_host = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare_host.parse::<IpAddr>()
        && !is_public_ip(ip)
    {
        return Err(AppError::Validation(
            "安全のためプライベートIPアドレスへの接続はブロックされました。".into(),
        ));
    }
    Ok(())
}

/// Custom SSRF-hardened DNS resolver attached to the single shared `reqwest::Client`.
/// Resolves directly at connect time (eliminating TOCTOU DNS rebinding) while preserving TLS & HTTP/2 pooling!
struct SafePublicDnsResolver;

impl Resolve for SafePublicDnsResolver {
    fn resolve(&self, name: Name) -> Resolving {
        let host = name.as_str().to_string();
        Box::pin(async move {
            let lower = host.to_ascii_lowercase();
            if is_blocked_hostname(&lower) {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "安全のためローカル・内部ネットワークのURLはブロックされました。",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            let lookup = tokio::time::timeout(
                Duration::from_secs(4),
                tokio::net::lookup_host((host.as_str(), 0)),
            )
            .await
            .map_err(|_| {
                Box::new(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "DNS名前解決がタイムアウトしました。",
                )) as Box<dyn std::error::Error + Send + Sync>
            })?
            .map_err(|e| Box::new(e) as Box<dyn std::error::Error + Send + Sync>)?;

            let mut verified: Vec<SocketAddr> = Vec::new();
            for addr in lookup {
                if !is_public_ip(addr.ip()) {
                    return Err(Box::new(std::io::Error::new(
                        std::io::ErrorKind::PermissionDenied,
                        "安全のためプライベート/ローカルIPに解決されるURLはブロックされました。",
                    )) as Box<dyn std::error::Error + Send + Sync>);
                }
                verified.push(addr);
            }
            if verified.is_empty() {
                return Err(Box::new(std::io::Error::new(
                    std::io::ErrorKind::NotFound,
                    "ホストのIPアドレスが見つかりませんでした。",
                )) as Box<dyn std::error::Error + Send + Sync>);
            }
            Ok(Box::new(verified.into_iter()) as Addrs)
        })
    }
}

fn shared_http_client() -> AppResult<&'static Client> {
    let res = SHARED_HTTP_CLIENT.get_or_init(|| {
        let builder = crate::configure_platform_tls(
            Client::builder()
                .redirect(Policy::none())
                .connect_timeout(Duration::from_secs(5))
                .pool_idle_timeout(Duration::from_secs(30))
                .dns_resolver(Arc::new(SafePublicDnsResolver)),
        )?;
        builder
            .build()
            .map_err(|e| format!("HTTPクライアントの初期化に失敗しました: {e}"))
    });
    match res {
        Ok(client) => Ok(client),
        Err(msg) => Err(AppError::Io(msg.clone())),
    }
}

async fn get_with_safe_redirects(
    per_hop_timeout_secs: u64,
    overall_deadline_secs: u64,
    initial_url: Url,
    accept: &str,
) -> AppResult<(Url, reqwest::Response)> {
    let client = shared_http_client()?;
    let accept_owned = accept.to_string();
    tokio::time::timeout(Duration::from_secs(overall_deadline_secs), async move {
        let mut current = initial_url;
        for _ in 0..=MAX_REDIRECTS {
            precheck_public_url(&current)?;
            let resp = client
                .get(current.clone())
                .timeout(Duration::from_secs(per_hop_timeout_secs))
                .header(USER_AGENT, BROWSER_UA)
                .header(ACCEPT, accept_owned.as_str())
                .header(ACCEPT_LANGUAGE, "ja,en-US;q=0.9,en;q=0.8")
                .send()
                .await
                .map_err(|e| AppError::Io(format!("ページを取得できませんでした: {e}")))?;

            if resp.status().is_redirection() {
                let Some(loc) = resp.headers().get(LOCATION).and_then(|v| v.to_str().ok()) else {
                    return Ok((current, resp));
                };
                let next = current
                    .join(loc)
                    .map_err(|_| AppError::Validation("リダイレクト先URLが不正です。".into()))?;
                match next.scheme() {
                    "http" | "https" => current = next,
                    _ => {
                        return Err(AppError::Validation(
                            "安全でないリダイレクト先スキームをブロックしました。".into(),
                        ))
                    }
                }
                continue;
            }
            return Ok((current, resp));
        }
        Err(AppError::Io("リダイレクト回数が上限を超えました。".into()))
    })
    .await
    .map_err(|_| AppError::Io("ページ取得がタイムアウトしました。".into()))?
}

async fn read_capped_bytes(
    mut resp: reqwest::Response,
    max_bytes: usize,
    reject_oversized: bool,
) -> AppResult<Vec<u8>> {
    if reject_oversized
        && let Some(len) = resp.content_length()
        && len as usize > max_bytes
    {
        return Err(AppError::Validation("画像サイズが上限を超えています。".into()));
    }
    let mut buf = Vec::with_capacity(max_bytes.min(64 * 1024));
    while let Some(chunk) = resp
        .chunk()
        .await
        .map_err(|e| AppError::Io(format!("データ読み込みエラー: {e}")))?
    {
        let remaining = max_bytes.saturating_sub(buf.len());
        if chunk.len() > remaining {
            if reject_oversized {
                return Err(AppError::Validation(
                    "画像サイズが上限を超えています。".into(),
                ));
            }
            buf.extend_from_slice(&chunk[..remaining]);
            break;
        }
        buf.extend_from_slice(&chunk);
        if !reject_oversized && buf.len() >= max_bytes {
            break;
        }
    }
    Ok(buf)
}

fn clean_site_name(url: &Url) -> String {
    let host = url.host_str().unwrap_or("");
    host.strip_prefix("www.").unwrap_or(host).to_string()
}

fn fallback_title_from_url(url: &Url) -> String {
    let host = clean_site_name(url);
    if let Some(mut segs) = url.path_segments()
        && let Some(last) = segs.rfind(|s| !s.is_empty())
    {
        let decoded = last.replace(['-', '_'], " ");
        let trimmed = decoded.trim();
        if !trimmed.is_empty() && trimmed.len() <= 100 {
            return format!("{trimmed} — {host}");
        }
    }
    host
}

fn collapse_whitespace(s: &str, max_chars: usize) -> String {
    let mut out = String::with_capacity(s.len().min(max_chars * 3));
    let mut count = 0usize;
    let mut in_ws = true;
    let mut truncated = false;
    for ch in s.chars() {
        if ch.is_whitespace() {
            in_ws = true;
            continue;
        }
        if in_ws && !out.is_empty() {
            if count >= max_chars {
                truncated = true;
                break;
            }
            out.push(' ');
            count += 1;
        }
        in_ws = false;
        if count >= max_chars {
            truncated = true;
            break;
        }
        out.push(ch);
        count += 1;
    }
    if truncated {
        out.push('…');
    }
    out
}

/// Detect charset from HTTP Content-Type header or HTML meta tags, then decode to UTF-8.
pub fn decode_html_bytes(bytes: &[u8], content_type_header: Option<&str>) -> String {
    // 1. Check HTTP Content-Type charset
    if let Some(ct) = content_type_header
        && let Some(enc) =
            extract_charset_label(ct).and_then(|l| encoding_rs::Encoding::for_label(l.as_bytes()))
    {
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned();
    }

    // 2. Sniff HTML head ASCII bytes for <meta charset="..."> or http-equiv content-type
    let head_len = bytes.len().min(4096);
    let head_lossy = String::from_utf8_lossy(&bytes[..head_len]).to_ascii_lowercase();
    if let Some(label) = sniff_meta_charset(&head_lossy)
        && let Some(enc) = encoding_rs::Encoding::for_label(label.as_bytes())
    {
        let (cow, _, _) = enc.decode(bytes);
        return cow.into_owned();
    }

    // 3. Default UTF-8 (lossy)
    let (cow, _, _) = encoding_rs::UTF_8.decode(bytes);
    cow.into_owned()
}

fn extract_charset_label(ct: &str) -> Option<String> {
    sniff_meta_charset(&ct.to_ascii_lowercase())
}

fn sniff_meta_charset(head_lower: &str) -> Option<String> {
    let mut search = head_lower;
    while let Some(idx) = search.find("charset") {
        let rest = &search[idx + 7..];
        if let Some(after_eq) = rest.trim_start().strip_prefix('=') {
            let label: String = after_eq
                .trim_start_matches(['"', '\'', ' '])
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .collect();
            if !label.is_empty() {
                return Some(label);
            }
        }
        search = rest;
    }
    None
}

#[derive(Debug, Default)]
pub struct ParsedHtmlMeta {
    pub title: Option<String>,
    pub description: Option<String>,
    pub site_name: Option<String>,
    pub canonical_url: Option<String>,
    pub image_url: Option<String>,
    pub favicon_url: Option<String>,
    pub author: Option<String>,
}

/// Extract OpenGraph, Twitter Card, standard meta, title, and favicon links from HTML in minimal DOM passes.
pub fn parse_html_metadata(html: &str, base_url: &Url) -> ParsedHtmlMeta {
    let doc = Document::from(html);
    let mut meta = ParsedHtmlMeta::default();

    // Single pass over all `<meta>` tags (replaces ~20 separate full-DOM selector scans!)
    let mut meta_map: HashMap<String, String> = HashMap::new();
    for node in doc.select("meta").iter() {
        let Some(content_attr) = node.attr("content") else {
            continue;
        };
        let content = content_attr.trim();
        if content.is_empty() {
            continue;
        }
        if let Some(prop) = node.attr("property") {
            let key = format!("p:{}", prop.trim().to_ascii_lowercase());
            meta_map.entry(key).or_insert_with(|| content.to_string());
        }
        if let Some(name) = node.attr("name") {
            let key = format!("n:{}", name.trim().to_ascii_lowercase());
            meta_map.entry(key).or_insert_with(|| content.to_string());
        }
    }

    let pick_meta = |keys: &[&str]| -> Option<String> {
        for key in keys {
            if let Some(val) = meta_map.get(*key) {
                return Some(val.clone());
            }
        }
        None
    };

    // Title priority: og:title -> twitter:title -> <head><title> (first only, skips inline <svg><title>) -> <h1>
    meta.title = pick_meta(&["p:og:title", "n:og:title", "n:twitter:title", "p:twitter:title"])
        .or_else(|| {
            let t = doc.select("head title").first().text().trim().to_string();
            if !t.is_empty() {
                Some(t)
            } else {
                let fallback = doc.select("title").first().text().trim().to_string();
                if !fallback.is_empty() { Some(fallback) } else { None }
            }
        })
        .or_else(|| {
            let h1 = doc.select("h1").first().text().trim().to_string();
            if !h1.is_empty() { Some(h1) } else { None }
        })
        .map(|s| collapse_whitespace(&s, 220));

    // Description priority: og:description -> twitter:description -> meta[name=description] -> first good <p>
    meta.description = pick_meta(&[
        "p:og:description",
        "n:og:description",
        "n:twitter:description",
        "p:twitter:description",
        "n:description",
    ])
    .map(|s| collapse_whitespace(&s, 420))
    .or_else(|| {
        for node in doc.select("p").iter() {
            let txt = collapse_whitespace(&node.text(), 360);
            if txt.chars().count() >= 30 {
                return Some(txt);
            }
        }
        None
    });

    meta.site_name = pick_meta(&["p:og:site_name", "n:application-name", "n:twitter:site"])
        .map(|s| collapse_whitespace(s.trim_start_matches('@'), 80));

    meta.author = pick_meta(&["n:author", "p:article:author", "n:twitter:creator"])
        .map(|s| collapse_whitespace(&s, 100));

    let resolve_url = |raw: &str| -> Option<String> {
        let trimmed = raw.trim();
        if trimmed.is_empty() || trimmed.starts_with("data:") || trimmed.starts_with("javascript:") {
            return None;
        }
        base_url.join(trimmed).ok().and_then(|u| {
            if matches!(u.scheme(), "http" | "https") {
                Some(u.to_string())
            } else {
                None
            }
        })
    };

    // Single pass over all `<link>` tags for canonical, image_src, and prioritized raster favicons
    let mut canonical_href: Option<String> = None;
    let mut image_src_href: Option<String> = None;
    let mut best_favicon: Option<(u8, String)> = None;
    for node in doc.select("link").iter() {
        let Some(rel_attr) = node.attr("rel") else {
            continue;
        };
        let Some(href_attr) = node.attr("href") else {
            continue;
        };
        let rel = rel_attr.trim().to_ascii_lowercase();
        let href = href_attr.trim();
        if href.is_empty() {
            continue;
        }
        if rel == "canonical" && canonical_href.is_none() {
            canonical_href = resolve_url(href);
        } else if rel == "image_src" && image_src_href.is_none() {
            image_src_href = resolve_url(href);
        } else {
            let href_lower = href.to_ascii_lowercase();
            let type_lower = node
                .attr("type")
                .map(|t| t.trim().to_ascii_lowercase())
                .unwrap_or_default();
            if href_lower.ends_with(".svg")
                || href_lower.contains(".svg?")
                || type_lower == "image/svg+xml"
            {
                continue;
            }
            let priority = if rel == "icon" && type_lower == "image/png" {
                Some(0u8)
            } else if rel == "apple-touch-icon" {
                Some(1)
            } else if rel == "apple-touch-icon-precomposed" {
                Some(2)
            } else if rel == "icon" {
                Some(3)
            } else if rel == "shortcut icon" {
                Some(4)
            } else {
                None
            };
            if let Some(p) = priority
                && best_favicon.as_ref().map(|(bp, _)| p < *bp).unwrap_or(true)
                && let Some(resolved) = resolve_url(href)
            {
                best_favicon = Some((p, resolved));
            }
        }
    }

    meta.canonical_url = canonical_href
        .or_else(|| pick_meta(&["p:og:url"]).and_then(|u| resolve_url(&u)));

    meta.image_url = pick_meta(&[
        "p:og:image:secure_url",
        "p:og:image",
        "n:og:image",
        "n:twitter:image",
        "p:twitter:image",
        "n:twitter:image:src",
    ])
    .and_then(|u| resolve_url(&u))
    .or(image_src_href);

    meta.favicon_url = best_favicon.map(|(_, u)| u).or_else(|| {
        base_url.join("/favicon.ico").ok().map(|u| u.to_string())
    });

    meta
}

fn sniff_safe_favicon_mime(bytes: &[u8]) -> Option<&'static str> {
    if bytes.is_empty() || bytes.len() > MAX_FAVICON_BYTES {
        return None;
    }
    if let Ok(m) = security::sniff_safe_image_mime(bytes) {
        return Some(m);
    }
    // Windows ICO magic bytes: 00 00 01 00
    if bytes.len() >= 4 && &bytes[0..4] == b"\x00\x00\x01\x00" {
        return Some("image/x-icon");
    }
    None
}

async fn download_thumbnail(url_str: &str) -> Option<(String, String, String)> {
    let parsed = Url::parse(url_str).ok()?;
    let (_final_url, resp) = get_with_safe_redirects(
        7,
        OVERALL_ASSET_DEADLINE_SECS,
        parsed,
        "image/webp,image/png,image/jpeg,image/gif,*/*;q=0.5",
    )
    .await
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = read_capped_bytes(resp, MAX_THUMBNAIL_BYTES, true).await.ok()?;
    tokio::task::spawn_blocking(move || {
        let mime = security::sniff_safe_image_mime(&bytes).ok()?;
        let ext = match mime {
            "image/png" => "png",
            "image/jpeg" => "jpg",
            "image/gif" => "gif",
            "image/webp" => "webp",
            _ => return None,
        };
        let b64 = B64.encode(&bytes);
        Some((mime.to_string(), b64, format!("weblink_cover.{ext}")))
    })
    .await
    .ok()?
}

async fn download_favicon(url_str: &str) -> Option<String> {
    let parsed = Url::parse(url_str).ok()?;
    let (_final_url, resp) = get_with_safe_redirects(
        4,
        OVERALL_ASSET_DEADLINE_SECS,
        parsed,
        "image/png,image/webp,image/x-icon,image/*;q=0.8",
    )
    .await
    .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = read_capped_bytes(resp, MAX_FAVICON_BYTES, true).await.ok()?;
    tokio::task::spawn_blocking(move || {
        let mime = sniff_safe_favicon_mime(&bytes)?;
        Some(format!("data:{mime};base64,{}", B64.encode(&bytes)))
    })
    .await
    .ok()?
}

/// Controls optional binary asset downloads during `fetch_url_metadata_with_options`.
#[derive(Debug, Clone, Copy)]
pub struct FetchMetadataOptions {
    pub fetch_thumbnail: bool,
    pub fetch_favicon: bool,
}

impl Default for FetchMetadataOptions {
    fn default() -> Self {
        Self {
            fetch_thumbnail: true,
            fetch_favicon: true,
        }
    }
}

/// Unwrap a raw URL property value that may be either a bare HTTP(S) URL or a Markdown
/// labeled link (`[Label](https://...)`, as occasionally exported by Capacities).
pub fn extract_raw_http_url(raw: &str) -> Option<String> {
    let s = raw.trim();
    if s.is_empty() {
        return None;
    }
    if s.starts_with('[')
        && s.ends_with(')')
        && let Some(close_bracket) = s.find("](")
    {
        let inner = s[close_bracket + 2..s.len() - 1].trim();
        if normalize_http_url(inner).is_ok() {
            return Some(inner.to_string());
        }
    }
    if normalize_http_url(s).is_ok() {
        return Some(s.to_string());
    }
    None
}

/// Normalize an HTTP(S) URL for O(1) duplicate/revisit matching:
/// - Lowercases scheme and host (default ports `:80`/`:443` stripped by `Url`)
/// - Strips trailing slashes on non-root paths
/// - Preserves path case, query parameters, and normal hash fragments
/// - Strips browser text-fragment directives (`:~:text=...`) from fragments
pub fn canonical_compare_url(raw: &str) -> Option<String> {
    let unwrapped = extract_raw_http_url(raw)?;
    let mut parsed = normalize_http_url(&unwrapped).ok()?;

    // Strip browser Text Fragment directive (`#:~:text=...` or `#section:~:text=...`)
    let clean_fragment = parsed.fragment().and_then(|frag| {
        let before_directive = frag.split(":~:").next().unwrap_or("").trim();
        if before_directive.is_empty() {
            None
        } else {
            Some(before_directive.to_string())
        }
    });
    parsed.set_fragment(clean_fragment.as_deref());

    // Normalize path trailing slash (keep "/" for root)
    let path = parsed.path().to_string();
    if path.len() > 1 {
        let trimmed = path.trim_end_matches('/');
        if trimmed.is_empty() {
            parsed.set_path("/");
        } else if trimmed.len() != path.len() {
            parsed.set_path(trimmed);
        }
    }

    Some(parsed.into())
}

/// Download a public image URL via the SSRF-hardened shared HTTP client and verify magic header.
pub async fn download_public_image_bytes(url_str: &str) -> AppResult<Vec<u8>> {
    let parsed = normalize_http_url(url_str)?;
    let (_final_url, resp) = get_with_safe_redirects(
        7,
        OVERALL_ASSET_DEADLINE_SECS,
        parsed,
        "image/webp,image/png,image/jpeg,image/gif,*/*;q=0.5",
    )
    .await?;
    if !resp.status().is_success() {
        return Err(AppError::Io(format!(
            "画像の取得に失敗しました (HTTP {})",
            resp.status().as_u16()
        )));
    }
    let bytes = read_capped_bytes(resp, MAX_THUMBNAIL_BYTES, true).await?;
    security::sniff_safe_image_mime(&bytes)?;
    Ok(bytes)
}

/// Download a public favicon URL via the SSRF-hardened shared HTTP client and encode as `data:` URL.
pub async fn download_public_favicon_data_url(url_str: &str) -> Option<String> {
    download_favicon(url_str).await
}

/// Returns true when a Weblink's current title is missing or a generic placeholder
/// (`Untitled`, `Untitled (2)`, `無題`, the raw URL, or bare domain) so auto-fetched page
/// titles can fill it without overwriting meaningful user-defined titles.
pub fn is_placeholder_weblink_title(title: &str, raw_url: &str) -> bool {
    let t = title.trim();
    if t.is_empty() {
        return true;
    }
    let lower = t.to_ascii_lowercase();
    if lower == "untitled" || t == "無題" {
        return true;
    }
    if let Some(rest) = lower.strip_prefix("untitled") {
        let r = rest.trim();
        if r.starts_with('(') && r.ends_with(')') {
            let inner = r[1..r.len() - 1].trim();
            if !inner.is_empty() && inner.bytes().all(|b| b.is_ascii_digit()) {
                return true;
            }
        } else if !r.is_empty() && r.bytes().all(|b| b.is_ascii_digit()) {
            return true;
        }
    }
    if let Ok(parsed) = normalize_http_url(raw_url) {
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let bare_host = host.strip_prefix("www.").unwrap_or(&host);
        let norm_title = lower
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        let norm_url = parsed.as_str().to_ascii_lowercase();
        let norm_url_stripped = norm_url
            .trim_start_matches("https://")
            .trim_start_matches("http://")
            .trim_end_matches('/');
        if norm_title == host || norm_title == bare_host || norm_title == norm_url_stripped {
            return true;
        }
    }
    false
}

#[derive(Debug, Clone)]
pub struct WeblinkEnrichTarget {
    pub object_id: String,
    pub space_id: String,
    pub is_confidential: bool,
    pub url: String,
    pub needs: WeblinkEnrichNeeds,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct WeblinkEnrichNeeds {
    pub needs_title: bool,
    pub needs_subtitle: bool,
    pub needs_cover: bool,
    pub needs_favicon: bool,
    pub needs_source: bool,
}

impl WeblinkEnrichNeeds {
    pub fn any(&self) -> bool {
        self.needs_title
            || self.needs_subtitle
            || self.needs_cover
            || self.needs_favicon
            || self.needs_source
    }
}

pub fn assess_weblink_enrich_needs(
    title: &str,
    subtitle: &str,
    cover_media_id: Option<&str>,
    props: &serde_json::Value,
    raw_url: &str,
) -> WeblinkEnrichNeeds {
    let needs_title = is_placeholder_weblink_title(title, raw_url);
    let needs_subtitle = subtitle.trim().is_empty();
    let needs_cover = cover_media_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let needs_favicon = props
        .get("faviconDataUrl")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    let needs_source = props
        .get("source")
        .and_then(|v| v.as_str())
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_none();
    WeblinkEnrichNeeds {
        needs_title,
        needs_subtitle,
        needs_cover,
        needs_favicon,
        needs_source,
    }
}

#[derive(Debug, Default, Clone)]
pub struct WeblinkEnrichPatch {
    pub title: Option<String>,
    pub subtitle: Option<String>,
    pub cover_media_id: Option<String>,
    pub properties: Option<serde_json::Value>,
}

impl WeblinkEnrichPatch {
    pub fn is_empty(&self) -> bool {
        self.title.is_none()
            && self.subtitle.is_none()
            && self.cover_media_id.is_none()
            && self.properties.is_none()
    }
}

fn is_raw_hostname_source(source: &str, raw_url: &str) -> bool {
    let s = source.trim().to_ascii_lowercase();
    if s.is_empty() {
        return true;
    }
    if let Ok(parsed) = normalize_http_url(raw_url) {
        let host = parsed.host_str().unwrap_or("").to_ascii_lowercase();
        let bare = host.strip_prefix("www.").unwrap_or(&host);
        return s == host || s == bare;
    }
    false
}

/// Merge fetched webpage metadata into a live Weblink without clobbering existing
/// non-placeholder titles, user descriptions, or existing cover thumbnails.
pub fn compute_weblink_enrichment_patch(
    current_title: &str,
    current_subtitle: &str,
    current_cover_media_id: Option<&str>,
    current_props: &serde_json::Value,
    raw_url: &str,
    meta: &WeblinkMetadata,
    stored_cover_media_id: Option<String>,
) -> WeblinkEnrichPatch {
    let mut patch = WeblinkEnrichPatch::default();

    if meta.fetched && is_placeholder_weblink_title(current_title, raw_url) {
        let cand: String = meta.title.trim().chars().take(240).collect();
        if !cand.is_empty() && cand != current_title.trim() {
            patch.title = Some(cand);
        }
    }

    if meta.fetched && current_subtitle.trim().is_empty() {
        let cand: String = meta.description.trim().chars().take(500).collect();
        if !cand.is_empty() {
            patch.subtitle = Some(cand);
        }
    }

    let has_cover = current_cover_media_id
        .map(str::trim)
        .is_some_and(|s| !s.is_empty());
    if meta.fetched
        && !has_cover
        && let Some(cid) = stored_cover_media_id.filter(|s| !s.trim().is_empty())
    {
        patch.cover_media_id = Some(cid);
    }

    let mut props_map = current_props.as_object().cloned().unwrap_or_default();
    let mut props_changed = false;

    let has_favicon = props_map
        .get("faviconDataUrl")
        .and_then(|v| v.as_str())
        .is_some_and(|s| !s.trim().is_empty());
    if !has_favicon
        && let Some(ref fav) = meta.favicon_data_url
        && !fav.trim().is_empty()
    {
        props_map.insert(
            "faviconDataUrl".to_string(),
            serde_json::Value::String(fav.clone()),
        );
        props_changed = true;
    }

    if meta.fetched {
        let cur_source = props_map
            .get("source")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .trim();
        let next_source = meta.site_name.trim();
        if !next_source.is_empty()
            && is_raw_hostname_source(cur_source, raw_url)
            && !cur_source.eq(next_source)
        {
            props_map.insert(
                "source".to_string(),
                serde_json::Value::String(next_source.to_string()),
            );
            props_changed = true;
        }

        let has_author = props_map
            .get("author")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.trim().is_empty());
        if !has_author
            && let Some(ref author) = meta.author
            && !author.trim().is_empty()
        {
            props_map.insert(
                "author".to_string(),
                serde_json::Value::String(author.trim().to_string()),
            );
            props_changed = true;
        }
    }

    if props_changed {
        patch.properties = Some(serde_json::Value::Object(props_map));
    }

    patch
}

/// Fetch webpage title, description, site name, thumbnail, and favicon safely in background.
pub async fn fetch_url_metadata(raw_url: &str) -> AppResult<WeblinkMetadata> {
    fetch_url_metadata_with_options(raw_url, FetchMetadataOptions::default()).await
}

/// Fetch webpage metadata with configurable binary asset download options.
pub async fn fetch_url_metadata_with_options(
    raw_url: &str,
    opts: FetchMetadataOptions,
) -> AppResult<WeblinkMetadata> {
    let parsed = normalize_http_url(raw_url)?;
    let fallback_site = clean_site_name(&parsed);
    let fallback_title = fallback_title_from_url(&parsed);

    let fetched_res = get_with_safe_redirects(
        10,
        OVERALL_MAIN_DEADLINE_SECS,
        parsed.clone(),
        "text/html,application/xhtml+xml,application/xml;q=0.9,image/*;q=0.5,*/*;q=0.3",
    )
    .await;

    let (final_url, resp) = match fetched_res {
        Ok(pair) => pair,
        Err(err) => {
            // Graceful fallback: return usable metadata so user can still save the Weblink cleanly
            return Ok(WeblinkMetadata {
                url: parsed.to_string(),
                canonical_url: parsed.to_string(),
                title: fallback_title,
                description: String::new(),
                site_name: fallback_site,
                author: None,
                image_url: None,
                favicon_url: None,
                thumbnail_mime: None,
                thumbnail_base64: None,
                thumbnail_filename: None,
                favicon_data_url: None,
                fetched: false,
                error_hint: Some(err.to_string()),
            });
        }
    };

    let status = resp.status();
    let content_type = resp
        .headers()
        .get(CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .map(|s| s.to_string());

    // Direct image URL handling
    if let Some(ref ct) = content_type
        && ct.to_ascii_lowercase().starts_with("image/")
        && status.is_success()
    {
        if !opts.fetch_thumbnail {
            return Ok(WeblinkMetadata {
                url: parsed.to_string(),
                canonical_url: final_url.to_string(),
                title: fallback_title_from_url(&final_url),
                description: String::new(),
                site_name: clean_site_name(&final_url),
                author: None,
                image_url: Some(final_url.to_string()),
                favicon_url: None,
                thumbnail_mime: None,
                thumbnail_base64: None,
                thumbnail_filename: None,
                favicon_data_url: None,
                fetched: true,
                error_hint: None,
            });
        }
        if let Ok(bytes) = read_capped_bytes(resp, MAX_THUMBNAIL_BYTES, true).await
            && let Ok(Some((mime, b64, ext))) = tokio::task::spawn_blocking(move || {
                let mime = security::sniff_safe_image_mime(&bytes).ok()?;
                let ext = match mime {
                    "image/png" => "png",
                    "image/jpeg" => "jpg",
                    "image/gif" => "gif",
                    "image/webp" => "webp",
                    _ => "png",
                };
                Some((mime.to_string(), B64.encode(&bytes), ext))
            })
            .await
        {
            return Ok(WeblinkMetadata {
                url: parsed.to_string(),
                canonical_url: final_url.to_string(),
                title: fallback_title_from_url(&final_url),
                description: String::new(),
                site_name: clean_site_name(&final_url),
                author: None,
                image_url: Some(final_url.to_string()),
                favicon_url: None,
                thumbnail_mime: Some(mime),
                thumbnail_base64: Some(b64),
                thumbnail_filename: Some(format!("weblink_image.{ext}")),
                favicon_data_url: None,
                fetched: true,
                error_hint: None,
            });
        }
        return Ok(WeblinkMetadata {
            url: parsed.to_string(),
            canonical_url: final_url.to_string(),
            title: fallback_title_from_url(&final_url),
            description: String::new(),
            site_name: clean_site_name(&final_url),
            author: None,
            image_url: None,
            favicon_url: None,
            thumbnail_mime: None,
            thumbnail_base64: None,
            thumbnail_filename: None,
            favicon_data_url: None,
            fetched: false,
            error_hint: Some("画像形式を取得できませんでした（サイズ上限超過または非対応形式）。".into()),
        });
    }

    let (bytes, body_err) = match read_capped_bytes(resp, MAX_HTML_BYTES, false).await {
        Ok(b) => (b, None),
        Err(e) => (Vec::new(), Some(e.to_string())),
    };

    // Offload CPU-bound HTML charset decoding and DOM parsing off Tokio async worker threads
    let final_url_clone = final_url.clone();
    let content_type_clone = content_type.clone();
    let parsed_meta = tokio::task::spawn_blocking(move || {
        let html = decode_html_bytes(&bytes, content_type_clone.as_deref());
        parse_html_metadata(&html, &final_url_clone)
    })
    .await
    .map_err(|e| AppError::Io(format!("HTML解析ワーカーエラー: {e}")))?;

    let title = parsed_meta
        .title
        .filter(|t| !t.is_empty())
        .unwrap_or_else(|| fallback_title_from_url(&final_url));
    let description = parsed_meta.description.unwrap_or_default();
    let site_name = parsed_meta
        .site_name
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| clean_site_name(&final_url));
    let canonical_url = parsed_meta
        .canonical_url
        .unwrap_or_else(|| final_url.to_string());

    // Concurrently download thumbnail & favicon using the shared SSRF-hardened client
    let thumb_fut = async {
        if opts.fetch_thumbnail
            && status.is_success()
            && let Some(ref img_url) = parsed_meta.image_url
        {
            download_thumbnail(img_url).await
        } else {
            None
        }
    };
    let fav_fut = async {
        if !opts.fetch_favicon {
            return None;
        }
        if let Some(ref fav_url) = parsed_meta.favicon_url
            && let Some(data_url) = download_favicon(fav_url).await
        {
            return Some(data_url);
        }
        // Fallback to origin `/favicon.ico` when the HTML-linked icon failed or was non-raster
        if let Ok(root_ico) = final_url.join("/favicon.ico") {
            let root_str = root_ico.to_string();
            if parsed_meta.favicon_url.as_deref() != Some(root_str.as_str()) {
                return download_favicon(&root_str).await;
            }
        }
        None
    };

    let (thumb_opt, favicon_data_url) = tokio::join!(thumb_fut, fav_fut);
    let (thumbnail_mime, thumbnail_base64, thumbnail_filename) = match thumb_opt {
        Some((mime, b64, fname)) => (Some(mime), Some(b64), Some(fname)),
        None => (None, None, None),
    };

    let error_hint = if let Some(err) = body_err {
        Some(err)
    } else if !status.is_success() {
        Some(format!(
            "HTTP {} が返されました（取得できた情報のみ反映）",
            status.as_u16()
        ))
    } else {
        None
    };

    Ok(WeblinkMetadata {
        url: parsed.to_string(),
        canonical_url,
        title,
        description,
        site_name,
        author: parsed_meta.author,
        image_url: parsed_meta.image_url,
        favicon_url: parsed_meta.favicon_url,
        thumbnail_mime,
        thumbnail_base64,
        thumbnail_filename,
        favicon_data_url,
        fetched: status.is_success() && error_hint.is_none(),
        error_hint,
    })
}

/// Safely open an `http://` or `https://` URL in the OS default browser via Win32 `ShellExecuteW` (no shell/PATH hijacking).
pub fn open_external_url(raw_url: &str) -> AppResult<()> {
    let parsed = normalize_http_url(raw_url)?;
    let url_str = parsed.as_str();

    #[cfg(target_os = "windows")]
    {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows_sys::Win32::UI::Shell::ShellExecuteW;
        use windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNORMAL;

        let op: Vec<u16> = OsStr::new("open").encode_wide().chain(Some(0)).collect();
        let target: Vec<u16> = OsStr::new(url_str).encode_wide().chain(Some(0)).collect();
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                op.as_ptr(),
                target.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                SW_SHOWNORMAL,
            )
        } as isize;
        if rc <= 32 {
            return Err(AppError::Io(format!(
                "ブラウザを起動できませんでした (ShellExecuteW code {rc})"
            )));
        }
    }

    #[cfg(target_os = "macos")]
    {
        let mut child = std::process::Command::new("open")
            .arg(url_str)
            .spawn()
            .map_err(|e| AppError::Io(format!("ブラウザを起動できませんでした: {e}")))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }

    #[cfg(all(unix, not(target_os = "macos")))]
    {
        let mut child = std::process::Command::new("xdg-open")
            .arg(url_str)
            .spawn()
            .map_err(|e| AppError::Io(format!("ブラウザを起動できませんでした: {e}")))?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
    }

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn url_normalization_and_scheme_filtering() {
        assert_eq!(
            normalize_http_url("capacities.io/docs").unwrap().as_str(),
            "https://capacities.io/docs"
        );
        assert_eq!(
            normalize_http_url("https://example.com/a?b=1").unwrap().as_str(),
            "https://example.com/a?b=1"
        );
        assert!(normalize_http_url("javascript:alert(1)").is_err());
        assert!(normalize_http_url("file:///C:/Windows/System32").is_err());
        assert!(normalize_http_url("ftp://example.com").is_err());
    }

    #[test]
    fn ssrf_ip_blocks_private_and_loopback() {
        assert!(!is_public_ip("127.0.0.1".parse().unwrap()));
        assert!(!is_public_ip("10.0.0.5".parse().unwrap()));
        assert!(!is_public_ip("192.168.1.1".parse().unwrap()));
        assert!(!is_public_ip("172.16.0.1".parse().unwrap()));
        assert!(!is_public_ip("169.254.169.254".parse().unwrap()));
        assert!(!is_public_ip("100.64.0.1".parse().unwrap()));
        assert!(!is_public_ip("::1".parse().unwrap()));
        assert!(!is_public_ip("fe80::1".parse().unwrap()));
        assert!(is_public_ip("1.1.1.1".parse().unwrap()));
        assert!(is_public_ip("93.184.216.34".parse().unwrap()));
    }

    #[test]
    fn parses_opengraph_and_relative_thumbnail() {
        let html = r#"
        <!doctype html>
        <html lang="ja">
        <head>
          <title>Fallback Title</title>
          <meta property="og:title" content="Capacities 設計ガイド &amp; 実践" />
          <meta property="og:description" content="オブジェクトベースPKMの活用法を詳しく解説します。" />
          <meta property="og:site_name" content="Studio Docs" />
          <meta property="og:image" content="/assets/og-cover.png" />
          <link rel="icon" type="image/png" href="/img/favicon.png" />
        </head>
        <body><h1>Heading</h1></body>
        </html>
        "#;
        let base = Url::parse("https://example.com/blog/pkm").unwrap();
        let meta = parse_html_metadata(html, &base);
        assert_eq!(meta.title.as_deref(), Some("Capacities 設計ガイド & 実践"));
        assert_eq!(
            meta.description.as_deref(),
            Some("オブジェクトベースPKMの活用法を詳しく解説します。")
        );
        assert_eq!(meta.site_name.as_deref(), Some("Studio Docs"));
        assert_eq!(
            meta.image_url.as_deref(),
            Some("https://example.com/assets/og-cover.png")
        );
        assert_eq!(
            meta.favicon_url.as_deref(),
            Some("https://example.com/img/favicon.png")
        );
    }

    #[test]
    fn decodes_shift_jis_japanese_html() {
        let html_utf8 = "<html><head><meta charset=\"Shift_JIS\"><title>日本語タイトルテスト</title></head></html>";
        let (encoded, _, _) = encoding_rs::SHIFT_JIS.encode(html_utf8);
        let decoded = decode_html_bytes(&encoded, None);
        assert!(decoded.contains("日本語タイトルテスト"));
    }

    #[test]
    fn extracts_raw_urls_and_detects_placeholder_weblink_titles() {
        assert_eq!(
            extract_raw_http_url("https://example.com/path").as_deref(),
            Some("https://example.com/path")
        );
        assert_eq!(
            extract_raw_http_url("[公式サイト](https://example.com/docs)").as_deref(),
            Some("https://example.com/docs")
        );
        assert!(extract_raw_http_url("javascript:alert(1)").is_none());
        assert!(extract_raw_http_url("file:///C:/secret.txt").is_none());

        assert!(is_placeholder_weblink_title("", "https://example.com/a"));
        assert!(is_placeholder_weblink_title("Untitled", "https://example.com/a"));
        assert!(is_placeholder_weblink_title("Untitled (12)", "https://example.com/a"));
        assert!(is_placeholder_weblink_title("無題", "https://example.com/a"));
        assert!(is_placeholder_weblink_title("https://example.com/a/", "https://example.com/a"));
        assert!(is_placeholder_weblink_title("example.com", "https://www.example.com/a"));
        assert!(!is_placeholder_weblink_title("Rust Blog", "https://blog.rust-lang.org/"));
        assert!(!is_placeholder_weblink_title("Letos", "https://letos.org/"));
    }

    #[test]
    fn enrichment_merge_fills_missing_fields_without_clobbering_existing_data() {
        let fetched_meta = WeblinkMetadata {
            url: "https://example.com/guide".into(),
            canonical_url: "https://example.com/guide".into(),
            title: "Fetched Guide Title".into(),
            description: "Fetched summary text".into(),
            site_name: "Example Docs".into(),
            author: Some("Alice".into()),
            image_url: Some("https://example.com/og.png".into()),
            favicon_url: Some("https://example.com/favicon.ico".into()),
            thumbnail_mime: Some("image/png".into()),
            thumbnail_base64: None,
            thumbnail_filename: Some("weblink_cover.png".into()),
            favicon_data_url: Some("data:image/png;base64,AAAA".into()),
            fetched: true,
            error_hint: None,
        };

        // 1. Placeholder title + missing subtitle/cover/favicon + raw domain source -> fills all
        let props_empty = serde_json::json!({
            "url": "https://example.com/guide",
            "source": "example.com"
        });
        let needs1 = assess_weblink_enrich_needs(
            "Untitled",
            "",
            None,
            &props_empty,
            "https://example.com/guide",
        );
        assert!(needs1.needs_title && needs1.needs_subtitle && needs1.needs_cover && needs1.needs_favicon);

        let patch1 = compute_weblink_enrichment_patch(
            "Untitled",
            "",
            None,
            &props_empty,
            "https://example.com/guide",
            &fetched_meta,
            Some("asset_cover_1".into()),
        );
        assert_eq!(patch1.title.as_deref(), Some("Fetched Guide Title"));
        assert_eq!(patch1.subtitle.as_deref(), Some("Fetched summary text"));
        assert_eq!(patch1.cover_media_id.as_deref(), Some("asset_cover_1"));
        let p1_props = patch1.properties.as_ref().unwrap();
        assert_eq!(p1_props["faviconDataUrl"], "data:image/png;base64,AAAA");
        assert_eq!(p1_props["source"], "Example Docs");
        assert_eq!(p1_props["author"], "Alice");

        // 2. Existing custom title/subtitle/cover -> preserves all three, only adds favicon/source/author
        let patch2 = compute_weblink_enrichment_patch(
            "My Custom Title",
            "My custom description",
            Some("existing_cover"),
            &props_empty,
            "https://example.com/guide",
            &fetched_meta,
            Some("asset_cover_new".into()),
        );
        assert!(patch2.title.is_none());
        assert!(patch2.subtitle.is_none());
        assert!(patch2.cover_media_id.is_none());
        let p2_props = patch2.properties.as_ref().unwrap();
        assert_eq!(p2_props["faviconDataUrl"], "data:image/png;base64,AAAA");
        assert_eq!(p2_props["source"], "Example Docs");

        // 3. HTTP error (`fetched: false`) -> never replaces title/subtitle/cover, but applies valid favicon
        let failed_meta = WeblinkMetadata {
            fetched: false,
            title: "403 Forbidden".into(),
            description: "Access denied".into(),
            favicon_data_url: Some("data:image/x-icon;base64,BBBB".into()),
            ..fetched_meta.clone()
        };
        let patch3 = compute_weblink_enrichment_patch(
            "Untitled",
            "",
            None,
            &props_empty,
            "https://example.com/guide",
            &failed_meta,
            Some("asset_cover_err".into()),
        );
        assert!(patch3.title.is_none());
        assert!(patch3.subtitle.is_none());
        assert!(patch3.cover_media_id.is_none());
        assert_eq!(
            patch3.properties.as_ref().unwrap()["faviconDataUrl"],
            "data:image/x-icon;base64,BBBB"
        );
    }
}
