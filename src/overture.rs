//! Overture Maps themes by short name: `overture-addresses`, `overture-buildings`,
//! `overture-places`, resolved to the latest release's STAC collection of GeoParquet files
//! (stac.overturemaps.org), so they load as the map moves like any collection; when the
//! catalog fails, to the files listed in its public bucket, where the data is. Overture's
//! data is under several open licenses, by source; each feature says where it's from.

use anyhow::{Context, Result};

const CATALOG: &str = "https://stac.overturemaps.org/catalog.json";

/// The public bucket the releases are in, which the catalog's items point to.
const BUCKET: &str = "https://overturemaps-us-west-2.s3.us-west-2.amazonaws.com";

/// The short names and their theme and type.
const THEMES: [(&str, &str, &str); 3] =
    [("overture-addresses", "addresses", "address"), ("overture-buildings", "buildings", "building"), ("overture-places", "places", "place")];

/// Whether `spec` is one of the short names.
pub fn is_spec(spec: &str) -> bool {
    THEMES.iter().any(|(n, ..)| spec.eq_ignore_ascii_case(n))
}

/// The latest release in Overture's STAC catalog: its folder URL, from the child links
/// (`https://stac.overturemaps.org/2026-11-18.0/catalog.json`), newest by name.
pub fn latest_release(catalog: &serde_json::Value) -> Option<String> {
    catalog["links"]
        .as_array()?
        .iter()
        .filter(|l| l["rel"] == "child")
        .filter_map(|l| l["href"].as_str())
        .filter_map(|h| h.strip_prefix("https://stac.overturemaps.org/")?.strip_suffix("/catalog.json"))
        .filter(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.'))
        .max()
        .map(|r| format!("https://stac.overturemaps.org/{r}"))
}

/// The collection URL for short name `spec` in the latest release.
pub async fn collection_url(spec: &str) -> Result<String> {
    let (_, theme, kind) = THEMES.iter().find(|(n, ..)| spec.eq_ignore_ascii_case(n)).context("not an Overture short name")?;
    let resp = crate::source::http_client().get(CATALOG).send().await.context("Overture's STAC catalog")?;
    let doc: serde_json::Value =
        serde_json::from_str(&resp.error_for_status().context("Overture's STAC catalog")?.text().await?).context("Overture's STAC catalog")?;
    let release = latest_release(&doc).context("Overture's STAC catalog lists no release")?;
    Ok(format!("{release}/{theme}/{kind}/collection.json"))
}

/// The Parquet files of short name `spec` in the latest release in Overture's bucket: what the
/// catalog would lead to, for when it can't be read.
pub async fn bucket_files(spec: &str) -> Result<Vec<String>> {
    let (_, theme, kind) = THEMES.iter().find(|(n, ..)| spec.eq_ignore_ascii_case(n)).context("not an Overture short name")?;
    let list = async |query: String| -> Result<String> {
        let resp = crate::source::http_client().get(format!("{BUCKET}/?list-type=2&{query}")).send().await.context("Overture's bucket")?;
        Ok(resp.error_for_status().context("Overture's bucket")?.text().await?)
    };
    let releases = list("prefix=release/&delimiter=/".into()).await?;
    let release = latest_prefix(&releases).context("Overture's bucket lists no release")?;
    let listing = list(format!("prefix={release}theme={theme}/type={kind}/")).await?;
    // A page holds 1,000, twice the files of the largest theme: part of a layer would look whole.
    anyhow::ensure!(!listing.contains("<IsTruncated>true"), "Overture's bucket lists more files than expected");
    let files: Vec<String> = tags(&listing, "Key").filter(|k| k.ends_with(".parquet")).map(|k| format!("{BUCKET}/{k}")).collect();
    anyhow::ensure!(!files.is_empty(), "Overture's bucket has no files for {spec}");
    Ok(files)
}

/// What's in each `<tag>` of an S3 listing.
fn tags<'a>(xml: &'a str, tag: &str) -> impl Iterator<Item = &'a str> {
    let (open, close) = (format!("<{tag}>"), format!("</{tag}>"));
    let mut rest = xml;
    std::iter::from_fn(move || {
        let (_, after) = rest.split_once(&open)?;
        let (inside, tail) = after.split_once(&close)?;
        rest = tail;
        Some(inside)
    })
}

/// The newest release folder in a listing of the bucket's (`release/2026-12-16.0/`).
fn latest_prefix(xml: &str) -> Option<&str> {
    let dated = |p: &&str| {
        p.strip_prefix("release/")
            .and_then(|r| r.strip_suffix('/'))
            .is_some_and(|r| !r.is_empty() && r.chars().all(|c| c.is_ascii_digit() || c == '-' || c == '.'))
    };
    tags(xml, "Prefix").filter(dated).max()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn short_names_and_the_latest_release() {
        assert!(is_spec("overture-addresses") && is_spec("Overture-Places") && !is_spec("overture-roads"));
        let doc = serde_json::json!({"links": [
            {"rel": "self", "href": "https://stac.overturemaps.org/catalog.json"},
            {"rel": "child", "href": "https://stac.overturemaps.org/2026-10-21.0/catalog.json"},
            {"rel": "child", "href": "https://stac.overturemaps.org/2026-11-18.0/catalog.json"},
            {"rel": "child", "href": "https://elsewhere.example/2099-01-01.0/catalog.json"}
        ]});
        assert_eq!(latest_release(&doc).as_deref(), Some("https://stac.overturemaps.org/2026-11-18.0"));
    }

    #[test]
    fn the_latest_release_in_the_bucket() {
        let xml = "<ListBucketResult><Prefix>release/</Prefix><CommonPrefixes><Prefix>release/2026-11-18.0/</Prefix></CommonPrefixes>\
                   <CommonPrefixes><Prefix>release/2026-12-16.0/</Prefix></CommonPrefixes><CommonPrefixes><Prefix>release/test/</Prefix></CommonPrefixes></ListBucketResult>";
        assert_eq!(latest_prefix(xml), Some("release/2026-12-16.0/"));
        assert_eq!(latest_prefix("<Error><Code>AccessDenied</Code></Error>"), None);
        assert_eq!(tags("<Key>a</Key><Size>1</Size><Key>b</Key><Key>cut", "Key").collect::<Vec<_>>(), ["a", "b"]);
    }
}
