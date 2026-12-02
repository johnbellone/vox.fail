//! A planet's tile over real WebSockets: its ground is made each time it opens and never stored,
//! its places lie over it, and a save writes only the chunks that were changed.

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use futures_util::{SinkExt, StreamExt};
use tokio::net::TcpStream;
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async, tungstenite::Message};
use vox_core::{
    Chunk, World,
    entity::Component,
    planet::{Params, PlaceShape, Planet},
    terrain::{Tile, tile_id},
    wire::{self, EntityChange, PROTOCOL, ToClient, ToServer},
};
use vox_format::level::Level;
use vox_server::{Config, Server};

type Ws = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The planet is four tiles east to west and three north to south.
const SIZE: [i32; 2] = [4, 3];

/// A slab of stone one block below the place's origin, and a block of planks on it at the origin,
/// and a doorway one block in from the corner.
const LEVEL: &str = r#"{ "world": { "portals": [
        { "name": "door", "at": [1, 0, 1], "level": "limbo", "url": ":7781", "arrive": [0, 0, 0] } ] },
    "boxes": [ { "block": "stone", "from": [-2, -1, -2], "to": [2, -1, 2] },
               { "block": "planks", "from": [0, 0, 0], "to": [0, 1, 0] } ] }"#;

fn palette() -> Vec<String> {
    let text = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/../../data/blocks.json")).unwrap();
    vox_core::palette_names(&text).unwrap()
}

/// A block's id in `palette()`.
fn id(name: &str) -> u16 {
    palette().iter().position(|n| n == name).map(|i| i as u16 + 1).unwrap()
}

fn tile_of(planet: &Arc<Planet>, at: [i32; 2]) -> Tile {
    Tile::of_planet(&tile_id("earth", at), "earth", planet.clone()).unwrap()
}

/// A place on tile `[1, 1]`, its origin at height `y` (its floor is one block below that).
fn place_shape(y: i32) -> PlaceShape {
    PlaceShape {
        name: "hall".into(),
        tile: [1, 1],
        at: [0, y, 0],
        lo: [-8, -8],
        hi: [8, 8],
        floor: -1,
        blend: 16,
        biome: "meadow".into(),
    }
}

/// A database file for this test, removed first (and its write-ahead log).
fn db_path(name: &str) -> String {
    let dir = std::env::temp_dir().join(format!("vox-planet-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let p = dir.join(name);
    for ext in ["", "-wal", "-shm"] {
        let _ = std::fs::remove_file(format!("{}{ext}", p.display()));
    }
    p.to_str().unwrap().to_string()
}

/// The chunk keys in the `chunks` table of `db`.
fn stored(db: &str) -> Vec<[i32; 3]> {
    let conn = rusqlite::Connection::open(db).unwrap();
    let mut q = conn.prepare("SELECT x, y, z FROM chunks ORDER BY x, y, z").unwrap();
    q.query_map([], |r| Ok([r.get(0)?, r.get(1)?, r.get(2)?])).unwrap().map(|r| r.unwrap()).collect()
}

/// A server for `tile` with `places`, saved to `db` (`:memory:` keeps nothing). Its opening time
/// is printed (run with `--nocapture`).
async fn start(db: &str, tile: Tile, places: Vec<(PlaceShape, Arc<Level>)>) -> (Server, String) {
    let mut cfg = Config::new(db, palette());
    cfg.name = tile.id();
    cfg.tile = Some(tile);
    cfg.places = places;
    // guests may edit, as in local play; no snow, wet ground or fire changes a chunk on its own
    cfg.editors_all = true;
    cfg.snow = false;
    cfg.wet = false;
    cfg.fire = false;
    let began = Instant::now();
    let server = Server::start(cfg).unwrap();
    eprintln!("opening a planet tile ({db}): {:?}", began.elapsed());
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/ws", listener.local_addr().unwrap());
    let router = server.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (server, url)
}

async fn send(ws: &mut Ws, m: &ToServer) {
    ws.send(Message::Binary(wire::encode(m).into())).await.unwrap();
}

async fn recv(ws: &mut Ws) -> ToClient {
    loop {
        let m = tokio::time::timeout(Duration::from_secs(20), ws.next()).await.expect("timed out").unwrap().unwrap();
        if let Message::Binary(b) = m {
            return wire::decode(&b).unwrap();
        }
    }
}

struct Joined {
    ws: Ws,
    world: World,
    spawn: [f32; 3],
    entities: Vec<EntityChange>,
}

/// Joins as a guest: the world's chunks as they are streamed, the entities, and the spawn.
async fn join(url: &str) -> Joined {
    let (mut ws, _) = connect_async(url).await.unwrap();
    send(&mut ws, &ToServer::Hello { protocol: PROTOCOL, name: "Gus".into(), avatar: vec![], token: None }).await;
    let ToClient::Welcome { bounds, palette: p, spawn, .. } = recv(&mut ws).await else { panic!("no welcome") };
    let mut world = World::new(bounds, p.len() as u16);
    let mut entities = Vec::new();
    loop {
        match recv(&mut ws).await {
            ToClient::Chunk { key, version, data } => world.put_chunk(key, Chunk::decode(&data, version).unwrap()),
            ToClient::Entities(batch) => entities.extend(batch),
            ToClient::Ready => break,
            _ => {}
        }
    }
    Joined { ws, world, spawn, entities }
}

/// Stands at the spawn and sets `block` at `cell`, waiting for the server to take it.
async fn set_block(j: &mut Joined, cell: [i32; 3], block: u16) {
    let at = j.spawn;
    send(&mut j.ws, &ToServer::Pose { at, blob: vec![] }).await;
    send(&mut j.ws, &ToServer::Edit { id: 1, cell, block }).await;
    loop {
        match recv(&mut j.ws).await {
            ToClient::Edits(_) => return,
            ToClient::Refused { why, .. } => panic!("the edit was refused: {why:?}"),
            _ => {}
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_place_lies_over_a_planet_tile_and_only_edits_are_saved() {
    // the place stands on the tile's ground as it is before the place is laid (its origin at h)
    let plain = Arc::new(Planet::new(7, SIZE, Params::default()).unwrap());
    let h = tile_of(&plain, [1, 1]).height(0, 0);
    let shape = place_shape(h);
    let mut laid = (*plain).clone();
    laid.set_places(vec![shape.clone()]).unwrap();
    let planet = Arc::new(laid);
    let tile = tile_of(&planet, [1, 1]);
    let level = Arc::new(Level::from_json(LEVEL, &palette()).unwrap());
    let stone = id("stone");
    let planks = id("planks");
    // well outside the place and its blend (16 blocks beyond the footprint's 8)
    let far = tile.height(40, 40);

    let db = db_path("place.db");
    let (server, url) = start(&db, tile.clone(), vec![(shape.clone(), level.clone())]).await;
    // (a) nothing is stored for the new tile: its ground is made, not kept
    assert!(stored(&db).is_empty(), "a new tile stores no chunks");

    let mut j = join(&url).await;
    assert_eq!(j.world.bounds.lo, [-512, -512, -512]);
    assert_eq!(j.world.bounds.hi, [512, 2560, 512]);
    // (b) the place's slab and marker are at its offset, and the ground is there under a far column
    assert_eq!(j.world.get([0, h - 1, 0]), stone, "the slab is at the place's offset");
    assert_eq!(j.world.get([0, h, 0]), planks, "the marker stands on it");
    assert_ne!(j.world.get([40, far, 40]), 0, "the generated ground is under a far column");
    // (c) the doorway is at its moved position
    let portal = j.entities.iter().find_map(|e| match &e.component {
        Some(Component::Portal(p)) if p.name == "door" => Some(p.at),
        _ => None,
    });
    assert_eq!(portal, Some([1.0, h as f32, 1.0]));
    // the spawn stands on the place's floor, at its origin
    assert_eq!(j.spawn, [0.5, h as f32, 0.5]);

    // (d) one edit, one saved chunk: the edited cell's chunk and nothing else
    let cell = [1, h + 1, 1];
    set_block(&mut j, cell, stone).await;
    server.shutdown().await;
    let edited = [cell[0].div_euclid(32), cell[1].div_euclid(32), cell[2].div_euclid(32)];
    assert_eq!(stored(&db), vec![edited]);

    // (e) reopened: the edit is there, and so are the place and the ground
    let (server, url) = start(&db, tile, vec![(shape, level)]).await;
    let j = join(&url).await;
    assert_eq!(j.world.get(cell), stone, "the edit is kept");
    assert_eq!(j.world.get([0, h - 1, 0]), stone, "the place is still there");
    assert_ne!(j.world.get([40, far, 40]), 0, "the ground is still there");
    server.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_planet_tile_with_no_place_starts_on_its_ground() {
    let planet = Arc::new(Planet::new(7, SIZE, Params::default()).unwrap());
    let tile = tile_of(&planet, [0, 1]);
    let (server, url) = start(":memory:", tile, Vec::new()).await;
    let j = join(&url).await;
    let ground = j.world.ground(0, 0, j.world.bounds.hi[1] - 1).expect("ground under (0, 0)");
    assert_eq!(j.spawn, [0.5, ground as f32, 0.5]);
    assert!(!j.entities.iter().any(|e| matches!(e.component, Some(Component::Portal(_)))), "no place, no doorway");
    server.shutdown().await;
}
