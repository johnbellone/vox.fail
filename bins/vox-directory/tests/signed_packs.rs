//! The signed publisher list over real HTTP: the directory serves the file it was given, refuses
//! a file the official key did not sign, and answers 404 when no list is loaded.

use std::path::PathBuf;

use vox_core::auth;
use vox_core::signed_pack::{Publisher, PublisherList, sign_list};
use vox_directory::{Config, Directory, WorldInfo};

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn open() -> Directory {
    let cfg = Config {
        db: ":memory:".into(),
        key: auth::key_from_seed([5; 32]),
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
        reports: None,
        release: None,
    };
    Directory::open(cfg).unwrap()
}

async fn serve(d: &Directory) -> String {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let app = d.router().into_make_service_with_connect_info::<std::net::SocketAddr>();
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    format!("http://{addr}")
}

/// A list signed by `signer`, with one approved publisher.
fn list(signer: &auth::SigningKey) -> Vec<u8> {
    let l = PublisherList {
        serial: 1,
        issued: 1_800_000_000,
        publishers: vec![Publisher {
            name: "Sam".into(),
            key: auth::key_from_seed([3; 32]).verifying_key().to_bytes(),
            prefix: "sam".into(),
        }],
        revoked: vec![],
        successions: vec![],
    };
    sign_list(&l, signer).unwrap()
}

#[tokio::test]
async fn packs_served_bytes_equal_the_file() {
    let official = auth::key_from_seed([9; 32]);
    let bytes = list(&official);
    let d = open();
    d.load_publishers(bytes.clone(), Some(official.verifying_key().to_bytes())).unwrap();
    let base = serve(&d).await;
    let r = reqwest::get(format!("{base}/api/signed-packs/publishers")).await.unwrap();
    assert_eq!(r.status().as_u16(), 200);
    assert_eq!(r.headers()["content-type"], "application/octet-stream");
    assert_eq!(r.headers()["cache-control"], "public, max-age=300");
    assert_eq!(r.bytes().await.unwrap().as_ref(), bytes.as_slice());
}

#[tokio::test]
async fn packs_a_bad_signature_refuses_to_start() {
    let official = auth::key_from_seed([9; 32]);
    let official_pub = official.verifying_key().to_bytes();
    let d = open();
    // signed by some other key
    let impostor = auth::key_from_seed([8; 32]);
    assert!(d.load_publishers(list(&impostor), Some(official_pub)).is_err());
    // signed by the official key, then one body byte changed
    let mut tampered = list(&official);
    tampered[10] ^= 1;
    assert!(d.load_publishers(tampered, Some(official_pub)).is_err());
    // no official key to check it with
    assert!(d.load_publishers(list(&official), None).is_err());
    // none of these was loaded, so none is served
    let base = serve(&d).await;
    assert_eq!(reqwest::get(format!("{base}/api/signed-packs/publishers")).await.unwrap().status().as_u16(), 404);
}

#[tokio::test]
async fn packs_no_list_is_404_and_only_get() {
    let d = open();
    let base = serve(&d).await;
    let url = format!("{base}/api/signed-packs/publishers");
    assert_eq!(reqwest::get(&url).await.unwrap().status().as_u16(), 404);
    assert_eq!(reqwest::Client::new().post(&url).body("x").send().await.unwrap().status().as_u16(), 405);
}
