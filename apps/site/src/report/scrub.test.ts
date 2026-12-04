// The page's scrubber (scrub.ts), one test per rule. The cases follow crates/vox-support/src/scrub.rs,
// whose tests are the reference for the rules.

import { expect, test } from "bun:test";
import { cleanLine, ipv4, ipv6, isSecretName, replaceHomes, scrub, secretBearer, secretPairs, secretShapes, userinfo, words, wsHosts } from "./scrub";

test("control characters become spaces and a URL or query is cut", () => {
  expect(cleanLine("ok\x1b[2J\rnext")).toBe("ok [2J next");
  expect(cleanLine("GET /dl/x?token=abc next")).toBe("GET /dl/x next");
  expect(cleanLine("https://vox.fail/ok?code=1")).toBe("https://vox.fail/ok");
  expect(scrub("one\ntwo")).toBe("one\ntwo");
});

test("invisible reordering and zero-width characters are dropped, as the directory drops them", () => {
  // bidi overrides, zero-width spaces, a line separator and a byte order mark (reports.rs `clean`)
  expect(cleanLine("a\u200Bb\u202Ec\u2028d\uFEFFe\u2066f")).toBe("abcdef");
  expect(scrub("x\u200By")).toBe("xy");
});

test("a home folder becomes ~, whatever the system", () => {
  expect(replaceHomes(String.raw`panicked at C:\Users\runneradmin\.cargo\lib.rs:4`)).toBe(String.raw`panicked at ~\.cargo\lib.rs:4`);
  expect(replaceHomes(String.raw`at C:\Users\Jo Smith\.cargo\x`)).toBe(String.raw`at ~\.cargo\x`);
  expect(replaceHomes("/Users/jo/Library/Logs/vox.log")).toBe("~/Library/Logs/vox.log");
  expect(replaceHomes("/home/jo/.local/share/vox.log")).toBe("~/.local/share/vox.log");
});

test("a URL loses its userinfo and keeps its host, as the Rust scrubber does", () => {
  expect(userinfo("--directory-url http://sam:hunter2@vox.example:7700/api x")).toBe("--directory-url http://vox.example:7700/api x");
  expect(userinfo("get https://deploy@vox.fail/x")).toBe("get https://vox.fail/x");
  // an address without a scheme is not a URL, and stays
  expect(userinfo("mail sam@vox.example")).toBe("mail sam@vox.example");
  // a raw `@` in the password goes with it
  expect(userinfo("http://sam:p@ss@vox.example/x")).toBe("http://vox.example/x");
  expect(scrub("http://sam:p@ss@vox.example/x")).toBe("http://vox.example/x");
});

test("a websocket address loses its host", () => {
  expect(wsHosts("join ws://203.0.113.7:7780/ws now")).toBe("join ws://[host]/ws now");
  expect(wsHosts("to wss://vox.example.net/w/7781/ws")).toBe("to ws://[host]/w/7781/ws");
  expect(wsHosts("to ws://[::1]:7780/ws")).toBe("to ws://[host]/ws");
});

test("a bearer token is removed with or without a header name", () => {
  expect(secretBearer("Authorization: Bearer abc.def-1 end")).toBe("Authorization: Bearer [removed] end");
  expect(secretBearer("sent bearer xyz")).toBe("sent Bearer [removed]");
  expect(secretBearer('Authorization: Bearer "abc"')).toBe("Authorization: Bearer [removed]");
});

test("a secret name's pair loses its value", () => {
  expect(secretPairs("sign-in token=abc123 done")).toBe("sign-in token=[removed] done");
  expect(secretPairs("session_id=9f2;next")).toBe("session_id=[removed];next");
  expect(secretPairs("name=Sam")).toBe("name=Sam");
  expect(secretPairs("api_key=abc")).toBe("api_key=[removed]");
  expect(secretPairs("auth-token=abc x")).toBe("auth-token=[removed] x");
  expect(secretPairs("auth_token: x")).toBe("auth_token: [removed]");
});

test("a word that only contains a secret word is not a secret name", () => {
  const plain = "codec=h264 decode=1 design=2 signal=3 author=4 monkey=5 keyboard=6";
  expect(secretPairs(plain)).toBe(plain);
  expect(secretPairs("launch code: x")).toBe("launch code: x");
  expect(secretPairs("Login { codec: Some(x) }")).toBe("Login { codec: Some(x) }");
  expect(isSecretName("sessionid")).toBe(false);
});

test("a colon pair at a line start, in a list or after a time stamp is scrubbed", () => {
  expect(secretPairs("line\ntoken: x")).toBe("line\ntoken: [removed]");
  expect(secretPairs("[token: x ]")).toBe("[token: [removed] ]");
  expect(secretPairs("a, token: x")).toBe("a, token: [removed]");
  expect(secretPairs("10:00:01 password: hunter2")).toBe("10:00:01 password: [removed]");
  expect(secretPairs("[10:00:01.250] token: x")).toBe("[10:00:01.250] token: [removed]");
  expect(secretPairs("10:00:01 launch code: x")).toBe("10:00:01 launch code: x");
  // known gap, as scrub.rs: a pair nested after a label is the label's value
  expect(secretPairs("Error: token: x")).toBe("Error: token: x");
});

test("a camel case word of a name is a secret word", () => {
  expect(words("accessToken")).toEqual(["access", "Token"]);
  expect(words("APIKey")).toEqual(["API", "Key"]);
  expect(secretPairs("accessToken: x")).toBe("accessToken: [removed]");
  expect(secretPairs("sessionId=abc y")).toBe("sessionId=[removed] y");
  expect(secretPairs("APIKey=abc y")).toBe("APIKey=[removed] y");
  expect(secretPairs("sessionid=abc y")).toBe("sessionid=abc y");
});

test("a quoted pair and a JSON pair lose their value", () => {
  expect(secretPairs('connect token="a b" ok')).toBe("connect token=[removed] ok");
  expect(secretPairs('token="abc def')).toBe("token=[removed]");
  expect(secretPairs('{"token":"x"}')).toBe('{"token":[removed]}');
  expect(secretPairs('{"accessToken": "xyz"}')).toBe('{"accessToken": [removed]}');
  expect(secretPairs("ticket: 9f2c1 arrive")).toBe("ticket: [removed] arrive");
});

test("a Debug print of an option keeps its wrapper", () => {
  expect(secretPairs('Login { token: Some("abc") }')).toBe("Login { token: Some([removed]) }");
  expect(secretPairs("session: Some(abc)")).toBe("session: Some([removed])");
});

test("a Rust path is not a pair", () => {
  expect(secretPairs("at vox_core::auth::sign")).toBe("at vox_core::auth::sign");
  expect(secretPairs("at auth::sign_ticket")).toBe("at auth::sign_ticket");
});

test("a sign-in token, a ticket, a Steam id and a long hex run are removed", () => {
  expect(secretShapes("token v1.abcdefghij.klmnopqrst end")).toBe("token [removed] end");
  expect(secretShapes("ticket t1.abcdefgh.ijklmnop arrive")).toBe("ticket [removed] arrive");
  expect(secretShapes("steam 76561198012345678 in")).toBe("steam [removed] in");
  expect(secretShapes("count 7656119801234567")).toBe("count 7656119801234567");
  expect(secretShapes("key 0123456789abcdef0123456789abcdef")).toBe("key [removed]");
  expect(secretShapes("hash 0123abcd")).toBe("hash 0123abcd");
});

test("an IPv4 address is removed and a version is not", () => {
  expect(ipv4("connect 203.0.113.7:7780 ok")).toBe("connect [removed]:7780 ok");
  expect(ipv4("vox 0.4.0 at 999.1.1.1")).toBe("vox 0.4.0 at 999.1.1.1");
});

test("an IPv6 address is removed, bracketed or bare", () => {
  expect(ipv6("connect [2001:db8::7]:7780 ok")).toBe("connect [removed]:7780 ok");
  expect(ipv6("at ::1 and fe80::1ff:fe23:4567:890a x")).toBe("at [removed] and [removed] x");
  expect(ipv6("addr 2001:db8:0:0:0:0:0:1 x")).toBe("addr [removed] x");
  // IPv4 first, as scrub runs them: the IPv4 tail of an IPv6 address goes in the same pass
  expect(ipv6(ipv4("from ::ffff:203.0.113.7 y"))).toBe("from [removed]:[removed] y");
  expect(ipv6("<usize as core::ops::Add>::add")).toBe("<usize as core::ops::Add>::add");
  expect(ipv6("10:00:00 vox_world::files::set_logger")).toBe("10:00:00 vox_world::files::set_logger");
});

test("scrub runs every rule in order", () => {
  const out = scrub("GET https://vox.fail/w/void/ws?ticket=abc123 failed from 203.0.113.7 as token=xyz; C:\\Users\\jo\\x");
  expect(out).toBe("GET https://vox.fail/w/void/ws failed from [removed] as token=[removed]; ~\\x");
});
