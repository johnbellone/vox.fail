//! The scrubber: removes what must never leave the player's machine from the text of a log line,
//! a message or a backtrace, before a bundle is written (design section 2, "Scrubbing").
//!
//! Every rule is a small function so that each can be tested alone; [`scrub`] runs them in order.
//! The rules run on the player's machine, so a bug here leaks data: each rule has its own test.
//! Pure string work, so it builds for wasm32 as well: the temp folder is passed in, because
//! `std::env::temp_dir()` is not available there.

use regex::{Captures, Regex};
use std::path::Path;
use std::sync::LazyLock;

/// Words that make a `name=value` pair secret when one segment of its name is that word (segments
/// split on `_`, `-` or `.`: `api_key`, `auth-token`). The design's list (`token`, `ticket`,
/// `code`, `key`, `secret`, `session`, `auth`, `sig`), with `password` added. A word that only
/// contains one of them (`codec`, `design`, `author`, `monkey`) is not a secret name.
const SECRET_WORDS: [&str; 10] = ["token", "ticket", "code", "key", "secret", "session", "auth", "authorization", "sig", "password"];

/// What stands in for a removed secret.
pub const REMOVED: &str = "[removed]";

/// The folders that are replaced by a short name, found on this machine.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Homes {
    /// The home folders (`HOME`, `USERPROFILE`), replaced by `~`.
    pub home: Vec<String>,
    /// The Vox folder, replaced by `<vox>`.
    pub vox: Option<String>,
    /// The temp folder, replaced by `<tmp>`.
    pub temp: Option<String>,
}

impl Homes {
    /// The folders of this machine: the environment's home folders, the Vox folder `vox`, and the
    /// temp folder `temp`. The caller finds the temp folder (`std::env::temp_dir()`), so this
    /// stays pure.
    pub fn from_env(vox: &Path, temp: &Path) -> Homes {
        let env = |k: &str| std::env::var(k).ok().filter(|v| !v.trim().is_empty());
        Homes {
            home: [env("HOME"), env("USERPROFILE")].into_iter().flatten().collect(),
            vox: Some(vox.to_string_lossy().into_owned()),
            temp: Some(temp.to_string_lossy().into_owned()),
        }
    }
}

/// The rules' regular expressions. They are built once: a bundle runs each rule on every log
/// line and every frame, and building a regex is the slow part.
struct Rules {
    windows_home: Regex,
    unix_home: Regex,
    ws_host: Regex,
    /// `scheme://user:pass@`, the userinfo of any URL (a password may sit there).
    userinfo: Regex,
    bearer: Regex,
    /// `name=value`, `name: value`, quoted or not, with `Some(` or `Bearer ` before the value.
    pair: Regex,
    /// A sign-in token or a ticket: `v1.<claims>.<signature>` or `t1.<...>.<...>`, both parts
    /// base64url (`vox_core::auth`).
    token: Regex,
    steam: Regex,
    hex: Regex,
    ipv4: Regex,
    ipv6_bracketed: Regex,
    /// Group 1 is the character before the address (so a Rust path such as `vox::files` is not
    /// taken for one, and neither is `Add>::add` or `(x)::y`), group 2 the address.
    ipv6: Regex,
}

fn regex(pattern: &str) -> Regex {
    Regex::new(pattern).expect("static regex")
}

static RULES: LazyLock<Rules> = LazyLock::new(|| {
    // one group of 1 to 4 hex digits; an IPv6 address is groups joined by colons
    const HEX: &str = "[0-9A-Fa-f]{1,4}";
    // `::` compressed, or all eight groups
    let addr = format!("(?:{HEX}(?::{HEX})*)?::(?:{HEX}(?::{HEX})*)?|{HEX}(?::{HEX}){{7}}");
    Rules {
        windows_home: regex(r#"(?i)[a-z]:[\\/]users[\\/][^\\/"'\r\n]+"#),
        unix_home: regex(r#"(?i)/(?:home|users)/[^/\s"']+"#),
        ws_host: regex(r#"\bwss?://[^/\s"']+"#),
        // greedy to the last `@` before the path, so a raw `@` in a password goes too
        userinfo: regex(r#"(?P<scheme>\b[A-Za-z][A-Za-z0-9+.\-]*://)[^/\s"']+@"#),
        bearer: regex(r#"(?i)\bbearer\s+(?:"[^"\n]*"?|'[^'\n]*'?|[A-Za-z0-9._~+/=\-]+)"#),
        pair: regex(
            r#"(?P<name>["']?[A-Za-z0-9_.\-]+["']?)(?P<sep>\s*[=:]\s*)(?P<pre>Some\(|Bearer\s+)?(?P<val>"[^"\n]*"?|'[^'\n]*'?|[^\s&;,"'():]*)"#,
        ),
        token: regex(r"\b[vt]1\.[A-Za-z0-9_\-]{8,}\.[A-Za-z0-9_\-]{8,}"),
        steam: regex(r"\b[0-9]{17}\b"),
        hex: regex(r"\b[0-9a-fA-F]{32,}\b"),
        ipv4: regex(r"\b(?:[0-9]{1,3}\.){3}[0-9]{1,3}\b"),
        ipv6_bracketed: regex(&format!(r"\[({addr})\]")),
        ipv6: regex(&format!(r"(^|[^A-Za-z0-9_:>)\]])({addr})\b")),
    }
});

/// Scrubs `text` with every rule, in order. Newlines are kept, so a backtrace keeps its lines.
pub fn scrub(text: &str, homes: &Homes) -> String {
    let lines: Vec<String> = text.split('\n').map(clean_line).collect();
    let out = replace_homes(&lines.join("\n"), homes);
    let out = userinfo(&out);
    let out = ws_hosts(&out);
    let out = secret_bearer(&out);
    let out = secret_pairs(&out);
    let out = secret_shapes(&out);
    // IPv4 before IPv6, so an IPv4 tail of an IPv6 address (`::ffff:1.2.3.4`) goes in one step
    let out = ipv4(&out);
    ipv6(&out)
}

/// Control characters become spaces (so a line break cannot forge a log line), and a URL or a
/// query loses everything from `?` or `#`. The launcher's rule (`bins/vox-launcher/src/lib.rs`).
pub fn clean_line(line: &str) -> String {
    let clean: String = line.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
    clean
        .split(' ')
        .map(|word| match word.find(['?', '#']) {
            Some(cut) if word.contains("://") || word[cut..].contains('=') => &word[..cut],
            _ => word,
        })
        .collect::<Vec<_>>()
        .join(" ")
}

/// The Vox and temp folders, then the home folders, become `<vox>`, `<tmp>` and `~`; then any
/// other home folder (`C:\Users\name`, `/home/name`, `/Users/name`) becomes `~`, since a backtrace
/// from a build machine names its own folder.
pub fn replace_homes(text: &str, homes: &Homes) -> String {
    let mut out = text.to_string();
    if let Some(vox) = &homes.vox {
        out = replace_prefix(&out, vox, "<vox>");
    }
    if let Some(temp) = &homes.temp {
        out = replace_prefix(&out, temp, "<tmp>");
    }
    for home in &homes.home {
        out = replace_prefix(&out, home, "~");
    }
    // the same, for a folder the machine does not know (a path from another system). A Windows
    // user name may hold a space (`Jo Smith`), so its name runs to the next separator; a name
    // that runs on is cut too early otherwise, and the rest of it would show
    let out = RULES.windows_home.replace_all(&out, "~").into_owned();
    RULES.unix_home.replace_all(&out, "~").into_owned()
}

/// Replaces `prefix` (matched without regard to case, with `\` and `/` alike) where it starts a
/// path component: the next character must end the name, so `/home/al` does not match
/// `/home/alice`. A prefix shorter than three characters (a root) is left alone.
fn replace_prefix(text: &str, prefix: &str, with: &str) -> String {
    let prefix: Vec<char> = prefix.trim_end_matches(['/', '\\']).chars().map(fold).collect();
    if prefix.len() < 3 {
        return text.to_string();
    }
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::with_capacity(text.len());
    let mut i = 0;
    while i < chars.len() {
        let end = i + prefix.len();
        let same = end <= chars.len() && chars[i..end].iter().map(|&c| fold(c)).eq(prefix.iter().copied());
        let ends_name = chars.get(end).is_none_or(|c| matches!(c, '/' | '\\' | '"' | '\'' | ' ' | ',' | ')' | ':'));
        if same && ends_name {
            out.push_str(with);
            i = end;
        } else {
            out.push(chars[i]);
            i += 1;
        }
    }
    out
}

/// The character compared when matching a path: lower case, and `\` as `/`.
fn fold(c: char) -> char {
    if c == '\\' { '/' } else { c.to_ascii_lowercase() }
}

/// The userinfo of a URL (`user:pass@` after `scheme://`) is removed, whatever the scheme: a
/// password in an address is a secret, and the host is kept so the line still says where it went.
pub fn userinfo(text: &str) -> String {
    RULES.userinfo.replace_all(text, "${scheme}").into_owned()
}

/// The host of a `ws://` or `wss://` address becomes `[host]`. The bundle never needs the server
/// a player went to (a portal's other world, or a neighbour's), and the scheme stays so the line
/// still reads as an address.
pub fn ws_hosts(text: &str) -> String {
    RULES.ws_host.replace_all(text, "ws://[host]").into_owned()
}

/// `Bearer <token>` loses its token wherever it appears, with or without a header name.
pub fn secret_bearer(text: &str) -> String {
    RULES.bearer.replace_all(text, "Bearer [removed]").into_owned()
}

/// Secret words in a name (`token`, `ticket`, ...) lose their value, whether the pair is written
/// `token=abc`, `token="a b"`, `"token":"x"`, `token: Some("x")` (a `Debug` print) or `token: x`.
/// The value of an unquoted pair ends at a space, `&`, `;`, a comma, a quote or a colon; a quoted
/// one ends at its closing quote (or the end of the line, if it is never closed). `auth::sign` is
/// a Rust path, not a pair, and is left as it is.
pub fn secret_pairs(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut last = 0;
    for caps in RULES.pair.captures_iter(text) {
        let whole = caps.get(0).expect("group 0 always matches");
        let Some(value) = pair_value(&caps, &text[..whole.start()]) else {
            continue;
        };
        out.push_str(&text[last..whole.start()]);
        out.push_str(&value);
        last = whole.end();
    }
    out.push_str(&text[last..]);
    out
}

/// What a pair becomes when its name is secret, or `None` to leave it as it is. `before` is the
/// text ahead of the match.
fn pair_value(caps: &Captures, before: &str) -> Option<String> {
    let sep = &caps["sep"];
    let val = &caps["val"];
    if val.is_empty() && !sep.contains('=') {
        return None;
    }
    let name = &caps["name"];
    if !is_secret_name(name) {
        return None;
    }
    // `name: value` is also how prose reads ("launch code: x"), so a colon pair counts only where
    // a name starts a line or a list. A quoted name (JSON) and an `=` pair always count.
    let colon = !sep.contains('=');
    if colon && !name.starts_with(['"', '\'']) && !starts_pair(before) {
        return None;
    }
    let pre = caps.name("pre").map_or("", |m| m.as_str());
    Some(format!("{name}{sep}{pre}{REMOVED}"))
}

/// Whether the text ahead of a name starts a list or a line: nothing but spaces before it on its
/// line, one of `{ ( [ , ;` (a `Debug` print, a list), or a log's time stamp (`10:00:01 password: x`).
fn starts_pair(before: &str) -> bool {
    let line = before.rsplit('\n').next().unwrap_or("");
    let t = line.trim_end_matches([' ', '\t']);
    t.is_empty() || t.ends_with(['{', '(', '[', ',', ';']) || is_stamp(t)
}

/// Whether `s` is a log's time stamp: `10:00:01` or `10:00`, with a fraction of the seconds and
/// optional brackets (`[10:00:01.250]`).
fn is_stamp(s: &str) -> bool {
    let s = s.strip_prefix('[').and_then(|r| r.strip_suffix(']')).unwrap_or(s);
    let parts: Vec<&str> = s.split(':').collect();
    let last = parts.len().saturating_sub(1);
    (2..=3).contains(&parts.len())
        && parts.iter().enumerate().all(|(i, p)| {
            let whole = if i == last { p.split_once('.').map_or(*p, |(w, _)| w) } else { p };
            (1..=2).contains(&whole.len()) && whole.bytes().all(|b| b.is_ascii_digit())
        })
}

/// Whether a pair's name is a secret name: one of its words is one of [`SECRET_WORDS`]
/// (`api_key`, `auth_token`, `token`, `accessToken`). Quotes around the name do not count.
fn is_secret_name(name: &str) -> bool {
    words(name).iter().any(|w| SECRET_WORDS.iter().any(|s| w.eq_ignore_ascii_case(s)))
}

/// Whether a name (a flag's, `directory-key`, or a field's) names a secret: one of its words is
/// a secret word. The same test the pairs rule uses.
pub fn secret_name(name: &str) -> bool {
    is_secret_name(name)
}

/// The words of a name. They are split on `_`, `-` and `.`, and on a camel case break: a capital
/// after a lower-case letter or digit (`accessToken`), or the last capital of an acronym before a
/// lower-case one (`APIKey`). A name in one case (`sessionid`) is one word.
fn words(name: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in name.trim_matches(['"', '\'']).split(['_', '-', '.']) {
        let chars: Vec<char> = part.chars().collect();
        let mut word = String::new();
        for (i, &c) in chars.iter().enumerate() {
            let prev = i.checked_sub(1).map(|p| chars[p]);
            let next = chars.get(i + 1).copied();
            let breaks = c.is_uppercase()
                && prev.is_some_and(|p| {
                    p.is_lowercase() || p.is_ascii_digit() || (p.is_uppercase() && next.is_some_and(char::is_lowercase))
                });
            if breaks && !word.is_empty() {
                out.push(std::mem::take(&mut word));
            }
            word.push(c);
        }
        if !word.is_empty() {
            out.push(word);
        }
    }
    out
}

/// Shapes that are secrets wherever they appear: a sign-in token or a ticket (`v1.` or `t1.`),
/// a 17-digit Steam id, and any run of 32 or more hex digits (a key or a hash of one).
pub fn secret_shapes(text: &str) -> String {
    let out = RULES.token.replace_all(text, REMOVED).into_owned();
    let out = RULES.steam.replace_all(&out, REMOVED).into_owned();
    RULES.hex.replace_all(&out, REMOVED).into_owned()
}

/// IPv4 addresses (four numbers of at most three digits, each at most 255) are removed. A
/// version such as `0.4.0` has three parts and stays.
pub fn ipv4(text: &str) -> String {
    RULES
        .ipv4
        .replace_all(text, |caps: &Captures| {
            let real = caps[0].split('.').all(|octet| octet.parse::<u16>().is_ok_and(|n| n <= 255));
            if real { REMOVED.to_string() } else { caps[0].to_string() }
        })
        .into_owned()
}

/// IPv6 addresses are removed, both `[2001:db8::7]` (as in a socket address) and bare (`::1`,
/// `fe80::1ff:fe23:4567:890a`, all eight groups). A time such as `10:00:00` has no `::` and is
/// not eight groups, so it stays; so does a Rust path (`vox_world::files`).
pub fn ipv6(text: &str) -> String {
    let out = RULES.ipv6_bracketed.replace_all(text, REMOVED).into_owned();
    RULES
        .ipv6
        .replace_all(&out, |caps: &Captures| {
            // a bare `::` is the unspecified address, and also what a path's `::` matches
            if &caps[2] == "::" { caps[0].to_string() } else { format!("{}{REMOVED}", &caps[1]) }
        })
        .into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use vox_core::auth::{self, Character, Claims, Ticket};

    fn none() -> Homes {
        Homes::default()
    }

    fn key() -> auth::SigningKey {
        auth::key_from_seed([7; 32])
    }

    fn claims() -> Claims {
        Claims {
            account: 42,
            name: "Sam".into(),
            character: Character::default(),
            issued: 1_800_000_000,
            expires: 1_800_086_400,
        }
    }

    #[test]
    fn a_windows_home_path_becomes_tilde_and_the_vox_folder_becomes_vox() {
        let text = r"panicked at C:\Users\runneradmin\.cargo\registry\src\lib.rs:4";
        assert_eq!(scrub(text, &none()), r"panicked at ~\.cargo\registry\src\lib.rs:4");
        let homes = Homes { vox: Some(r"C:\Users\jo\AppData\Roaming\Vox".into()), ..Homes::default() };
        assert_eq!(scrub(r"[log] c:/users/JO/appdata/roaming/vox/vox.log", &homes), "[log] <vox>/vox.log");
    }

    #[test]
    fn a_windows_user_name_with_a_space_is_removed_whole() {
        assert_eq!(scrub(r"at C:\Users\Jo Smith\.cargo\x", &none()), r"at ~\.cargo\x");
    }

    #[test]
    fn a_macos_or_linux_home_folder_becomes_tilde() {
        assert_eq!(scrub("/Users/jo/Library/Logs/vox.log", &none()), "~/Library/Logs/vox.log");
        assert_eq!(scrub("/home/jo/.local/share/vox/vox.log", &none()), "~/.local/share/vox/vox.log");
        // a longer name that starts the same is not the folder named
        let homes = Homes { vox: Some("/data/vox".into()), ..Homes::default() };
        assert_eq!(scrub("/data/vox2/x /data/vox/y", &homes), "/data/vox2/x <vox>/y");
    }

    #[test]
    fn a_token_pair_loses_its_value() {
        assert_eq!(scrub("sign-in token=abc123 done", &none()), "sign-in token=[removed] done");
        assert_eq!(scrub("session_id=9f2;next", &none()), "session_id=[removed];next");
        assert_eq!(scrub("name=Sam", &none()), "name=Sam");
    }

    #[test]
    fn a_secret_word_is_a_whole_segment_of_the_name() {
        assert_eq!(scrub("api_key=abc", &none()), "api_key=[removed]");
        assert_eq!(scrub("auth_token=abc x", &none()), "auth_token=[removed] x");
        assert_eq!(scrub("auth-token=abc x", &none()), "auth-token=[removed] x");
        assert_eq!(scrub("auth_token: x", &none()), "auth_token: [removed]");
        assert_eq!(scrub("token=abc", &none()), "token=[removed]");
    }

    #[test]
    fn a_word_that_only_contains_a_secret_word_is_not_scrubbed() {
        let plain = "codec=h264 decode=1 design=2 signal=3 author=4 monkey=5 keyboard=6";
        assert_eq!(scrub(plain, &none()), plain);
        assert_eq!(scrub("launch code: x", &none()), "launch code: x");
        assert_eq!(scrub("Login { codec: Some(x) }", &none()), "Login { codec: Some(x) }");
    }

    #[test]
    fn a_colon_pair_at_a_line_start_or_in_a_list_is_scrubbed() {
        assert_eq!(scrub("line\ntoken: x", &none()), "line\ntoken: [removed]");
        assert_eq!(scrub("[token: x ]", &none()), "[token: [removed] ]");
        assert_eq!(scrub("a, token: x", &none()), "a, token: [removed]");
    }

    #[test]
    fn a_colon_pair_after_a_time_stamp_is_scrubbed() {
        assert_eq!(scrub("10:00:01 password: hunter2", &none()), "10:00:01 password: [removed]");
        assert_eq!(scrub("[10:00:01.250] token: x", &none()), "[10:00:01.250] token: [removed]");
        // prose after a time stamp is not a pair
        assert_eq!(scrub("10:00:01 launch code: x", &none()), "10:00:01 launch code: x");
        // known gap: a pair nested after a label (`Error: token: x`) is read as the label's value
        // and kept (docs/design/support-bundles.md, the scrubber's limits)
        assert_eq!(scrub("Error: token: x", &none()), "Error: token: x");
    }

    #[test]
    fn a_camel_case_word_of_a_name_is_a_secret_word() {
        assert_eq!(scrub("accessToken: x", &none()), "accessToken: [removed]");
        assert_eq!(scrub("sessionId=abc y", &none()), "sessionId=[removed] y");
        assert_eq!(scrub("APIKey=abc y", &none()), "APIKey=[removed] y");
        // a name in one case is one word, and a word that only contains a secret word stays
        assert_eq!(scrub("sessionid=abc y", &none()), "sessionid=abc y");
        assert_eq!(scrub("codec=x monkey=y", &none()), "codec=x monkey=y");
    }

    #[test]
    fn a_quoted_pair_loses_all_of_its_value() {
        assert_eq!(scrub(r#"connect token="a b" ok"#, &none()), "connect token=[removed] ok");
        // a quote that is never closed takes the rest of the line
        assert_eq!(scrub(r#"token="abc def"#, &none()), "token=[removed]");
    }

    #[test]
    fn a_colon_pair_and_a_json_pair_lose_their_value() {
        assert_eq!(scrub(r#"{"token":"x"}"#, &none()), r#"{"token":[removed]}"#);
        assert_eq!(scrub("ticket: 9f2c1 arrive", &none()), "ticket: [removed] arrive");
    }

    #[test]
    fn a_debug_print_of_an_option_loses_its_value_and_keeps_the_wrapper() {
        assert_eq!(scrub(r#"Login { token: Some("abc") }"#, &none()), r#"Login { token: Some([removed]) }"#);
        assert_eq!(scrub("session: Some(abc)", &none()), "session: Some([removed])");
    }

    #[test]
    fn a_bearer_token_is_removed_with_or_without_a_header_name() {
        assert_eq!(scrub("Authorization: Bearer abc.def-1 end", &none()), "Authorization: Bearer [removed] end");
        assert_eq!(scrub("sent bearer xyz", &none()), "sent Bearer [removed]");
        assert_eq!(scrub(r#"Authorization: Bearer "abc""#, &none()), "Authorization: Bearer [removed]");
    }

    #[test]
    fn a_rust_path_is_not_a_pair() {
        assert_eq!(scrub("at vox_core::auth::sign", &none()), "at vox_core::auth::sign");
        assert_eq!(scrub("at auth::sign_ticket", &none()), "at auth::sign_ticket");
    }

    #[test]
    fn a_query_string_is_cut_from_a_url() {
        assert_eq!(scrub("GET /dl/x?token=abc next", &none()), "GET /dl/x next");
        assert_eq!(scrub("https://vox.fail/ok?code=1", &none()), "https://vox.fail/ok");
    }

    #[test]
    fn a_control_character_cannot_forge_a_line() {
        assert_eq!(scrub("ok\x1b[2J\rnext", &none()), "ok [2J next");
        assert_eq!(scrub("one\ntwo", &none()), "one\ntwo");
    }

    #[test]
    fn a_seventeen_digit_steam_id_is_removed() {
        assert_eq!(scrub("steam 76561198012345678 in", &none()), "steam [removed] in");
        // sixteen digits is not a Steam id
        assert_eq!(scrub("count 7656119801234567", &none()), "count 7656119801234567");
    }

    #[test]
    fn a_real_sign_in_token_is_removed_wherever_it_appears() {
        let token = auth::sign(&claims(), &key());
        assert!(token.starts_with("v1."), "{token}");
        assert_eq!(scrub(&format!("token {token} end"), &none()), "token [removed] end");
        // a `Debug` print puts it in quotes
        assert_eq!(scrub(&format!("{token:?}"), &none()), "\"[removed]\"");
    }

    #[test]
    fn a_real_ticket_is_removed_wherever_it_appears() {
        let ticket = Ticket {
            claims: claims(),
            world: "yard".into(),
            arrive: [0.0; 3],
            nonce: 9,
            motion: Default::default(),
        };
        let signed = auth::sign_ticket(&ticket, &key());
        assert!(signed.starts_with("t1."), "{signed}");
        assert_eq!(scrub(&format!("ticket {signed} arrive"), &none()), "ticket [removed] arrive");
    }

    #[test]
    fn a_long_hex_run_is_removed() {
        let key = "0123456789abcdef0123456789abcdef";
        assert_eq!(scrub(&format!("key {key}"), &none()), "key [removed]");
        assert_eq!(scrub("hash 0123abcd", &none()), "hash 0123abcd");
    }

    #[test]
    fn an_ipv4_address_is_removed_and_a_version_is_not() {
        assert_eq!(scrub("connect 203.0.113.7:7780 ok", &none()), "connect [removed]:7780 ok");
        assert_eq!(scrub("vox 0.4.0 at 999.1.1.1", &none()), "vox 0.4.0 at 999.1.1.1");
    }

    #[test]
    fn an_ipv6_address_is_removed_in_brackets_and_bare() {
        assert_eq!(scrub("connect [2001:db8::7]:7780 ok", &none()), "connect [removed]:7780 ok");
        assert_eq!(scrub("at ::1 and fe80::1ff:fe23:4567:890a x", &none()), "at [removed] and [removed] x");
        assert_eq!(scrub("addr 2001:db8:0:0:0:0:0:1 x", &none()), "addr [removed] x");
        // an IPv4 tail of an IPv6 address goes too (the colon before it stays)
        assert_eq!(scrub("from ::ffff:203.0.113.7 y", &none()), "from [removed]:[removed] y");
    }

    #[test]
    fn a_rust_qualified_path_is_not_an_address() {
        let frames = "<usize as core::ops::Add>::add";
        assert_eq!(scrub(frames, &none()), frames);
        let frames = "<Vec<u8> as core::ops::Index<usize>>::index";
        assert_eq!(scrub(frames, &none()), frames);
        assert_eq!(scrub("(x)::y and ]::z", &none()), "(x)::y and ]::z");
    }

    #[test]
    fn a_time_and_a_rust_path_are_not_addresses() {
        assert_eq!(scrub("10:00:00 vox_world::files::set_logger", &none()), "10:00:00 vox_world::files::set_logger");
        assert_eq!(scrub("std::fs::read zz::yy", &none()), "std::fs::read zz::yy");
    }

    #[test]
    fn a_url_loses_its_userinfo_and_keeps_its_host() {
        assert_eq!(
            scrub("--directory-url http://sam:hunter2@vox.example:7700/api x", &none()),
            "--directory-url http://vox.example:7700/api x"
        );
        assert_eq!(scrub("get https://deploy@vox.fail/x", &none()), "get https://vox.fail/x");
        // an address without a scheme is not a URL, and stays
        assert_eq!(scrub("mail sam@vox.example", &none()), "mail sam@vox.example");
        // a raw `@` in the password goes with it
        assert_eq!(scrub("http://sam:p@ss@vox.example/x", &none()), "http://vox.example/x");
    }

    #[test]
    fn a_ws_address_keeps_its_scheme_and_loses_its_host() {
        assert_eq!(scrub("join ws://203.0.113.7:7780/ws now", &none()), "join ws://[host]/ws now");
        assert_eq!(scrub("to wss://vox.example.net/w/7781/ws", &none()), "to ws://[host]/w/7781/ws");
        assert_eq!(scrub("to ws://[::1]:7780/ws", &none()), "to ws://[host]/ws");
    }
}
