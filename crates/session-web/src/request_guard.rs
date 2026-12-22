//! Rejects requests that a web page on another site makes the user's browser
//! send to this server (cross-site request forgery and DNS rebinding).
//!
//! CORS only stops a foreign page from *reading* responses. Simple requests
//! still run, WebSockets are not covered at all, and a rebound domain counts
//! as same-origin. Non-browser clients send neither `Origin` nor `Sec-Fetch-*`
//! and only have to pass the Host check.

use axum::{
    extract::{Request, State},
    http::{header, HeaderMap, Method, StatusCode, Uri},
    middleware::Next,
    response::{IntoResponse, Response},
};
use std::net::IpAddr;
use std::sync::Arc;

const HOST_REJECTED: &str =
    "Host not allowed. Without a token this server only answers on localhost; \
set --token / ASV_TOKEN, or add this address to --allowed-origins / ASV_ALLOWED_ORIGINS.";
const ORIGIN_REJECTED: &str = "Cross-site request rejected. \
Add this page's origin to --allowed-origins / ASV_ALLOWED_ORIGINS to allow it.";

/// `scheme://host[:port]` → `host[:port]`.
fn origin_authority(origin: &str) -> Option<&str> {
    let (_, rest) = origin.split_once("://")?;
    Some(rest.split('/').next().unwrap_or(rest))
}

fn authority_host(authority: &str) -> &str {
    if let Some(rest) = authority.strip_prefix('[') {
        // IPv6 literal: "[::1]:3000"
        return rest.split(']').next().unwrap_or(rest);
    }
    authority
        .rsplit_once(':')
        .map_or(authority, |(host, _)| host)
}

pub(crate) fn is_loopback_host(host: &str) -> bool {
    host.eq_ignore_ascii_case("localhost")
        || host.parse::<IpAddr>().is_ok_and(|ip| ip.is_loopback())
}

fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|value| value.to_str().ok())
}

/// The requested authority: `Host`, or `:authority` for HTTP/2.
fn request_host<'a>(uri: &'a Uri, headers: &'a HeaderMap) -> Option<&'a str> {
    header_str(headers, "host").or_else(|| uri.authority().map(|authority| authority.as_str()))
}

/// Whether the page's origin is the address it is talking to. The scheme is
/// not compared: a reverse proxy may terminate TLS in front of this server.
fn origin_matches_host(origin: &str, host: &str) -> bool {
    let Some(authority) = origin_authority(origin) else {
        return false;
    };
    // Some proxies spell out the default port that browsers leave off.
    let host = if origin.starts_with("https://") {
        host.strip_suffix(":443").unwrap_or(host)
    } else {
        host.strip_suffix(":80").unwrap_or(host)
    };
    host.eq_ignore_ascii_case(authority)
}

pub(crate) struct RequestPolicy {
    has_token: bool,
    /// The address passed to `--host`, unless it means "every interface".
    bind_host: Option<String>,
    allowed_origins: Vec<String>,
}

impl RequestPolicy {
    pub(crate) fn new(has_token: bool, bind_host: &str, allowed_origins: &[String]) -> Self {
        let bind_host = bind_host.trim_matches(|c| c == '[' || c == ']');
        let every_interface = bind_host
            .parse::<IpAddr>()
            .is_ok_and(|ip| ip.is_unspecified());
        Self {
            has_token,
            bind_host: (!every_interface).then(|| bind_host.to_string()),
            allowed_origins: allowed_origins
                .iter()
                .map(|origin| origin.trim().trim_end_matches('/').to_string())
                .filter(|origin| !origin.is_empty())
                .collect(),
        }
    }

    /// Origins trusted regardless of the request's Host: loopback pages (dev
    /// servers, a local viewer switched to a remote node), the Tauri desktop
    /// app in remote-node mode, and configured extras.
    pub(crate) fn is_trusted_origin(&self, origin: &str) -> bool {
        let origin = origin.trim_end_matches('/');
        if self
            .allowed_origins
            .iter()
            .any(|allowed| allowed.eq_ignore_ascii_case(origin))
        {
            return true;
        }
        let Some(authority) = origin_authority(origin) else {
            return false;
        };
        let host = authority_host(authority);
        is_loopback_host(host) || host.eq_ignore_ascii_case("tauri.localhost")
    }

    /// Whether a server without a token may answer for this Host. A rebound
    /// domain still sends its own name here, so only names the user chose
    /// pass. Ports are ignored: port mappings change them, and a rebinding
    /// attacker does not control them.
    fn is_allowed_host(&self, host: &str) -> bool {
        let host = authority_host(host);
        is_loopback_host(host)
            || self
                .bind_host
                .as_deref()
                .is_some_and(|bind| bind.eq_ignore_ascii_case(host))
            || self.allowed_origins.iter().any(|origin| {
                let authority = origin_authority(origin).unwrap_or(origin);
                authority_host(authority).eq_ignore_ascii_case(host)
            })
    }

    fn check(&self, method: &Method, uri: &Uri, headers: &HeaderMap) -> Result<(), &'static str> {
        let host = request_host(uri, headers);
        if !self.has_token && !host.is_some_and(|host| self.is_allowed_host(host)) {
            return Err(HOST_REJECTED);
        }

        let site = header_str(headers, "sec-fetch-site");
        // `None`: no Origin header. An unreadable one counts as untrusted.
        let origin_allowed = headers.get(header::ORIGIN).map(|origin| {
            origin.to_str().is_ok_and(|origin| {
                self.is_trusted_origin(origin)
                    || host.is_some_and(|host| origin_matches_host(origin, host))
                    // A proxy that rewrites Host hides the match, but the
                    // browser's own verdict survives. It also says
                    // "same-origin" for a rebound domain, so it only counts
                    // when a token is still required afterwards.
                    || (self.has_token && site == Some("same-origin"))
            })
        });

        let websocket = header_str(headers, "upgrade")
            .is_some_and(|upgrade| upgrade.eq_ignore_ascii_case("websocket"));
        let read_only =
            !websocket && matches!(*method, Method::GET | Method::HEAD | Method::OPTIONS);
        if !read_only && origin_allowed == Some(false) {
            return Err(ORIGIN_REJECTED);
        }

        if site == Some("cross-site") && origin_allowed != Some(true) {
            // Following a link here is fine, and so is downloading an export
            // from another node: browsers differ on whether that click counts
            // as a navigation, and the download checks its own ticket.
            let opened_by_user = header_str(headers, "sec-fetch-mode") == Some("navigate")
                || uri.path().starts_with("/api/transfer/exports/");
            if !(read_only && opened_by_user) {
                return Err(ORIGIN_REJECTED);
            }
        }
        Ok(())
    }
}

/// Middleware for every route, including static files and WebSockets.
pub(crate) async fn enforce(
    State(policy): State<Arc<RequestPolicy>>,
    request: Request,
    next: Next,
) -> Response {
    let verdict = policy.check(request.method(), request.uri(), request.headers());
    match verdict {
        Ok(()) => next.run(request).await,
        Err(reason) => {
            tracing::warn!(
                "Rejected {} {} (host {:?}, origin {:?}): {reason}",
                request.method(),
                request.uri().path(),
                request.headers().get(header::HOST),
                request.headers().get(header::ORIGIN),
            );
            (StatusCode::FORBIDDEN, reason).into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const LAN: &str = "192.168.1.5:3000";

    fn policy(has_token: bool, allowed: &[&str]) -> RequestPolicy {
        let allowed: Vec<String> = allowed.iter().map(|origin| origin.to_string()).collect();
        RequestPolicy::new(has_token, "0.0.0.0", &allowed)
    }

    fn check(
        policy: &RequestPolicy,
        method: Method,
        path: &str,
        headers: &[(&'static str, &str)],
    ) -> bool {
        let mut map = HeaderMap::new();
        for (name, value) in headers {
            map.insert(*name, value.parse().unwrap());
        }
        policy.check(&method, &path.parse().unwrap(), &map).is_ok()
    }

    #[test]
    fn without_a_token_only_known_hosts_are_answered() {
        let open = policy(false, &["https://asv.example.com", "nas.lan:8080"]);
        for host in [
            "localhost",
            "LOCALHOST:3000",
            "127.0.0.1:3000",
            "127.1.2.3:8080",
            "[::1]:3000",
            "asv.example.com",
            "asv.example.com:8443",
            "nas.lan:8080",
        ] {
            assert!(
                check(&open, Method::GET, "/api/projects", &[("host", host)]),
                "{host}"
            );
        }
        for host in [
            "evil.example",
            "evil.example:3000",
            "localhost.evil.example:3000",
            "127.0.0.1.evil.example",
            "0.0.0.0:3000",
            LAN,
            "[2001:db8::1]:3000",
            "",
        ] {
            for path in ["/", "/ws", "/api/projects"] {
                assert!(
                    !check(&open, Method::GET, path, &[("host", host)]),
                    "{host} {path}"
                );
            }
        }
        assert!(!check(&open, Method::GET, "/", &[]), "missing Host");
        // HTTP/2 carries the host in the request target.
        assert!(check(&open, Method::GET, "http://localhost:3000/", &[]));
        assert!(!check(&open, Method::GET, "http://evil.example/", &[]));
    }

    #[test]
    fn a_rebound_domain_is_rejected_even_though_it_is_same_origin() {
        let rebound = [
            ("host", "evil.example:3000"),
            ("origin", "http://evil.example:3000"),
            ("sec-fetch-site", "same-origin"),
        ];
        assert!(!check(
            &policy(false, &[]),
            Method::POST,
            "/api/models",
            &rebound
        ));
    }

    #[test]
    fn an_explicit_bind_address_is_an_allowed_host() {
        let bound = RequestPolicy::new(false, "192.168.1.5", &[]);
        assert!(check(&bound, Method::GET, "/", &[("host", LAN)]));
        assert!(!check(
            &bound,
            Method::GET,
            "/",
            &[("host", "evil.example:3000")]
        ));
        let bound = RequestPolicy::new(false, "[fd00::5]", &[]);
        assert!(check(
            &bound,
            Method::GET,
            "/",
            &[("host", "[fd00::5]:3000")]
        ));
    }

    #[test]
    fn a_token_makes_any_host_acceptable() {
        let secured = policy(true, &[]);
        for host in [LAN, "asv.example.com"] {
            assert!(
                check(&secured, Method::GET, "/", &[("host", host)]),
                "{host}"
            );
        }
    }

    #[test]
    fn command_line_clients_need_no_origin() {
        for method in [Method::POST, Method::PUT, Method::DELETE] {
            assert!(check(
                &policy(false, &[]),
                method.clone(),
                "/api/sessions",
                &[("host", "127.0.0.1:3000")]
            ));
            assert!(check(
                &policy(true, &[]),
                method,
                "/api/sessions",
                &[("host", LAN)]
            ));
        }
    }

    #[test]
    fn writes_and_websockets_accept_same_origin_and_trusted_pages() {
        let secured = policy(true, &[" https://asv.example.com/ "]);
        for origin in [
            "http://192.168.1.5:3000",
            "http://localhost:1420",
            "http://127.0.0.1:5173",
            "http://[::1]:3000",
            "tauri://localhost",
            "http://tauri.localhost",
            "https://tauri.localhost",
            "https://asv.example.com",
        ] {
            let headers = [("host", LAN), ("origin", origin)];
            assert!(
                check(&secured, Method::POST, "/api/sessions/fork", &headers),
                "{origin}"
            );
            let headers = [
                ("host", LAN),
                ("origin", origin),
                ("upgrade", "websocket"),
                ("sec-fetch-site", "cross-site"),
            ];
            assert!(
                check(&secured, Method::GET, "/ws/chat", &headers),
                "{origin}"
            );
        }
    }

    #[test]
    fn writes_and_websockets_reject_other_sites() {
        for has_token in [false, true] {
            let policy = policy(has_token, &[]);
            for origin in [
                "https://evil.example",
                "http://localhost.evil.example",
                "http://192.168.1.6:3000",
                "null",
            ] {
                let base = [("host", "127.0.0.1:3000"), ("origin", origin)];
                for method in [Method::POST, Method::PUT, Method::PATCH, Method::DELETE] {
                    assert!(
                        !check(&policy, method.clone(), "/api/sessions", &base),
                        "{method} {origin}"
                    );
                }
                let upgrade = [
                    ("host", "127.0.0.1:3000"),
                    ("origin", origin),
                    ("upgrade", "WebSocket"),
                ];
                assert!(
                    !check(&policy, Method::GET, "/ws/chat", &upgrade),
                    "{origin}"
                );
            }
        }
    }

    #[test]
    fn reverse_proxies_are_recognised_as_same_origin() {
        let secured = policy(true, &[]);
        // Host passed through, TLS terminated by the proxy.
        for host in ["asv.example.com", "asv.example.com:443"] {
            assert!(
                check(
                    &secured,
                    Method::POST,
                    "/api/bookmarks",
                    &[("host", host), ("origin", "https://asv.example.com")]
                ),
                "{host}"
            );
        }
        // Host rewritten to the upstream address.
        let rewritten = |site| {
            [
                ("host", "127.0.0.1:3000"),
                ("origin", "https://asv.example.com"),
                ("sec-fetch-site", site),
            ]
        };
        assert!(check(
            &secured,
            Method::POST,
            "/api/bookmarks",
            &rewritten("same-origin")
        ));
        assert!(!check(
            &secured,
            Method::POST,
            "/api/bookmarks",
            &rewritten("cross-site")
        ));
        // Without a token the browser's verdict alone is not enough.
        assert!(!check(
            &policy(false, &[]),
            Method::POST,
            "/api/bookmarks",
            &rewritten("same-origin")
        ));
        assert!(check(
            &policy(false, &["https://asv.example.com"]),
            Method::POST,
            "/api/bookmarks",
            &rewritten("same-origin")
        ));
    }

    #[test]
    fn cross_site_reads_are_limited_to_navigation_and_trusted_pages() {
        let open = policy(false, &[]);
        let host = ("host", "127.0.0.1:3000");
        let cross_site = ("sec-fetch-site", "cross-site");
        // A link on another site, or in a mail client.
        assert!(check(
            &open,
            Method::GET,
            "/",
            &[host, cross_site, ("sec-fetch-mode", "navigate")]
        ));
        // <img src="http://127.0.0.1:3000/api/…">
        assert!(!check(
            &open,
            Method::GET,
            "/api/projects?source=claude&rebuild=true",
            &[host, cross_site, ("sec-fetch-mode", "no-cors")]
        ));
        assert!(!check(
            &open,
            Method::GET,
            "/api/projects",
            &[host, cross_site, ("origin", "https://evil.example")]
        ));
        // The desktop app browsing this server as a remote node.
        assert!(check(
            &open,
            Method::GET,
            "/api/projects",
            &[host, cross_site, ("origin", "http://tauri.localhost")]
        ));
        // Archive downloaded from another node.
        assert!(check(
            &open,
            Method::GET,
            "/api/transfer/exports/abc/download",
            &[host, cross_site, ("sec-fetch-mode", "no-cors")]
        ));
        // A cross-site form post is a navigation too, but not a read.
        assert!(!check(
            &open,
            Method::POST,
            "/api/recyclebin/empty",
            &[host, cross_site, ("sec-fetch-mode", "navigate")]
        ));
    }
}
