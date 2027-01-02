//! Nightly checks of the live data providers the layers use: each is asked once, through
//! mapterm's own reader, and what comes back must still parse into what the layer needs.
//! A provider that moves an endpoint, renames a field or changes its format fails the test
//! named after it. Ignored by default (they need the network); CI runs them nightly with
//! `cargo test --test providers -- --ignored`. One small request per provider, to stay well
//! within each one's fair use (aisstream.io needs a key and isn't checked).

/// One runtime for every test (mapterm shares one HTTP client; see tests/network.rs).
fn block_on<F: std::future::Future>(f: F) -> F::Output {
    static RT: std::sync::LazyLock<tokio::runtime::Runtime> = std::sync::LazyLock::new(|| tokio::runtime::Runtime::new().expect("tokio runtime"));
    RT.block_on(f)
}

#[test]
#[ignore = "nightly provider check"]
fn overture_addresses_catalog() {
    block_on(async {
        let url = mapterm::overture::collection_url("overture-addresses").await.expect("Overture catalog");
        assert!(url.starts_with("https://stac.overturemaps.org/") && url.ends_with("/addresses/address/collection.json"), "{url}");
        let resp = mapterm::source::http_client().get(&url).send().await.expect("collection");
        let text = resp.error_for_status().expect("collection").text().await.expect("text");
        let doc: serde_json::Value = serde_json::from_str(&text).expect("JSON");
        assert_eq!(doc["type"], "Collection");
        assert!(doc["links"].as_array().is_some_and(|l| l.iter().filter(|l| l["rel"] == "item").count() > 10), "few items");
    });
}

/// What the Overture layers fall back to when the catalog can't be read.
#[test]
#[ignore = "nightly provider check"]
fn overture_addresses_bucket() {
    block_on(async {
        let files = mapterm::overture::bucket_files("overture-addresses").await.expect("Overture's bucket");
        assert!(files.len() > 10, "few files: {}", files.len());
        assert!(files.iter().all(|f| f.contains("/theme=addresses/type=address/") && f.ends_with(".parquet")), "{}", files[0]);
    });
}
