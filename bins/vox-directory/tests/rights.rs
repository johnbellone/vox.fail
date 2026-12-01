//! What the editor preview learns of its player's rights (`GET /api/plots/mine?world=`): the
//! role (owner and editors are `editor`, everyone else `builder`) and only that account's own
//! plots and plots shared with its groups. Another account's plots and builder lists stay out.

use std::path::PathBuf;

use reqwest::Client;
use serde_json::{Value, json};
use vox_core::auth;
use vox_directory::{Config, Directory, WorldInfo};

const SECRET: &str = "world-secret";

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

async fn serve() -> (Directory, String) {
    let w = |id: &str, name: &str, port: u16| WorldInfo { id: id.into(), name: name.into(), url: format!("/w/{port}/ws"), about: String::new() };
    let cfg = Config {
        db: ":memory:".into(),
        key: auth::key_from_seed([9; 32]),
        web: root().join("web"),
        assets: root().join("assets"),
        data: root().join("data"),
        worlds: vec![w("void", "The Void", 7780), w("yard", "The Yard", 7781)],
        secure_cookies: false,
        downloads: vec![],
        behind_proxy: false,
        social: Default::default(),
        world_secret: Some(SECRET.into()),
        report_every: 0,
        instance_host: None,
        atlases: vec![],
        reports: None,
    };
    let d = Directory::open(cfg).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let app = d.router().into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(l, app).await.unwrap() });
    (d, base)
}

struct P {
    c: Client,
    base: String,
    id: u64,
}

impl P {
    async fn new(base: &str, name: &str) -> P {
        let c = Client::builder().cookie_store(true).build().unwrap();
        let r = c.post(format!("{base}/api/signup")).json(&json!({"name": name, "password": "long enough"})).send().await.unwrap();
        assert_eq!(r.status().as_u16(), 200);
        c.put(format!("{base}/api/character")).json(&json!({"model": "models/blue.glb", "wear": []})).send().await.unwrap();
        let t: Value = c.post(format!("{base}/api/token")).json(&json!({})).send().await.unwrap().json().await.unwrap();
        let id = auth::peek(t["token"].as_str().unwrap()).unwrap().account;
        P { c, base: base.into(), id }
    }
    async fn get(&self, path: &str) -> (u16, Value) {
        let r = self.c.get(format!("{}{path}", self.base)).send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
    async fn post(&self, path: &str, body: Value) -> (u16, Value) {
        let r = self.c.post(format!("{}{path}", self.base)).json(&body).send().await.unwrap();
        (r.status().as_u16(), r.json().await.unwrap_or(Value::Null))
    }
}

/// A world server reports who stands where (as `game.rs` tests do).
async fn report(base: &str, world: &str, players: Value) {
    let r = Client::new()
        .post(format!("{base}/api/world/report"))
        .bearer_auth(SECRET)
        .json(&json!({ "world": world, "level": world, "spawn": [0.5, 1.0, 0.5], "players": players }))
        .send()
        .await
        .unwrap();
    assert_eq!(r.status().as_u16(), 200);
}

async fn mine(p: &P, world: &str) -> (u16, Value) {
    p.get(&format!("/api/plots/mine?world={world}")).await
}

#[tokio::test]
async fn a_builder_sees_its_own_plot_and_no_one_elses() {
    let (_d, base) = serve().await;
    let ann = P::new(&base, "Ann").await;
    let bob = P::new(&base, "Bob").await;
    // Ann has no plot yet: nothing, and she is a builder
    let (st, v) = mine(&ann, "void").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v, json!({ "account": ann.id, "role": "builder", "plots": [] }));
    // Ann claims a plot where she stood: exactly that footprint comes back
    report(&base, "void", json!([{ "account": ann.id, "at": [81.0, 2.0, 81.0] }, { "account": bob.id, "at": [-120.0, 2.0, -120.0] }])).await;
    let (st, v) = ann.post("/api/feats/plot", json!({"world": "void"})).await;
    assert_eq!(st, 200, "{v}");
    let (st, v) = mine(&ann, "void").await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["plots"], json!([{ "x0": 49, "z0": 49, "x1": 113, "z1": 113 }]));
    assert_eq!(v["role"], "builder");
    // Bob's plot is not in Ann's answer, and Ann's builders are not in Bob's
    let (_, plot) = bob.post("/api/feats/plot", json!({"world": "void"})).await;
    assert!(plot["plot"].is_i64(), "{plot}");
    let (_, v) = mine(&ann, "void").await;
    assert_eq!(v["plots"].as_array().unwrap().len(), 1, "{v}");
    assert!(!v.to_string().contains(&bob.id.to_string()), "Bob's account leaked into Ann's rights: {v}");
    let (_, v) = mine(&bob, "void").await;
    assert_eq!(v["plots"], json!([{ "x0": -152, "z0": -152, "x1": -88, "z1": -88 }]));
}

#[tokio::test]
async fn a_plot_shared_with_a_group_is_in_the_members_answer() {
    let (_d, base) = serve().await;
    let ann = P::new(&base, "Ann").await;
    let bob = P::new(&base, "Bob").await;
    report(&base, "void", json!([{ "account": bob.id, "at": [-120.0, 2.0, -120.0] }])).await;
    let (_, plot) = bob.post("/api/feats/plot", json!({"world": "void"})).await;
    // an invitation to a group needs a friend first
    assert_eq!(ann.post("/api/friends", json!({"name": "Bob"})).await.0, 200);
    assert_eq!(bob.post("/api/friends/answer", json!({"name": "Ann", "accept": true})).await.0, 200);
    let (_, g) = bob.post("/api/crews", json!({"kind": "group", "name": "Builders"})).await;
    assert_eq!(bob.post("/api/crews/invite", json!({"crew": g["id"], "name": "Ann"})).await.0, 200);
    assert_eq!(ann.post("/api/crews/answer", json!({"crew": g["id"], "accept": true})).await.0, 200);
    // before the share, Ann has nothing in void
    assert_eq!(mine(&ann, "void").await.1["plots"], json!([]));
    let (st, v) = bob.post("/api/plots/share", json!({"plot": plot["plot"], "group": g["id"]})).await;
    assert_eq!(st, 200, "{v}");
    let (_, v) = mine(&ann, "void").await;
    assert_eq!(v["plots"], json!([{ "x0": -152, "z0": -152, "x1": -88, "z1": -88 }]), "{v}");
    assert_eq!(v["role"], "builder");
}

#[tokio::test]
async fn the_owner_and_editors_are_editors() {
    let (d, base) = serve().await;
    let ann = P::new(&base, "Ann").await;
    let bob = P::new(&base, "Bob").await;
    d.own_world("yard", "Ann").unwrap();
    assert_eq!(mine(&ann, "yard").await.1["role"], "editor");
    assert_eq!(mine(&bob, "yard").await.1["role"], "builder");
    let (st, v) = ann.post("/api/worlds/editors", json!({ "world": "yard", "name": "Bob", "grant": true })).await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(mine(&bob, "yard").await.1["role"], "editor");
}

#[tokio::test]
async fn an_unknown_world_is_404_and_signed_out_is_401() {
    let (_d, base) = serve().await;
    let ann = P::new(&base, "Ann").await;
    assert_eq!(mine(&ann, "nowhere").await.0, 404);
    let guest = Client::new().get(format!("{base}/api/plots/mine?world=void")).send().await.unwrap();
    assert_eq!(guest.status().as_u16(), 401);
}
