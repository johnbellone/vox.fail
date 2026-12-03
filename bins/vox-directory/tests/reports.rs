//! The Report / Suggest form's endpoint over real HTTP, filing into a stand-in for GitHub's API:
//! off without a token, checked, named only when asked, limited, and bots get nothing filed.

use std::{
    path::PathBuf,
    sync::{Arc, Mutex},
};

use axum::{Json, Router, extract::State, http::HeaderMap, routing::post};
use serde_json::{Value, json};
use vox_core::auth;
use vox_directory::{Config, Directory, Reports, WorldInfo};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// What the stand-in GitHub was sent: (authorization, body).
type Seen = Arc<Mutex<Vec<(String, Value)>>>;

/// A stand-in for `POST /repos/{owner}/{repo}/issues`. With `refuse_labels`, it answers 422 to
/// any issue with labels, as GitHub does when a label is missing and the token can't make it.
async fn fake_github(refuse_labels: bool) -> (String, Seen) {
    let seen: Seen = Arc::default();
    async fn issue(State((seen, refuse)): State<(Seen, bool)>, h: HeaderMap, Json(v): Json<Value>) -> (axum::http::StatusCode, Json<Value>) {
        let auth = h.get("authorization").and_then(|v| v.to_str().ok()).unwrap_or("").to_string();
        let mut s = seen.lock().unwrap();
        s.push((auth, v.clone()));
        if refuse && v["labels"].as_array().is_some_and(|l| !l.is_empty()) {
            return (axum::http::StatusCode::UNPROCESSABLE_ENTITY, Json(json!({ "message": "Validation Failed" })));
        }
        let n = s.len() as u64 + 40;
        (axum::http::StatusCode::CREATED, Json(json!({ "number": n, "html_url": format!("https://github.com/johnbellone/vox.fail/issues/{n}") })))
    }
    let app = Router::new().route("/repos/johnbellone/vox.fail/issues", post(issue)).with_state((seen.clone(), refuse_labels));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (format!("http://{addr}"), seen)
}

async fn serve(reports: Option<Reports>) -> (Directory, String) {
    let cfg = Config {
        db: ":memory:".into(),
        key: auth::key_from_seed([7; 32]),
        web: root().join("web"),
        assets: root().join("assets"),
        data: root().join("data"),
        worlds: vec![WorldInfo { id: "void".into(), name: "The Void".into(), url: ":7780".into(), about: String::new() }],
        secure_cookies: false,
        downloads: vec![],
        behind_proxy: false,
        social: Default::default(),
        world_secret: None,
        report_every: 0,
        instance_host: None,
        atlases: vec![],
        reports,
        release: None,
    };
    let d = Directory::open(cfg).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = d.router().into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    (d, format!("http://{addr}"))
}

fn to(api: &str) -> Option<Reports> {
    Some(Reports { token: "test-token".into(), repo: "johnbellone/vox.fail".into(), api: api.into() })
}

fn client() -> reqwest::Client {
    reqwest::Client::builder().cookie_store(true).build().unwrap()
}

async fn post_json(c: &reqwest::Client, url: String, body: Value) -> (u16, Value) {
    let r = c.post(url).json(&body).send().await.unwrap();
    (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
}

fn a_bug() -> Value {
    json!({
        "kind": "bug",
        "title": "Blocks vanish @everyone",
        "description": "Placed a block and it went away",
        "fields": { "steps": "1. place\n2. wait", "actual": "gone" },
        "include_name": true,
        "context": { "page": "/play?world=yard", "browser": "Test", "screen": "800×600 at 1x", "time": "2026-11-28T00:00:00Z",
                     "world": "The Yard (yard)", "position": { "x": 4.0, "y": 8.5, "z": -2.0 }, "errors": ["TypeError: x"] },
        "website": ""
    })
}

#[tokio::test]
async fn off_without_a_token() {
    let (_d, base) = serve(None).await;
    let (st, v) = post_json(&client(), format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 503, "{v}");
    assert_eq!(v["error"], "reports aren't switched on here");
}

#[tokio::test]
async fn reports_become_issues() {
    let (api, seen) = fake_github(false).await;
    let (_d, base) = serve(to(&api)).await;
    let c = client();
    // JSON only
    let r = c.post(format!("{base}/api/report")).body(a_bug().to_string()).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 415);
    // checked
    let mut bad = a_bug();
    bad["kind"] = json!("spam");
    assert_eq!(post_json(&c, format!("{base}/api/report"), bad).await.0, 400);
    let mut bad = a_bug();
    bad["fields"] = json!({ "creature": "a dog" });
    assert_eq!(post_json(&c, format!("{base}/api/report"), bad).await.0, 400);
    assert!(seen.lock().unwrap().is_empty(), "nothing filed for refused reports");

    // a guest: filed, without a name
    let (st, v) = post_json(&c, format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["number"], 41);
    assert_eq!(v["url"], "https://github.com/johnbellone/vox.fail/issues/41");
    {
        let s = seen.lock().unwrap();
        let (auth, issue) = &s[0];
        assert_eq!(auth, "Bearer test-token");
        assert_eq!(issue["title"], "[Bug] Blocks vanish @\u{200B}everyone");
        assert_eq!(issue["labels"], json!(["alpha", "bug"]));
        let body = issue["body"].as_str().unwrap();
        assert!(body.contains("someone who didn't give their name"));
        assert!(body.contains("World: The Yard (yard)"));
        assert!(body.contains("Position: 4.0, 8.5, -2.0 (blocks)"));
        assert!(body.contains("TypeError: x"));
    }

    // signed in, with a character: named when asked, not when not
    let (st, _) = post_json(&c, format!("{base}/api/signup"), json!({"name": "Sam Hill", "password": "correct horse"})).await;
    assert_eq!(st, 200);
    let cat: Value = c.get(format!("{base}/api/catalogue")).send().await.unwrap().json().await.unwrap();
    let model = cat["characters"][0]["model"].as_str().unwrap().to_string();
    let shown = cat["characters"][0]["name"].as_str().unwrap().to_string();
    let r = c.put(format!("{base}/api/character")).json(&json!({"model": model, "wear": []})).send().await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    let (st, _) = post_json(&c, format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 200);
    let mut quiet = a_bug();
    quiet["include_name"] = json!(false);
    let (st, _) = post_json(&c, format!("{base}/api/report"), quiet).await;
    assert_eq!(st, 200);
    let s = seen.lock().unwrap();
    let named = s[1].1["body"].as_str().unwrap();
    assert!(named.contains(&format!("**Reported by:** `Sam Hill` (playing `{shown}`)")), "{named}");
    let unnamed = s[2].1["body"].as_str().unwrap();
    assert!(!unnamed.contains("Sam Hill"));
    // nothing that identifies the account or the address
    assert!(!named.contains("127.0.0.1"));
}

#[tokio::test]
async fn bots_and_floods_get_nothing_filed() {
    let (api, seen) = fake_github(false).await;
    let (_d, base) = serve(to(&api)).await;
    let c = client();
    let mut bot = a_bug();
    bot["website"] = json!("http://spam.example");
    let (st, _) = post_json(&c, format!("{base}/api/report"), bot).await;
    assert_eq!(st, 202);
    assert!(seen.lock().unwrap().is_empty());
    // a guest gets three an hour
    for _ in 0..3 {
        assert_eq!(post_json(&c, format!("{base}/api/report"), a_bug()).await.0, 200);
    }
    let (st, v) = post_json(&c, format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 429, "{v}");
    assert_eq!(seen.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn missing_labels_dont_lose_the_report() {
    let (api, seen) = fake_github(true).await;
    let (_d, base) = serve(to(&api)).await;
    let (st, v) = post_json(&client(), format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 200, "{v}");
    let s = seen.lock().unwrap();
    assert_eq!(s.len(), 2, "once with labels, once without");
    assert_eq!(s[1].1["labels"], json!([]));
}

#[tokio::test]
async fn github_down_is_a_bad_gateway() {
    // nothing listens at port 9 on localhost
    let (_d, base) = serve(to("http://127.0.0.1:9")).await;
    let (st, v) = post_json(&client(), format!("{base}/api/report"), a_bug()).await;
    assert_eq!(st, 502, "{v}");
}
