//! The operator's support bundle route (docs/design/support-bundles.md, section 11, step S5): it
//! answers only with the world secret, and its zip holds the command line with the secret removed.

use vox_host::{Host, Options, Support};

#[tokio::test(flavor = "multi_thread")]
async fn support_bundle_route_needs_the_world_secret_and_hides_it() {
    let data = std::env::temp_dir().join(format!("vox-host-support-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&data);
    std::fs::create_dir_all(&data).unwrap();
    let args: Vec<String> = ["vox-host", "--world-secret", "s3cret-route", "--listen", "127.0.0.1:7790"].iter().map(|s| s.to_string()).collect();
    let support = Support { data: data.clone(), secret: "s3cret-route".into(), args };
    let host = Host::start(Vec::new(), Options::default()).await.unwrap().with_support(Some(support));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/api/host/support-bundle", listener.local_addr().unwrap());
    let router = host.router();
    tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });

    let client = reqwest::Client::new();
    assert_eq!(client.get(&url).send().await.unwrap().status(), 401);
    assert_eq!(client.get(&url).bearer_auth("not-the-secret").send().await.unwrap().status(), 401);
    let ok = client.get(&url).bearer_auth("s3cret-route").send().await.unwrap();
    assert_eq!(ok.status(), 200);
    let bytes = ok.bytes().await.unwrap();
    let read = vox_support::bundle::read(&bytes).expect("the bundle reads back");
    let flags = String::from_utf8_lossy(read.get(vox_support::bundle::FLAGS).expect("flags.txt")).into_owned();
    assert!(flags.contains("--world-secret <removed>"), "{flags}");
    assert!(!flags.contains("s3cret-route"), "{flags}");
    host.shutdown().await;
    let _ = std::fs::remove_dir_all(&data);
}
