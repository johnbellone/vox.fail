//! Support bundles' admission and moderator reads (docs/design/support-bundles.md, section 6, with
//! the owner's decisions of 2026-12: moderators may read a bundle).
//!
//! The Worker stores the bundle in a private R2 bucket and never serves it; this module decides.
//! `POST /api/support/admit` (inside the container only; the Worker refuses it from outside) takes
//! the bundle's length and answers a new id, or 429 when the limiter says no. The id is `S-` and
//! eight Crockford base32 characters (40 random bits). The limiter counts by everyone, by the
//! visitor's address (guests) or by the account (signed in), and keeps no address or account id
//! beyond the window. `POST /api/support/may-read` (inside the container too; the Worker forwards
//! the visitor's cookie) answers yes only for a pack moderator, the same people who review packs.

use super::*;

/// The most a bundle may be: 2 MiB (the same cap as `vox_support::bundle::MAX_FILE`; the Worker
/// checks it first, this is the directory's own check).
pub const MAX_FILE: u64 = 2 * 1024 * 1024;

/// How many bundles a key may send: (in an hour, in a day). A guest is one address.
pub const GUEST: reports::Allowance = (2, 5);
/// One signed-in account.
pub const ACCOUNT: reports::Allowance = (5, 10);
/// Everyone together.
pub const EVERYONE: reports::Allowance = (40, 100);

/// The crockford base32 alphabet: no I, L, O or U.
const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// Whether `s` is an id this module makes: `S-` and eight characters of the alphabet.
pub fn id_ok(s: &str) -> bool {
    s.len() == 10 && s.starts_with("S-") && s[2..].bytes().all(|b| ALPHABET.contains(&b))
}

/// A new id: 40 random bits, five at a time, as eight characters.
pub fn new_id() -> Result<String, String> {
    let mut b = [0u8; 5];
    getrandom::fill(&mut b).map_err(|e| e.to_string())?;
    let mut bits = b.iter().fold(0u64, |n, &x| (n << 8) | x as u64);
    let mut out = String::from("S-");
    let mut chars = [0u8; 8];
    for c in chars.iter_mut().rev() {
        *c = ALPHABET[(bits & 31) as usize];
        bits >>= 5;
    }
    out.push_str(std::str::from_utf8(&chars).unwrap_or(""));
    Ok(out)
}

/// The key a guest's allowance is counted under. An IPv4 address is its own key. An IPv6 address
/// is keyed by its /64: a host holds a whole /64 and can rotate through it for nothing, so one
/// address is not one guest. An IPv4-mapped address (`::ffff:a.b.c.d`) is the IPv4 address.
pub fn guest_key(visitor: &str) -> String {
    match visitor.parse::<std::net::IpAddr>() {
        Ok(std::net::IpAddr::V6(v6)) => match v6.to_ipv4_mapped() {
            Some(v4) => v4.to_string(),
            None => {
                let s = v6.segments();
                format!("{}/64", std::net::Ipv6Addr::new(s[0], s[1], s[2], s[3], 0, 0, 0, 0))
            }
        },
        _ => visitor.to_string(),
    }
}

#[derive(Deserialize)]
pub struct Admit {
    /// the bundle's length in bytes, as the Worker counted it
    pub size: u64,
}

/// `POST /api/support/admit`: a new id for a bundle of `size` bytes, or 429 when the senders are
/// over their allowance. Counted before the Worker reads the body, so a refused sender costs
/// nothing but this call.
pub(crate) async fn admit(
    State(d): State<Directory>,
    ConnectInfo(addr): ConnectInfo<SocketAddr>,
    h: HeaderMap,
    Json(a): Json<Admit>,
) -> Res<Json<Value>> {
    json_only(&h)?;
    if a.size == 0 || a.size > MAX_FILE {
        return Err(ApiError(StatusCode::PAYLOAD_TOO_LARGE, "a support bundle is 1 byte to 2 MiB".into()));
    }
    let mut keys = vec![("support:everyone".to_string(), EVERYONE)];
    match d.account(&h) {
        Some((id, _)) => keys.push((format!("support:account:{id}"), ACCOUNT)),
        None => keys.push((format!("support:guest:{}", guest_key(&d.visitor(addr, &h))), GUEST)),
    }
    if !d.0.support_sent.lock().unwrap_or_else(|e| e.into_inner()).allow(now(), &keys) {
        return Err(ApiError(StatusCode::TOO_MANY_REQUESTS, "that's a lot of reports: try again later".into()));
    }
    let id = new_id().map_err(|_| ApiError(StatusCode::INTERNAL_SERVER_ERROR, "no random numbers just now".into()))?;
    Ok(Json(json!({ "id": id })))
}

#[derive(Deserialize)]
pub struct MayRead {
    pub id: String,
}

/// `POST /api/support/may-read`: 200 for a pack moderator asking about a bundle id, 403 for any
/// other signed-in account, 401 with no session. The id is checked, not looked up: no bundle's
/// existence or owner is ever stored here.
pub(crate) async fn may_read(State(d): State<Directory>, h: HeaderMap, Json(r): Json<MayRead>) -> Res<Json<Value>> {
    json_only(&h)?;
    if !id_ok(&r.id) {
        return Err(bad("not a support bundle id"));
    }
    let (me, _) = d.who(&h)?;
    let db = d.0.db.lock().unwrap_or_else(|e| e.into_inner());
    if !packs::is_moderator(&db, me)? {
        return Err(ApiError(StatusCode::FORBIDDEN, "only moderators read support bundles".into()));
    }
    Ok(Json(json!({ "read": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_have_the_shape_we_make_and_no_other() {
        for _ in 0..200 {
            let id = new_id().expect("random");
            assert!(id_ok(&id), "{id}");
            assert_eq!(id.len(), 10);
        }
        assert!(id_ok("S-ABCDEFGH"));
        assert!(id_ok("S-23456789"));
        assert!(!id_ok("S-ABCDEFG"), "seven characters");
        assert!(!id_ok("S-ABCDEFGHJ"), "nine characters");
        assert!(!id_ok("s-ABCDEFGH"), "lower case prefix");
        assert!(!id_ok("S-ABCDEFGI"), "I is not in the alphabet");
        assert!(!id_ok("S-ABCDEFGL"), "L is not in the alphabet");
        assert!(!id_ok("S-ABCDEFGO"), "O is not in the alphabet");
        assert!(!id_ok("S-ABCDEFGU"), "U is not in the alphabet");
        assert!(!id_ok("S-ABCDEF/H"), "a slash");
        assert!(!id_ok("S-ABCDEFG\n"), "a line break");
    }

    #[test]
    fn a_guest_ipv6_address_is_counted_by_its_slash_64() {
        assert_eq!(guest_key("203.0.113.9"), "203.0.113.9", "IPv4 is unchanged");
        assert_eq!(guest_key("::ffff:203.0.113.9"), "203.0.113.9", "a mapped IPv4 address is the IPv4 address");
        let a = guest_key("2001:db8:1:2:aaaa:bbbb:cccc:1");
        assert_eq!(a, "2001:db8:1:2::/64");
        assert_eq!(a, guest_key("2001:db8:1:2:ffff::7"), "one /64 is one guest");
        assert_ne!(a, guest_key("2001:db8:1:3::1"), "another /64 is another guest");
        // the limiter sees the same key for every address in the /64
        let mut l = reports::Limiter::default();
        let t = 4_000_000;
        let keyed = |v: &str| vec![("support:everyone".to_string(), EVERYONE), (format!("support:guest:{}", guest_key(v)), GUEST)];
        assert!(l.allow(t, &keyed("2001:db8:1:2::1")));
        assert!(l.allow(t, &keyed("2001:db8:1:2::2")));
        assert!(!l.allow(t, &keyed("2001:db8:1:2:ffff::3")), "the third in the /64 is over the guest hour");
    }

    #[test]
    fn the_limiter_allows_two_guest_bundles_an_hour_and_five_a_day() {
        let mut l = reports::Limiter::default();
        let guest = |ip: &str| vec![("support:everyone".to_string(), EVERYONE), (format!("support:guest:{ip}"), GUEST)];
        let t = 2_000_000;
        assert!(l.allow(t, &guest("1.2.3.4")));
        assert!(l.allow(t, &guest("1.2.3.4")));
        assert!(!l.allow(t, &guest("1.2.3.4")), "two an hour");
        assert!(l.allow(t, &guest("5.6.7.8")), "another address has its own");
        assert!(l.allow(t + 3600, &guest("1.2.3.4")), "an hour on");
        assert!(l.allow(t + 3600, &guest("1.2.3.4")));
        assert!(l.allow(t + 7200, &guest("1.2.3.4")), "the fifth of the day");
        assert!(!l.allow(t + 7200, &guest("1.2.3.4")), "five a day");
        assert!(l.allow(t + 24 * 3600 + 1, &guest("1.2.3.4")), "the next day");
    }

    #[test]
    fn an_account_gets_five_an_hour_and_ten_a_day_and_everyone_is_capped() {
        let mut l = reports::Limiter::default();
        let acct = |n: u64| vec![("support:everyone".to_string(), EVERYONE), (format!("support:account:{n}"), ACCOUNT)];
        let t = 3_000_000;
        for _ in 0..ACCOUNT.0 {
            assert!(l.allow(t, &acct(1)));
        }
        assert!(!l.allow(t, &acct(1)), "five an hour");
        for _ in 0..(ACCOUNT.1 - ACCOUNT.0) {
            assert!(l.allow(t + 3600, &acct(1)));
        }
        assert!(!l.allow(t + 3600, &acct(1)), "ten a day");
        // everyone's ceiling holds whoever asks
        let mut l = reports::Limiter::default();
        for n in 0..EVERYONE.0 as u64 {
            assert!(l.allow(t, &[("support:everyone".to_string(), EVERYONE), (format!("support:account:{n}"), ACCOUNT)]));
        }
        assert!(!l.allow(t, &[("support:everyone".to_string(), EVERYONE), ("support:account:999".to_string(), ACCOUNT)]));
    }
}
