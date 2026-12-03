//! A script's actions reach the world (scripting.md, Apply; B10b4): a box trigger's script sets a
//! block and sends a notice, and the players see both; a channel send raises a signal that a
//! second trigger hears and answers with a block.

use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use vox_core::wire::{self, PROTOCOL, ToClient, ToServer};
use vox_format::level::Level;
use vox_server::{Config, Server};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The palette the worlds here use: `stone` is block 2.
fn palette() -> Vec<String> {
    ["grass", "stone"].map(String::from).to_vec()
}

/// Writes the scripts into a fresh folder and reads the level that names them.
fn level(name: &str, level_json: &str, scripts: &[(&str, &str)]) -> std::sync::Arc<Level> {
    let dir = std::env::temp_dir().join(format!("vox-script-actions-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    for (file, src) in scripts {
        std::fs::write(dir.join(file), src).unwrap();
    }
    std::sync::Arc::new(Level::from_json_in(level_json, &palette(), &dir).unwrap())
}

/// Starts a world seeded from `level`, with positions taken on trust (the test walks by `Pose`).
async fn start(level: std::sync::Arc<Level>) -> (Server, String) {
    let mut cfg = Config::new(":memory:", palette());
    cfg.name = "script-actions".into();
    cfg.seed_world = Some(level);
    cfg.trust_moves = true;
    cfg.rules_every = Duration::from_secs(3600);
    cfg.report_every = Duration::from_secs(3600);
    let server = Server::start(cfg).unwrap();
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", l.local_addr().unwrap());
    let router = server.router();
    tokio::spawn(async move { axum::serve(l, router).await.unwrap() });
    (server, url)
}

async fn send(ws: &mut Ws, m: &ToServer) {
    ws.send(Message::Binary(wire::encode(m).into())).await.unwrap();
}

/// A guest who has joined and is ready.
async fn join(url: &str, name: &str) -> Ws {
    let (mut ws, _) = connect_async(url).await.unwrap();
    send(&mut ws, &ToServer::Hello { protocol: PROTOCOL, name: name.into(), avatar: vec![], token: None }).await;
    until(&mut ws, 5.0, |got| got.iter().any(|m| matches!(m, ToClient::Ready))).await;
    ws
}

/// Reads what the world sends until `done` says enough has come, or `secs` pass. Returns what came.
async fn until(ws: &mut Ws, secs: f32, done: impl Fn(&[ToClient]) -> bool) -> Vec<ToClient> {
    let mut got = Vec::new();
    let end = tokio::time::Instant::now() + Duration::from_secs_f32(secs);
    while !done(&got) {
        let m = match tokio::time::timeout_at(end, ws.next()).await {
            Ok(Some(Ok(m))) => m,
            _ => break,
        };
        if let Message::Binary(b) = m {
            got.push(wire::decode(&b).unwrap());
        }
    }
    got
}

/// Whether an edit set `block` at `cell`.
fn edit_at(got: &[ToClient], cell: [i32; 3], block: u16) -> bool {
    got.iter().any(|m| matches!(m, ToClient::Edits(v) if v.iter().any(|a| a.cell == cell && a.block == block)))
}

/// Whether the notice `text` came.
fn notice_of(got: &[ToClient], text: &str) -> bool {
    got.iter().any(|m| matches!(m, ToClient::Notice { text: t } if t.as_str() == text))
}

/// A box trigger on enter: the script sets stone above the spawn and tells the player who came in.
#[tokio::test(flavor = "multi_thread")]
async fn a_box_script_sets_a_block_and_sends_a_notice() {
    let lvl = level(
        "box",
        r#"{"name": "rise", "world": {"triggers": [{"name": "rise", "script": "rise", "fn": "on_enter",
            "watch": {"box": {"from": [-2, 0, -2], "to": [2, 3, 2]}}, "on": ["enter"]}]}, "boxes": []}"#,
        &[("rise.luau", "function on_enter(ev, ctx)\n  vox.blocks.set(0, 2, 0, \"stone\")\n  vox.notice(\"The stone rises.\", ev.player.id)\nend\n")],
    );
    let (_server, url) = start(lvl).await;
    let mut ann = join(&url, "Ann").await;
    // outside the box: nothing happens
    send(&mut ann, &ToServer::Pose { at: [9.5, 0.0, 9.5], blob: vec![] }).await;
    let got = until(&mut ann, 0.6, |g| edit_at(g, [0, 2, 0], 2)).await;
    assert!(!edit_at(&got, [0, 2, 0], 2), "the script ran outside its box");
    // inside: the edit and the notice reach the player
    send(&mut ann, &ToServer::Pose { at: [0.5, 0.0, 0.5], blob: vec![] }).await;
    let got = until(&mut ann, 5.0, |g| edit_at(g, [0, 2, 0], 2) && notice_of(g, "The stone rises.")).await;
    assert!(edit_at(&got, [0, 2, 0], 2), "the block set by the script was not sent");
    assert!(notice_of(&got, "The stone rises."), "the notice to the player was not sent");
}

/// A channel send raises a signal, and the trigger listening on that channel sets a block.
#[tokio::test(flavor = "multi_thread")]
async fn a_channel_send_raises_a_signal_for_a_second_trigger() {
    let lvl = level(
        "signal",
        r#"{"name": "relay", "world": {"triggers": [
            {"name": "send", "script": "send", "fn": "on_enter",
             "watch": {"box": {"from": [-2, 0, -2], "to": [2, 3, 2]}}, "on": ["enter"]},
            {"name": "relay", "script": "relay", "fn": "on_signal", "watch": {"channel": 3}, "on": ["signal"]}
        ]}, "boxes": []}"#,
        &[
            ("send.luau", "function on_enter(ev, ctx)\n  vox.channel.send(3, 1)\nend\n"),
            ("relay.luau", "function on_signal(ev, ctx)\n  vox.blocks.set(4, 2, 4, \"stone\")\nend\n"),
        ],
    );
    let (_server, url) = start(lvl).await;
    let mut ann = join(&url, "Ann").await;
    // nothing is sent until someone walks in
    let got = until(&mut ann, 0.6, |g| edit_at(g, [4, 2, 4], 2)).await;
    assert!(!edit_at(&got, [4, 2, 4], 2), "the signal was raised before anything sent it");
    send(&mut ann, &ToServer::Pose { at: [0.5, 0.0, 0.5], blob: vec![] }).await;
    let got = until(&mut ann, 5.0, |g| edit_at(g, [4, 2, 4], 2)).await;
    assert!(edit_at(&got, [4, 2, 4], 2), "the signal did not reach the second trigger");
}
