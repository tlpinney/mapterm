//! Satellite images of one spot over time, each by itself: every Sentinel-2, Landsat 8/9 and
//! Sentinel-1 radar image taken of a place, found in [Microsoft Planetary
//! Computer](https://planetarycomputer.microsoft.com)'s catalogue (its STAC API; free, no
//! key) and shown with its data API, which renders one image at a time as map tiles.
//!
//! Unlike the mosaics (`--raster sentinel2`, which blend the newest clear images together),
//! each image here keeps its date: they go on the clock as frames, the timeline marks when
//! each was taken (brighter the clearer), and stepping goes from one to the next.
//!
//! The catalogue answers one collection at a time (they live in different backends), so a
//! search asks each wanted one and merges the answers by time.

use std::sync::Arc;

use anyhow::{Context, Result, bail};
use serde_json::json;

use crate::planetary::DATA_API;
use crate::raster::RasterSource;

/// The catalogue's search.
const STAC_SEARCH: &str = "https://planetarycomputer.microsoft.com/api/stac/v1/search";

/// The most images a collection's search returns (a year of Sentinel-2 over one spot is
/// about 170: two satellites, every 5 days, with overlapping orbits).
const LIMIT: usize = 250;

/// The images start at this zoom: further out, a tile needs a whole image (or several)
/// read and shrunk, which is slow.
pub const MIN_ZOOM: u8 = 8;

/// Which satellites.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Mission {
    /// Sentinel-2 (A, B, C): 10 m color, every 5 days or so.
    Sentinel2,
    /// Landsat 8 and 9: 30 m color, every 8 days together.
    Landsat,
    /// Sentinel-1 radar: sees through clouds and at night, gray (strong echoes bright).
    Sentinel1,
}

/// The names `--scenes` takes, and the sets they stand for.
pub const NAMES: &[(&str, &[Mission])] = &[
    ("optical", &[Mission::Sentinel2, Mission::Landsat]),
    ("sentinel2", &[Mission::Sentinel2]),
    ("landsat", &[Mission::Landsat]),
    ("sentinel1", &[Mission::Sentinel1]),
    ("radar", &[Mission::Sentinel1]),
    ("all", &[Mission::Sentinel2, Mission::Landsat, Mission::Sentinel1]),
];

/// The missions `name` stands for (see [`NAMES`]).
pub fn named(name: &str) -> Option<&'static [Mission]> {
    NAMES.iter().find(|(n, _)| *n == name).map(|(_, m)| *m)
}

impl Mission {
    /// The catalogue's collection.
    pub fn collection(self) -> &'static str {
        match self {
            Mission::Sentinel2 => "sentinel-2-l2a",
            Mission::Landsat => "landsat-c2-l2",
            Mission::Sentinel1 => "sentinel-1-rtc",
        }
    }

    /// Its deepest useful zoom (past it, tiles are enlarged).
    fn max_zoom(self) -> u8 {
        match self {
            Mission::Sentinel2 => 15,
            Mission::Landsat | Mission::Sentinel1 => 14,
        }
    }

    /// How the data API should draw it: which bands, and how bright.
    fn render(self) -> &'static str {
        match self {
            Mission::Sentinel2 => "assets=visual&asset_bidx=visual%7C1%2C2%2C3&nodata=0",
            Mission::Landsat => "assets=red&assets=green&assets=blue&nodata=0&color_formula=gamma+RGB+2.7%2C+saturation+1.5%2C+sigmoidal+RGB+15+0.55",
            Mission::Sentinel1 => "assets=vv&rescale=0%2C0.4&nodata=-32768",
        }
    }

    /// Credit to show.
    pub fn credit(self) -> &'static str {
        match self {
            Mission::Sentinel2 | Mission::Sentinel1 => "Contains modified Copernicus Sentinel data, via Microsoft Planetary Computer",
            Mission::Landsat => "Landsat imagery courtesy of the U.S. Geological Survey, via Microsoft Planetary Computer",
        }
    }
}

/// One image.
#[derive(Clone, Debug, PartialEq)]
pub struct Scene {
    /// The catalogue's id.
    pub id: String,
    /// Which satellites.
    pub mission: Mission,
    /// When it was taken, Unix seconds.
    pub time: f64,
    /// How cloudy, percent (radar: none).
    pub cloud: Option<f64>,
    /// The satellite itself (`Sentinel-2B`, `landsat-9`, `sentinel-1a`).
    pub platform: String,
}

impl Scene {
    /// What it is, short: `Sentinel-2B`, `Landsat 9`, `Sentinel-1A`.
    pub fn label(&self) -> String {
        let p = &self.platform;
        if let Some(n) = p.strip_prefix("landsat-") {
            return format!("Landsat {n}");
        }
        if let Some(rest) = p.strip_prefix("sentinel-").or_else(|| p.strip_prefix("Sentinel-")) {
            return format!("Sentinel-{}", rest.to_uppercase());
        }
        match self.mission {
            Mission::Sentinel2 => "Sentinel-2".into(),
            Mission::Landsat => "Landsat".into(),
            Mission::Sentinel1 => "Sentinel-1".into(),
        }
    }

    /// Its tile URL template.
    pub fn template(&self) -> String {
        format!(
            "{DATA_API}/item/tiles/WebMercatorQuad/{{z}}/{{x}}/{{y}}@1x?collection={}&item={}&{}&format=png",
            self.mission.collection(),
            self.id,
            self.mission.render()
        )
    }

    /// Its image as a map source.
    pub fn source(&self) -> Result<Arc<RasterSource>> {
        let mut s = RasterSource::new(&self.template(), false, self.mission.max_zoom())?;
        s.min_zoom = MIN_ZOOM;
        // Outside the image the tiles are clear: the map shows through.
        s.overlay = true;
        s.name = format!("{} {}", self.label(), crate::gibs::day(self.time));
        s.attribution = self.mission.credit().into();
        Ok(Arc::new(s))
    }
}

/// The search for `mission`'s images of (`lon`, `lat`) taken from `since` to `until`.
fn query(mission: Mission, lon: f64, lat: f64, since: f64, until: f64) -> serde_json::Value {
    json!({
        "collections": [mission.collection()],
        "intersects": {"type": "Point", "coordinates": [lon, lat]},
        "datetime": format!("{}/{}", iso(since), iso(until)),
        "limit": LIMIT,
        "sortby": [{"field": "datetime", "direction": "desc"}],
        "fields": {"include": ["id", "properties.datetime", "properties.eo:cloud_cover", "properties.platform"], "exclude": ["assets", "links", "geometry"]},
    })
}

/// The images of (`lon`, `lat`) by `missions` taken from `since` to `until` (Unix seconds),
/// oldest first.
pub async fn search(http: &reqwest::Client, missions: &[Mission], lon: f64, lat: f64, since: f64, until: f64) -> Result<Vec<Scene>> {
    let asks = missions.iter().map(|&m| async move {
        let resp = http
            .post(STAC_SEARCH)
            .header("content-type", "application/json")
            .body(query(m, lon, lat, since, until).to_string())
            .send()
            .await
            .context("Planetary Computer: searching for images")?;
        let status = resp.status();
        let body = resp.bytes().await.context("Planetary Computer: reading the image search")?;
        if !status.is_success() {
            let text = String::from_utf8_lossy(&body[..body.len().min(300)]).into_owned();
            bail!("Planetary Computer image search: HTTP {status}: {text}");
        }
        parse(m, &body)
    });
    let mut all = Vec::new();
    for r in futures::future::join_all(asks).await {
        all.extend(r?);
    }
    all.sort_by(|a, b| a.time.total_cmp(&b.time));
    Ok(all)
}

/// The images in a search's reply.
pub fn parse(mission: Mission, body: &[u8]) -> Result<Vec<Scene>> {
    let v: serde_json::Value = serde_json::from_slice(body).context("Planetary Computer: the image search isn't JSON")?;
    Ok(v["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let id = f["id"].as_str()?;
            // It goes into a URL: only the plain ids the catalogue uses.
            if id.is_empty() || id.len() > 200 || !id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) {
                return None;
            }
            let p = &f["properties"];
            Some(Scene {
                id: id.to_string(),
                mission,
                time: crate::sondehub::unix_time(p["datetime"].as_str()?)?,
                cloud: p["eo:cloud_cover"].as_f64(),
                platform: p["platform"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect())
}

/// The color a scene's mark takes on the timeline: bright when clear, dim when cloudy;
/// radar (no clouds to speak of) its own.
pub fn mark_rgb(s: &Scene) -> (u8, u8, u8) {
    match s.cloud {
        None => (0xc4, 0xb5, 0xfd),
        Some(c) if c < 20.0 => (0x5e, 0xea, 0xd4),
        Some(c) if c < 60.0 => (0x2c, 0x8a, 0x7e),
        Some(_) => (0x4b, 0x55, 0x63),
    }
}

/// `t` as ISO 8601 UTC, to the second.
fn iso(t: f64) -> String {
    let d = crate::gibs::day_iso(t);
    let s = t.rem_euclid(86400.0) as i64;
    format!("{d}T{:02}:{:02}:{:02}Z", s / 3600, s / 60 % 60, s % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_and_template() {
        let body = br#"{"features":[
            {"id":"LC09_L2SP_016033_20261118_02_T1","properties":{"eo:cloud_cover":0.06,"platform":"landsat-9","datetime":"2026-11-18T15:52:45.965663Z"}},
            {"id":"bad id?","properties":{"datetime":"2026-11-18T15:52:45Z"}}
        ]}"#;
        let v = parse(Mission::Landsat, body).unwrap();
        assert_eq!(v.len(), 1, "ids that aren't plain are left out");
        assert_eq!(v[0].label(), "Landsat 9");
        assert_eq!(v[0].cloud, Some(0.06));
        assert!(
            v[0].template().contains("/item/tiles/WebMercatorQuad/{z}/{x}/{y}@1x?collection=landsat-c2-l2&item=LC09_L2SP_016033_20261118_02_T1&assets=red")
        );
        let s2 = Scene { id: "x".into(), mission: Mission::Sentinel2, time: 0.0, cloud: Some(87.0), platform: "Sentinel-2B".into() };
        assert_eq!(s2.label(), "Sentinel-2B");
        assert_eq!(mark_rgb(&s2), (0x4b, 0x55, 0x63));
        assert_eq!(iso(1_795_817_902.0), "2026-11-27T22:18:22Z");
        assert_eq!(named("optical"), Some(&[Mission::Sentinel2, Mission::Landsat][..]));
        let q = query(Mission::Sentinel2, -77.39, 38.97, 0.0, 86400.0);
        assert_eq!(q["datetime"], "1970-01-01T00:00:00Z/1970-01-02T00:00:00Z");
    }
}
