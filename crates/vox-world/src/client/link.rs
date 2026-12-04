//! The link to a world server: addresses (portals, proxies), and how the desktop dials one
//! (the connection itself is vox-link's; the browser's is in `web_link`).

use super::*;

/// `ws://host:port` as given, or with `/ws` added; `http(s)://` becomes `ws(s)://`.
/// A portal's address: `:7781` is the world on port 7781 of the same host as `current`, or,
/// behind a proxy that puts worlds at `/w/<name>/ws` (as vox.fail does, by port or by a named
/// world such as an atlas tile), the same host's `/w/7781/ws`. `/some/path` is a path on the same
/// host. Anything else is a full address.
pub fn portal_url(current: Option<&str>, target: &str) -> String {
    let t = target.trim();
    let cur = current.unwrap_or("ws://127.0.0.1:7780/ws");
    let (scheme, rest) = cur.split_once("://").unwrap_or(("ws", cur));
    let (hostport, path) = rest.split_once('/').unwrap_or((rest, ""));
    if t.starts_with('/') {
        return format!("{scheme}://{hostport}{t}");
    }
    let Some(port) = t.strip_prefix(':') else { return t.to_string() };
    // worlds behind a proxy, by name or port in the path: the same kind of path leads on
    if path.strip_prefix("w/").and_then(|p| p.split('/').next()).is_some_and(|n| !n.is_empty()) {
        return format!("{scheme}://{hostport}/w/{port}/ws");
    }
    // the host without its port (an IPv6 address keeps its brackets)
    let host = match hostport.rfind(':') {
        Some(i) if !hostport[i..].contains(']') => &hostport[..i],
        _ => hostport,
    };
    format!("{scheme}://{host}:{port}/ws")
}

/// The host of a world address, without scheme, port or path.
pub(super) fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    let hostport = rest.split('/').next().unwrap_or("");
    match hostport.rfind(':') {
        Some(i) if !hostport[i..].contains(']') => &hostport[..i],
        _ => hostport,
    }
    .to_ascii_lowercase()
}

/// The websocket form of an address: `http://` becomes `ws://`, `https://` becomes `wss://`, an
/// existing `ws://` or `wss://` stays as it is, and a bare host gets `ws://`. Nothing is trimmed;
/// the caller does that. Shared by the game and the avatar app, so the rewrite lives in one place
/// (vox-link is native-only and this runs in the browser too).
pub fn ws_scheme(url: &str) -> String {
    if let Some(r) = url.strip_prefix("http://") {
        format!("ws://{r}")
    } else if let Some(r) = url.strip_prefix("https://") {
        format!("wss://{r}")
    } else if url.starts_with("ws://") || url.starts_with("wss://") {
        url.to_string()
    } else {
        format!("ws://{url}")
    }
}

pub fn ws_url(url: &str) -> String {
    let u = ws_scheme(url.trim().trim_end_matches('/'));
    if u.ends_with("/ws") { u } else { format!("{u}/ws") }
}

/// How the desktop dials a world server (vox-link does the rest): the "Can't reach" status is
/// what a portal trip watches for to turn back, a goodbye ends it, and anything queued while
/// disconnected is stale because the hello must go first.
#[cfg(not(target_arch = "wasm32"))]
pub(super) struct WorldDial {
    pub url: String,
}

#[cfg(not(target_arch = "wasm32"))]
impl vox_link::Dial<()> for WorldDial {
    fn address(&mut self, _: &dyn Fn(())) -> Result<String, String> {
        Ok(self.url.clone())
    }
    fn refused(&mut self, _status: u16, error: &str) -> String {
        format!("Can't reach the world: {error}")
    }
    fn goodbye(&self, message: &[u8]) -> bool {
        matches!(wire::decode::<ToClient>(message), Ok(ToClient::Bye { .. }))
    }
    fn drop_stale(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_port_portal_from_a_named_world_path_stays_on_the_proxy() {
        // from a planet's tile, the world is named in the path, not by a port
        assert_eq!(portal_url(Some("wss://vox.fail/w/atlas-home-39-154/ws"), ":7781"), "wss://vox.fail/w/7781/ws");
        assert_eq!(portal_url(Some("wss://vox.fail/w/7780/ws"), ":7781"), "wss://vox.fail/w/7781/ws");
        // a plain path is still a path on the same host
        assert_eq!(portal_url(Some("wss://vox.fail/w/atlas-home-39-154/ws"), "/yard/ws"), "wss://vox.fail/yard/ws");
    }

    #[test]
    fn ws_scheme_takes_the_five_forms() {
        assert_eq!(ws_scheme("http://relay.example:7779"), "ws://relay.example:7779");
        assert_eq!(ws_scheme("https://relay.example"), "wss://relay.example");
        assert_eq!(ws_scheme("ws://127.0.0.1:7780/ws"), "ws://127.0.0.1:7780/ws");
        assert_eq!(ws_scheme("wss://vox.fail/w/7780/ws"), "wss://vox.fail/w/7780/ws");
        assert_eq!(ws_scheme("relay.example:7779"), "ws://relay.example:7779");
    }

    #[test]
    fn ws_url_adds_the_path_after_the_scheme() {
        assert_eq!(ws_url("http://h:7780/"), "ws://h:7780/ws");
        assert_eq!(ws_url("  https://w.example/ "), "wss://w.example/ws");
        assert_eq!(ws_url("ws://h:7780/ws"), "ws://h:7780/ws");
    }
}
