//! Loading MapLibre style documents (style spec v8) into a [`Map`]: vector sources (TileJSON
//! `url`, `tiles` templates, PMTiles), GeoJSON sources (inline or by URL) and the layers.
//! Sprites, glyphs, terrain and light don't apply in a terminal and are ignored.
//!
//! ```no_run
//! # use mapterm::Map;
//! # async fn demo() -> anyhow::Result<()> {
//! let map = Map::from_style("liberty").await?;            // OpenFreeMap by name
//! let map = Map::from_style("https://example.com/style.json").await?;
//! let map = Map::from_style("./my-style.json").await?;
//! # Ok(())
//! # }
//! ```

use anyhow::{Context, Result, bail};
use serde_json::Value as Json;

use crate::{
    map::{Map, MapSource},
    source::Source,
    spec::StyleLayer,
};

/// OpenFreeMap styles, loadable by name.
pub const OPENFREEMAP_STYLES: [&str; 5] = ["liberty", "positron", "bright", "dark", "fiord"];

/// Largest style document read.
const MAX_STYLE_BYTES: usize = 16 << 20;

/// The URL or path for a style name, URL or path.
pub fn style_location(spec: &str) -> String {
    if OPENFREEMAP_STYLES.contains(&spec) { format!("https://tiles.openfreemap.org/styles/{spec}") } else { spec.to_string() }
}

/// Read a style document from a URL, a file, or an OpenFreeMap style name.
pub async fn read_style(spec: &str) -> Result<Json> {
    if crate::mapbox::is_mapbox_url(spec) {
        let url = crate::mapbox::resolve(spec)?;
        let bytes =
            crate::source::get_doc(crate::source::keyed_client(), &url).await.map_err(crate::mapbox::redact)?.with_context(|| format!("{spec}: not found"))?;
        return serde_json::from_slice(&bytes).with_context(|| format!("{spec}: not a JSON style"));
    }
    let loc = style_location(spec);
    let bytes = if loc.starts_with("http://") || loc.starts_with("https://") {
        let http = crate::source::http_client();
        crate::source::get_doc(&http, &loc).await?.with_context(|| format!("{loc}: not found"))?
    } else {
        let len = std::fs::metadata(&loc).with_context(|| format!("reading {loc}"))?.len();
        if len as usize > MAX_STYLE_BYTES {
            bail!("{loc}: larger than {} MB", MAX_STYLE_BYTES >> 20);
        }
        std::fs::read(&loc).with_context(|| format!("reading {loc}"))?
    };
    serde_json::from_slice(&bytes).with_context(|| format!("{loc}: not a JSON style"))
}

/// A source URL as something [`Source::open`] takes: `pmtiles://` and `mbtiles://`
/// prefixes dropped (`mbtiles:///abs/path`, `mbtiles://rel/path`, as in MapLibre Native),
/// and a relative local path made relative to the style file's folder `base`.
fn source_path(url: &str, base: Option<&std::path::Path>) -> String {
    let u = url.strip_prefix("pmtiles://").or_else(|| url.strip_prefix("mbtiles://")).unwrap_or(url);
    match base {
        Some(dir) if !is_remote(u) && !u.contains("://") && std::path::Path::new(u).is_relative() => dir.join(u).to_string_lossy().into_owned(),
        _ => u.to_string(),
    }
}

fn is_remote(loc: &str) -> bool {
    loc.starts_with("http://") || loc.starts_with("https://") || crate::mapbox::is_mapbox_url(loc)
}

/// A style from the web may only point at the web: its sources can't read local files
/// (`pmtiles:///path`, `mbtiles://`, a bare path), which only the person running mapterm should name.
pub fn remote_sources_only(doc: &Json) -> Result<()> {
    for (id, s) in doc["sources"].as_object().into_iter().flatten() {
        let urls = [&s["url"], &s["data"]].into_iter().chain(s["tiles"].as_array().into_iter().flatten());
        for u in urls.filter_map(Json::as_str) {
            if !is_remote(&source_path(u, None)) {
                bail!("source \"{id}\": a style from a URL can't use the local file {u:?}");
            }
        }
    }
    Ok(())
}

/// The layers of a style document, plus warnings about what mapterm can't draw.
pub fn style_layers(doc: &Json) -> Result<(Vec<StyleLayer>, Vec<String>)> {
    let Some(layers) = doc["layers"].as_array() else { bail!("style has no \"layers\" array") };
    let mut out = Vec::new();
    let mut warnings = Vec::new();
    for j in layers {
        let (l, w) = StyleLayer::from_json(j)?;
        warnings.extend(w);
        out.push(l);
    }
    Ok((out, warnings))
}

impl Map {
    /// A map from a style: `mapterm-dark`, `mapterm-light`, `mapterm-aviation`, `mapterm-weather` or `mapterm-roads` (the built-in
    /// terminal styles over OpenFreeMap), an OpenFreeMap name ([`OPENFREEMAP_STYLES`]), a URL
    /// or a file.
    pub async fn from_style(spec: &str) -> Result<Map> {
        if let Some(theme) = spec.strip_prefix("mapterm-") {
            let dark = match theme {
                "dark" => true,
                "light" => false,
                "aviation" => return Map::aviation(Source::open(crate::source::OPENFREEMAP).await?, Schema::OpenMapTiles),
                "weather" => return Map::weather(Source::open(crate::source::OPENFREEMAP).await?, Schema::OpenMapTiles),
                "roads" => return Map::roads(Source::open(crate::source::OPENFREEMAP).await?, Schema::OpenMapTiles),
                _ => bail!("built-in styles are mapterm-dark, mapterm-light, mapterm-aviation, mapterm-weather and mapterm-roads"),
            };
            return Map::terminal(Source::open(crate::source::OPENFREEMAP).await?, Schema::OpenMapTiles, dark);
        }
        let doc = read_style(spec).await?;
        let loc = style_location(spec);
        if is_remote(&loc) {
            remote_sources_only(&doc)?;
            return Map::from_style_json(&doc).await;
        }
        // A local style's relative tile files are next to it.
        let base = std::path::Path::new(&loc).parent().map(std::path::Path::to_path_buf);
        Map::from_style_doc(&doc, base.as_deref()).await
    }

    /// A map drawing `src` with the built-in terminal style for its schema.
    pub fn terminal(src: Source, schema: Schema, dark: bool) -> Result<Map> {
        let mut map = Map::new();
        map.add_source(BASEMAP, MapSource::vector(src))?;
        map.add_style_layers(&terminal_style(schema, dark))?;
        Ok(map)
    }

    /// A map drawing `src` with the built-in aviation style ([`aviation_style`]).
    pub fn aviation(src: Source, schema: Schema) -> Result<Map> {
        let mut map = Map::new();
        map.add_source(BASEMAP, MapSource::vector(src))?;
        map.add_style_layers(&aviation_style(schema))?;
        Ok(map)
    }

    /// A map drawing `src` with the built-in weather style ([`weather_style`]).
    pub fn weather(src: Source, schema: Schema) -> Result<Map> {
        let mut map = Map::new();
        map.add_source(BASEMAP, MapSource::vector(src))?;
        map.add_style_layers(&weather_style(schema))?;
        Ok(map)
    }

    /// A map drawing `src` with the built-in roads style ([`roads_style`]).
    pub fn roads(src: Source, schema: Schema) -> Result<Map> {
        let mut map = Map::new();
        map.add_source(BASEMAP, MapSource::vector(src))?;
        map.add_style_layers(&roads_style(schema))?;
        Ok(map)
    }

    /// A map from a parsed style document. Vector sources that fail to open are errors;
    /// source types mapterm can't draw yet (raster, raster-dem, image, video) become warnings.
    /// Relative file paths in it are taken from the current folder.
    pub async fn from_style_json(doc: &Json) -> Result<Map> {
        Map::from_style_doc(doc, None).await
    }

    /// [`Map::from_style_json`] with relative file paths taken from `base`.
    async fn from_style_doc(doc: &Json, base: Option<&std::path::Path>) -> Result<Map> {
        let mut map = Map::new();
        for (id, s) in doc["sources"].as_object().into_iter().flatten() {
            match s["type"].as_str() {
                Some("vector") => {
                    let src = open_vector(s, base).await.with_context(|| format!("source \"{id}\""))?;
                    let mut src = MapSource::Vector(src);
                    if let Some(p) = s["promoteId"].as_str() {
                        src = src.with_promote_id(p);
                    }
                    map.add_source(id, src)?;
                }
                Some("geojson") => {
                    let data = match &s["data"] {
                        Json::String(url) => {
                            let http = crate::source::http_client();
                            let bytes = crate::source::get_with(&http, url, None, &[]).await?.with_context(|| format!("{url}: not found"))?;
                            serde_json::from_slice(&bytes).with_context(|| format!("{url}: not JSON"))?
                        }
                        d => d.clone(),
                    };
                    let mut src = MapSource::geojson(&data).with_context(|| format!("source \"{id}\""))?;
                    if let Some(p) = s["promoteId"].as_str() {
                        src = src.with_promote_id(p);
                    }
                    if s["cluster"].as_bool() == Some(true) {
                        let d = crate::cluster::ClusterOptions::default();
                        src = src.with_cluster(crate::cluster::ClusterOptions {
                            radius_px: s["clusterRadius"].as_f64().unwrap_or(d.radius_px),
                            max_zoom: s["clusterMaxZoom"].as_u64().map_or(d.max_zoom, |z| z.min(24) as u8),
                        });
                    }
                    map.add_source(id, src)?;
                }
                Some("raster") => match open_raster(s, base).await {
                    Ok(r) => map.add_source(id, MapSource::raster(std::sync::Arc::new(r)))?,
                    Err(e) => map.warn(format!("source \"{id}\": {e:#}")),
                },
                t => {
                    map.warn(format!("source \"{id}\": type {} is not drawn", t.unwrap_or("?")));
                    continue;
                }
            }
            // The style's own credit for a source wins over the tiles' metadata.
            if let Some(a) = s["attribution"].as_str()
                && map.source(id).is_some()
            {
                map.set_attribution(id, a)?;
            }
        }
        if let (Some(lon), Some(lat)) = (doc["center"][0].as_f64(), doc["center"][1].as_f64()) {
            map.center = Some((lon, lat, doc["zoom"].as_f64().unwrap_or(2.0)));
        }
        map.add_style_layers(doc)?;
        Ok(map)
    }

    /// Add a style document's layers on top of the current ones.
    pub fn add_style_layers(&mut self, doc: &Json) -> Result<()> {
        let (layers, warnings) = style_layers(doc)?;
        for w in warnings {
            self.warn(w);
        }
        for l in layers {
            self.add_layer(l)?;
        }
        Ok(())
    }
}

/// Open a style's raster source: `tiles` templates, a TileJSON `url`, `pmtiles://` or
/// `mbtiles://` (relative paths from `base`).
async fn open_raster(s: &Json, base: Option<&std::path::Path>) -> Result<crate::raster::RasterSource> {
    use crate::raster::RasterSource;
    // A built-in provider by name (`--raster-list`): `{"type": "raster", "mapterm:raster":
    // "naip"}`, with its key from the provider's environment variable.
    if let Some(name) = s["mapterm:raster"].as_str() {
        let p = crate::raster::preset(name).with_context(|| format!("\"mapterm:raster\": {name}: not a provider name (see mapterm --raster-list)"))?;
        let mut key = crate::raster::find_key(None, p.key_env)?;
        if key.is_none() && p.name == "mapbox" {
            key = crate::mapbox::access_token();
        }
        let mut src = RasterSource::from_preset(p, key)?;
        if let Some(z) = s["maxzoom"].as_u64() {
            src.max_zoom = src.max_zoom.min(z.min(30) as u8);
        }
        if let Some(a) = s["attribution"].as_str() {
            src.attribution = a.to_string();
        }
        src.start_session().await?;
        let missing = src.missing_params();
        if !missing.is_empty() {
            bail!("\"mapterm:raster\": {name} needs {}", missing.join(", "));
        }
        return Ok(src);
    }
    let max_zoom = s["maxzoom"].as_u64().unwrap_or(22).min(30) as u8;
    let tms = s["scheme"].as_str() == Some("tms");
    let mut src = match (s["url"].as_str(), s["tiles"].get(0).and_then(Json::as_str)) {
        (_, Some(t)) => RasterSource::new(t, tms, max_zoom)?,
        (Some(url), None) if url.starts_with("pmtiles://") || url.ends_with(".pmtiles") => RasterSource::from_pmtiles(&source_path(url, base)).await?,
        (Some(url), None) if url.starts_with("mbtiles://") || crate::mbtiles::is_mbtiles(url) => RasterSource::from_mbtiles(&source_path(url, base))?,
        (Some(url), None) => {
            let http = crate::source::http_client();
            let bytes = crate::source::get_doc(&http, url).await?.with_context(|| format!("{url}: not found"))?;
            let tj: Json = serde_json::from_slice(&bytes).with_context(|| format!("{url}: not TileJSON"))?;
            let t = tj["tiles"].get(0).and_then(Json::as_str).with_context(|| format!("{url}: no tiles"))?;
            let tms = tms || tj["scheme"].as_str() == Some("tms");
            RasterSource::new(t, tms, tj["maxzoom"].as_u64().map_or(max_zoom, |z| z.min(30) as u8))?
        }
        _ => bail!("raster source without \"url\" or \"tiles\""),
    };
    // The style spec's default raster tile size is 512.
    src.tile_px = s["tileSize"].as_u64().unwrap_or(512).clamp(64, 4096) as u32;
    if let Some(a) = s["attribution"].as_str() {
        src.attribution = a.to_string();
    }
    Ok(src)
}

/// Open a style's vector source: TileJSON `url`, `tiles` templates, or `pmtiles://` and
/// `mbtiles://` URLs (relative paths from `base`).
async fn open_vector(s: &Json, base: Option<&std::path::Path>) -> Result<crate::map::VectorSource> {
    let spec = match (s["url"].as_str(), s["tiles"].get(0).and_then(Json::as_str)) {
        (Some(url), _) => source_path(url, base),
        (None, Some(t)) => t.to_string(),
        _ => bail!("vector source without \"url\" or \"tiles\""),
    };
    let mut src = if crate::mapbox::is_mapbox_url(&spec) {
        let mut src = Source::open(&crate::mapbox::resolve(&spec)?).await?;
        // The resolved URL holds the token; show the mapbox:// one.
        src.name = spec.clone();
        src
    } else {
        Source::open(&spec).await?
    };
    if let Some(z) = s["minzoom"].as_u64() {
        src.min_zoom = z.min(30) as u8;
    }
    if let Some(z) = s["maxzoom"].as_u64() {
        src.max_zoom = z.min(30) as u8;
    }
    match MapSource::vector(src) {
        MapSource::Vector(v) => Ok(v),
        _ => unreachable!("MapSource::vector makes a vector source"),
    }
}

/// The display text of a road `ref`, as an expression: the first of several (`I 270;US 40`
/// -> `I 270`), `I 66` -> `I-66`, and bare numbers prefixed from the `network` OpenMapTiles
/// gives them (`395` on `us-interstate` -> `I-395`, `1` on `us-highway` -> `US 1`).
pub fn shield_text() -> Json {
    use serde_json::json;
    let r = json!(["to-string", ["get", "ref"]]);
    let semi = json!(["index-of", ";", r]);
    let first = json!(["case", [">=", semi, 0], ["slice", r, 0, semi], r]);
    let numeric = json!([">=", ["to-number", first, -1], 0]);
    json!([
        "case",
        ["==", ["slice", first, 0, 2], "I "],
        ["concat", "I-", ["slice", first, 2]],
        ["all", numeric, ["==", ["get", "network"], "us-interstate"]],
        ["concat", "I-", first],
        ["all", numeric, ["==", ["get", "network"], "us-highway"]],
        ["concat", "US ", first],
        first
    ])
}

/// Road label text: major roads by their ref (falling back to the name), others by name.
fn road_text(major: bool) -> Json {
    use serde_json::json;
    let shield = json!(["case", ["has", "ref"], shield_text(), ["get", "name"]]);
    if major { shield } else { json!(["case", ["has", "name"], ["get", "name"], shield]) }
}

/// Vector tile schemas the built-in terminal styles know.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Schema {
    /// OpenMapTiles: OpenFreeMap, MapTiler (water, transportation, place, ...).
    OpenMapTiles,
    /// Protomaps basemap (earth, water, roads, places, ...).
    Protomaps,
}

impl Schema {
    /// Guess the schema from a tile's source-layer names.
    pub fn detect<'a>(layers: impl IntoIterator<Item = &'a str>) -> Schema {
        if layers.into_iter().any(|l| l == "transportation" || l == "place") { Schema::OpenMapTiles } else { Schema::Protomaps }
    }
}

/// The source id the built-in styles draw from.
pub const BASEMAP: &str = "basemap";

/// A dark, quiet style for watching aircraft (`mapterm-aviation`, used by plugins that ask for it):
/// what a flight tracker shows. Land and water are dim, only motorways and trunk roads and the
/// larger places are drawn, and airports stand out: their codes from z7 (international) or
/// z9, runways as bright lines from z10, taxiways and aprons closer in. Nothing is brighter
/// than the aircraft colors. Protomaps tiles get the built-in dark style.
pub fn aviation_style(schema: Schema) -> Json {
    use serde_json::json;
    if schema == Schema::Protomaps {
        return terminal_style(schema, true);
    }
    let poly = json!(["==", ["geometry-type"], "Polygon"]);
    let lines = json!(["==", ["geometry-type"], "LineString"]);
    let fill = |id: &str, src_layer: &str, filter: Json, color: &str, min: u8| json!({"id": id, "type": "fill", "source": BASEMAP, "source-layer": src_layer, "filter": filter, "minzoom": min, "paint": {"fill-color": color}});
    let line = |id: &str, src_layer: &str, filter: Json, color: &str, min: u8| json!({"id": id, "type": "line", "source": BASEMAP, "source-layer": src_layer, "filter": filter, "minzoom": min, "paint": {"line-color": color}});
    let class_in = |classes: &[&str]| json!(["in", ["get", "class"], ["literal", classes]]);
    let layers = vec![
        fill("water", "water", poly.clone(), "#0e1a2b", 0),
        line("waterway", "waterway", json!(["all", lines.clone(), ["==", ["get", "class"], "river"]]), "#1b3150", 8),
        line("boundary", "boundary", json!(["all", ["<=", ["get", "admin_level"], 4], ["!=", ["get", "maritime"], 1]]), "#3b3552", 0),
        // Airport grounds, then aprons, then runways and taxiways over them.
        fill("aerodrome", "aeroway", json!(["all", poly.clone(), ["==", ["get", "class"], "aerodrome"]]), "#171b22", 10),
        fill("apron", "aeroway", json!(["all", poly.clone(), ["==", ["get", "class"], "apron"]]), "#232832", 13),
        fill("runway-area", "aeroway", json!(["all", poly.clone(), ["==", ["get", "class"], "runway"]]), "#3a404c", 12),
        line("road-trunk", "transportation", class_in(&["trunk"]), "#2a2a2a", 9),
        line("road-motorway", "transportation", class_in(&["motorway"]), "#363636", 6),
        line("taxiway", "aeroway", json!(["all", lines.clone(), ["==", ["get", "class"], "taxiway"]]), "#56606f", 13),
        line("runway", "aeroway", json!(["all", lines.clone(), ["==", ["get", "class"], "runway"]]), "#d8dee9", 10),
        // Runway numbers (ref, such as 01/19) where there's room.
        json!({"id": "runway-label", "type": "symbol", "source": BASEMAP, "source-layer": "aeroway", "minzoom": 14,
               "filter": ["all", lines.clone(), ["==", ["get", "class"], "runway"]],
               "layout": {"text-field": ["get", "ref"], "symbol-placement": "line"}, "paint": {"text-color": "#8a93a3"}}),
        // Airports by code: international ones from z7, the rest from z9.
        json!({"id": "airport", "type": "symbol", "source": BASEMAP, "source-layer": "aerodrome_label", "minzoom": 7,
               "filter": ["any", [">=", ["zoom"], 9], ["==", ["get", "class"], "international"]],
               "layout": {"icon-image": "airport",
                          "text-field": ["coalesce", ["get", "iata"], ["get", "icao"], ["get", "name"]],
                          "text-font": ["literal", ["Bold"]],
                          "symbol-sort-key": ["match", ["get", "class"], "international", 0, "public", 1, "regional", 2, 3]},
               "paint": {"text-color": "#7fb2ff"}}),
        // Places: countries, states and cities, then towns from z9; dim, under the airports.
        json!({"id": "place", "type": "symbol", "source": BASEMAP, "source-layer": "place",
               "filter": ["any", ["in", ["get", "class"], ["literal", ["country", "state", "city"]]], ["all", [">=", ["zoom"], 9], ["==", ["get", "class"], "town"]]],
               "layout": {"text-field": ["get", "name"],
                          "symbol-sort-key": ["+", 10, ["-", ["coalesce", ["get", "rank"], 10], ["match", ["get", "class"], "country", 9, "state", 6, "city", 4, 0]]]},
               "paint": {"text-color": ["match", ["get", "class"], "city", "#8b8f98", "#62666e"]}}),
    ];
    json!({"version": 8, "sources": {}, "layers": layers})
}

/// A neutral style for weather (`mapterm-weather`, the default with `--radar` and `--alerts`):
/// greys only, so radar and alert colors are the only color on the map. Water is a slightly
/// different grey, never blue (radar's light rain is blue); coastlines and state and country
/// borders are lines, which stay readable over the radar (it sits under the text); motorways
/// faintly from z7; cities in a light grey that reads over radar colors, states and
/// countries dimmer, towns from z9. Protomaps tiles get the built-in dark style.
pub fn weather_style(schema: Schema) -> Json {
    use serde_json::json;
    if schema == Schema::Protomaps {
        return terminal_style(schema, true);
    }
    let poly = json!(["==", ["geometry-type"], "Polygon"]);
    let layers = vec![
        json!({"id": "water", "type": "fill", "source": BASEMAP, "source-layer": "water", "filter": poly.clone(), "paint": {"fill-color": "#181b20"}}),
        // The coast: the water's edge as a line.
        json!({"id": "coast", "type": "line", "source": BASEMAP, "source-layer": "water", "filter": poly.clone(), "paint": {"line-color": "#4b525c"}}),
        json!({"id": "road-motorway", "type": "line", "source": BASEMAP, "source-layer": "transportation", "minzoom": 7,
               "filter": ["in", ["get", "class"], ["literal", ["motorway"]]], "paint": {"line-color": "#2f3238"}}),
        json!({"id": "boundary-state", "type": "line", "source": BASEMAP, "source-layer": "boundary",
               "filter": ["all", ["in", ["get", "admin_level"], ["literal", [3, 4]]], ["!=", ["get", "maritime"], 1]], "paint": {"line-color": "#5c636e"}}),
        json!({"id": "boundary-country", "type": "line", "source": BASEMAP, "source-layer": "boundary",
               "filter": ["all", ["<=", ["get", "admin_level"], 2], ["!=", ["get", "maritime"], 1]], "paint": {"line-color": "#8a919c"}}),
        json!({"id": "place", "type": "symbol", "source": BASEMAP, "source-layer": "place",
               "filter": ["any", ["in", ["get", "class"], ["literal", ["country", "state", "city"]]], ["all", [">=", ["zoom"], 9], ["==", ["get", "class"], "town"]]],
               "layout": {"text-field": ["get", "name"],
                          "symbol-sort-key": ["+", 10, ["-", ["coalesce", ["get", "rank"], 10], ["match", ["get", "class"], "country", 9, "state", 6, "city", 4, 0]]]},
               "paint": {"text-color": ["match", ["get", "class"], "city", "#d0d4da", "town", "#a9aeb6", "#7c828b"]}}),
    ];
    json!({"version": 8, "sources": {}, "layers": layers})
}

/// A style for looking at roads (`mapterm-roads`, the default with `--closures`): every road
/// drawn and named, in greys and cool whites by class (motorways brightest), over dim land and
/// water, with county, state and country lines; no reds, oranges or yellows, which are
/// closures' colors. Protomaps tiles get the built-in dark style.
pub fn roads_style(schema: Schema) -> Json {
    use serde_json::json;
    if schema == Schema::Protomaps {
        return terminal_style(schema, true);
    }
    let poly = json!(["==", ["geometry-type"], "Polygon"]);
    let lines = json!(["==", ["geometry-type"], "LineString"]);
    // (class, color, first zoom drawn, first zoom named, label sort key)
    let roads = [
        ("path", "#3a3e45", 15, 16, 0),
        ("minor", "#5c616a", 12, 15, -5),
        ("tertiary", "#7f8690", 10, 13, -10),
        ("secondary", "#9ea6b1", 8, 12, -15),
        ("primary", "#bcc4ce", 6, 10, -20),
        ("trunk", "#d6dde6", 4, 8, -25),
        ("motorway", "#f0f4f8", 0, 7, -30),
    ];
    let classes = |name: &str| match name {
        "minor" => json!(["minor", "service", "busway"]),
        "path" => json!(["path", "track"]),
        n => json!([n]),
    };
    let mut layers = vec![
        json!({"id": "water", "type": "fill", "source": BASEMAP, "source-layer": "water", "filter": poly.clone(), "paint": {"fill-color": "#141a22"}}),
        json!({"id": "park", "type": "fill", "source": BASEMAP, "source-layer": "park", "filter": poly.clone(), "paint": {"fill-color": "#161b18"}}),
        json!({"id": "building", "type": "fill", "source": BASEMAP, "source-layer": "building", "minzoom": 15, "filter": poly.clone(), "paint": {"fill-color": "#24272c"}}),
        json!({"id": "rail", "type": "line", "source": BASEMAP, "source-layer": "transportation", "minzoom": 12,
               "filter": ["in", ["get", "class"], ["literal", ["rail", "transit"]]], "paint": {"line-color": "#4a4458"}}),
        // Counties (admin level 6), then states and countries brighter.
        json!({"id": "boundary-county", "type": "line", "source": BASEMAP, "source-layer": "boundary", "minzoom": 8,
               "filter": ["all", ["in", ["get", "admin_level"], ["literal", [5, 6]]], ["!=", ["get", "maritime"], 1]], "paint": {"line-color": "#3f4652"}}),
        json!({"id": "boundary-state", "type": "line", "source": BASEMAP, "source-layer": "boundary",
               "filter": ["all", ["in", ["get", "admin_level"], ["literal", [3, 4]]], ["!=", ["get", "maritime"], 1]], "paint": {"line-color": "#6a7280"}}),
        json!({"id": "boundary-country", "type": "line", "source": BASEMAP, "source-layer": "boundary",
               "filter": ["all", ["<=", ["get", "admin_level"], 2], ["!=", ["get", "maritime"], 1]], "paint": {"line-color": "#8a919c"}}),
    ];
    // Smallest first, so major roads stay on top.
    for (name, color, min, _, _) in &roads {
        layers.push(json!({"id": format!("road-{name}"), "type": "line", "source": BASEMAP, "source-layer": "transportation", "minzoom": min,
                           "filter": ["in", ["get", "class"], ["literal", classes(name)]], "paint": {"line-color": color}}));
    }
    // Names along the roads: motorways and trunks bold and by their ref (I 66).
    for (name, color, _, min_label, sort) in &roads {
        let class = if *name == "minor" {
            json!(["!", ["in", ["get", "class"], ["literal", ["motorway", "trunk", "primary", "secondary", "tertiary"]]]])
        } else {
            json!(["==", ["get", "class"], name])
        };
        layers.push(
            json!({"id": format!("road-{name}-label"), "type": "symbol", "source": BASEMAP, "source-layer": "transportation_name", "minzoom": min_label,
                           "filter": ["all", lines.clone(), class],
                           "layout": {"text-field": road_text(*sort <= -20), "symbol-placement": "line", "symbol-sort-key": sort,
                                      "text-font": if *sort <= -25 { json!(["literal", ["Bold"]]) } else { json!(["literal", ["Regular"]]) }},
                           "paint": {"text-color": color}}),
        );
    }
    layers.push(json!({"id": "place", "type": "symbol", "source": BASEMAP, "source-layer": "place",
        "filter": ["any", ["in", ["get", "class"], ["literal", ["country", "state", "city", "town"]]], ["all", [">=", ["zoom"], 11], ["in", ["get", "class"], ["literal", ["village", "suburb"]]]]],
        "layout": {"text-field": ["get", "name"],
                   "symbol-sort-key": ["-", ["coalesce", ["get", "rank"], 10], ["match", ["get", "class"], "country", 95, "state", 80, "city", 70, "town", 55, 40]]},
        "paint": {"text-color": ["match", ["get", "class"], "city", "#9aa3b0", "town", "#7f8896", "#646c78"]}}));
    json!({"version": 8, "name": "mapterm roads", "sources": {}, "layers": layers})
}

/// mapterm's own styles, tuned for terminal cells: few layers, roads drawn smallest first so
/// major roads stay on top, labels ranked by importance. `dark` picks colors for a dark
/// terminal background (the background itself is left to the terminal). Pair with a source
/// named [`BASEMAP`].
pub fn terminal_style(schema: Schema, dark: bool) -> Json {
    use serde_json::json;
    let c = |d: &str, l: &str| -> Json { json!(if dark { d } else { l }) };
    let water = c("#162a46", "#a8c6e4");
    let park = c("#1a3220", "#cae2c0");
    let building = c("#303036", "#dad4ce");
    let waterway = c("#5082be", "#3264aa");
    let rail = c("#736e8c", "#786e96");
    let boundary = c("#9669aa", "#8c5aa0");
    let place = c("#e1e1e1", "#191919");
    let poi = c("#c8a2e0", "#7b3fa0");
    // (name, color, first zoom drawn, first zoom labelled, label sort key)
    let roads = [
        ("path", c("#464646", "#b9b9b9"), 16, 15, 0),
        ("minor", c("#585858", "#a5a5a5"), 14, 15, -5),
        ("tertiary", c("#828282", "#828282"), 12, 14, -10),
        ("secondary", c("#aaaaaa", "#646464"), 9, 13, -15),
        ("primary", c("#d2c36e", "#a0821e"), 7, 11, -20),
        ("trunk", c("#e1a046", "#c3781e"), 0, 0, -25),
        ("motorway", c("#eb6e3c", "#cd5028"), 0, 0, -30),
    ];
    // Road labels come from lines only: OpenMapTiles also has motorway junction points
    // (exit numbers like "2A; 2B") in transportation_name.
    let label = |id: &str, src_layer: &str, filter: Json, text: Json, color: &Json, sort: Json, bold: Json| {
        let filter = json!(["all", ["==", ["geometry-type"], "LineString"], filter]);
        json!({"id": id, "type": "symbol", "source": BASEMAP, "source-layer": src_layer, "filter": filter,
               "layout": {"text-field": text, "symbol-sort-key": sort, "symbol-placement": "line",
                          "text-font": ["case", bold, ["literal", ["Bold"]], ["literal", ["Regular"]]]},
               "paint": {"text-color": color}})
    };
    let mut layers = Vec::new();
    let fill = |id: &str, src_layer: &str, filter: Json, color: &Json, min: u8| json!({"id": id, "type": "fill", "source": BASEMAP, "source-layer": src_layer, "filter": filter, "minzoom": min, "paint": {"fill-color": color}});
    let line = |id: &str, src_layer: &str, filter: Json, color: &Json, min: u8| json!({"id": id, "type": "line", "source": BASEMAP, "source-layer": src_layer, "filter": filter, "minzoom": min, "paint": {"line-color": color}});
    let poly = json!(["==", ["geometry-type"], "Polygon"]);
    let lines = json!(["==", ["geometry-type"], "LineString"]);
    // A river's centerline runs down the middle of its water polygon and stops at its mouth,
    // so drawn bright it shows as a stray line, and as a stub into the water it flows into.
    // From z11, where rivers have polygons, they take the water color (as MapLibre styles do)
    // and disappear into them; streams, canals and ditches stay bright.
    let river_line = |attr: &str| json!(["match", ["get", attr], "river", ["step", ["zoom"], waterway.clone(), 11, water.clone()], waterway.clone()]);
    match schema {
        Schema::OpenMapTiles => {
            layers.push(fill("park", "park", poly.clone(), &park, 0));
            layers.push(fill("landcover", "landcover", json!(["in", ["get", "class"], ["literal", ["wood", "grass", "forest"]]]), &park, 0));
            layers.push(fill("water", "water", poly.clone(), &water, 0));
            layers.push(fill("building", "building", poly.clone(), &building, 14));
            layers.push(line("waterway", "waterway", lines.clone(), &river_line("class"), 9));
            layers.push(line("boundary", "boundary", json!(["all", ["<=", ["get", "admin_level"], 4], ["!=", ["get", "maritime"], 1]]), &boundary, 0));
            layers.push(line("rail", "transportation", json!(["in", ["get", "class"], ["literal", ["rail", "transit"]]]), &rail, 11));
            for (name, color, min, _, _) in &roads {
                let classes = match *name {
                    "minor" => json!(["minor", "service", "busway"]),
                    "path" => json!(["path", "track"]),
                    n => json!([n]),
                };
                layers.push(line(&format!("road-{name}"), "transportation", json!(["in", ["get", "class"], ["literal", classes]]), color, *min));
            }
            layers.push(json!({"id": "water-name", "type": "symbol", "source": BASEMAP, "source-layer": "water_name",
                               "filter": ["==", ["geometry-type"], "Point"],
                               "layout": {"text-field": ["get", "name"], "text-font": ["Italic"]}, "paint": {"text-color": waterway}}));
            for (name, color, _, min_label, sort) in &roads {
                let class = if *name == "minor" {
                    json!(["!", ["in", ["get", "class"], ["literal", ["motorway", "trunk", "primary", "secondary", "tertiary"]]]])
                } else {
                    json!(["==", ["get", "class"], name])
                };
                // Major roads are labelled by their ref (I 66), others by name.
                let text = road_text(*sort <= -20);
                let mut l = label(&format!("road-{name}-label"), "transportation_name", class, text, color, json!(sort), json!(*sort <= -25));
                l["minzoom"] = json!(min_label);
                layers.push(l);
            }
            // Points of interest as icon glyphs with names: the most important from z15
            // (OpenMapTiles ranks them per tile, 1 first), more as you zoom in.
            layers.push(json!({"id": "poi", "type": "symbol", "source": BASEMAP, "source-layer": "poi", "minzoom": 15,
                "filter": ["all", ["==", ["geometry-type"], "Point"], ["<=", ["coalesce", ["get", "rank"], 99], ["step", ["zoom"], 4, 16, 14, 17, 99]]],
                "layout": {"icon-image": ["get", "class"], "text-field": ["get", "name"], "symbol-sort-key": ["coalesce", ["get", "rank"], 99]},
                "paint": {"text-color": poi}}));
            layers.push(json!({"id": "airport", "type": "symbol", "source": BASEMAP, "source-layer": "aerodrome_label", "minzoom": 10,
                "layout": {"icon-image": "airport", "text-field": ["coalesce", ["get", "iata"], ["get", "name"]]},
                "paint": {"text-color": poi}}));
            layers.push(json!({"id": "place", "type": "symbol", "source": BASEMAP, "source-layer": "place",
                "layout": {"text-field": ["get", "name"],
                           "symbol-sort-key": ["-", ["coalesce", ["get", "rank"], 10],
                               ["match", ["get", "class"], ["continent", "country"], 95, "state", 80, "city", 70, "town", 55, ["village", "suburb"], 40, 25]],
                           "text-font": ["case", ["==", ["get", "class"], "city"], ["literal", ["Bold"]], ["literal", ["Regular"]]]},
                "paint": {"text-color": place}}));
        }
        Schema::Protomaps => {
            layers.push(fill(
                "park",
                "landuse",
                json!([
                    "in",
                    ["get", "kind"],
                    [
                        "literal",
                        [
                            "park",
                            "forest",
                            "wood",
                            "nature_reserve",
                            "golf_course",
                            "cemetery",
                            "grass",
                            "meadow",
                            "garden",
                            "playground",
                            "protected_area",
                            "national_park",
                            "recreation_ground"
                        ]
                    ]
                ]),
                &park,
                0,
            ));
            layers.push(fill("landcover", "landcover", json!(["in", ["get", "kind"], ["literal", ["forest", "wood", "grass", "meadow"]]]), &park, 0));
            layers.push(fill("water", "water", poly.clone(), &water, 0));
            layers.push(fill("building", "buildings", poly.clone(), &building, 15));
            layers.push(line("waterway", "water", lines.clone(), &river_line("kind"), 0));
            layers.push(line("boundary", "boundaries", json!(["in", ["get", "kind"], ["literal", ["country", "region"]]]), &boundary, 0));
            layers.push(line("rail", "roads", json!(["==", ["get", "kind"], "rail"]), &rail, 0));
            layers.push(line("transit", "transit", lines.clone(), &rail, 11));
            let filter = |name: &str| match name {
                "motorway" => json!(["==", ["get", "kind"], "highway"]),
                "trunk" => json!(["all", ["==", ["get", "kind"], "major_road"], ["==", ["get", "kind_detail"], "trunk"]]),
                "primary" => json!(["all", ["==", ["get", "kind"], "major_road"], ["==", ["get", "kind_detail"], "primary"]]),
                "secondary" => json!(["all", ["==", ["get", "kind"], "major_road"], ["!", ["in", ["get", "kind_detail"], ["literal", ["trunk", "primary"]]]]]),
                "tertiary" => json!(["==", ["get", "kind"], "medium_road"]),
                "minor" => json!(["!", ["in", ["get", "kind"], ["literal", ["highway", "major_road", "medium_road", "path", "rail"]]]]),
                _ => json!(["==", ["get", "kind"], "path"]),
            };
            for (name, color, min, _, _) in &roads {
                layers.push(line(&format!("road-{name}"), "roads", filter(name), color, *min));
            }
            layers.push(json!({"id": "water-name", "type": "symbol", "source": BASEMAP, "source-layer": "water",
                               "filter": ["==", ["geometry-type"], "Point"],
                               "layout": {"text-field": ["get", "name"], "text-font": ["Italic"]}, "paint": {"text-color": waterway}}));
            for (name, color, _, min_label, sort) in &roads {
                let text = road_text(*sort <= -20);
                let mut l = label(&format!("road-{name}-label"), "roads", filter(name), text, color, json!(sort), json!(*sort <= -25));
                l["minzoom"] = json!(min_label);
                layers.push(l);
            }
            // Points of interest: Protomaps gives each a zoom to appear from.
            layers.push(json!({"id": "poi", "type": "symbol", "source": BASEMAP, "source-layer": "pois", "minzoom": 14,
                "filter": ["all", ["==", ["geometry-type"], "Point"], ["<=", ["coalesce", ["get", "min_zoom"], 16], ["+", ["zoom"], 0.5]]],
                "layout": {"icon-image": ["get", "kind"], "text-field": ["get", "name"], "symbol-sort-key": ["coalesce", ["get", "min_zoom"], 16]},
                "paint": {"text-color": poi}}));
            layers.push(json!({"id": "place", "type": "symbol", "source": BASEMAP, "source-layer": "places",
                "filter": ["<=", ["coalesce", ["get", "min_zoom"], 0], ["+", ["zoom"], 0.5]],
                "layout": {"text-field": ["get", "name"],
                           "symbol-sort-key": ["-", 0, ["+", ["match", ["get", "kind"], "country", 90, "region", 70, "locality", 50, 30],
                               ["*", 3, ["coalesce", ["get", "population_rank"], 0]]]],
                           "text-font": ["case", ["all", ["==", ["get", "kind"], "locality"], [">=", ["coalesce", ["get", "population_rank"], 0], 10]],
                               ["literal", ["Bold"]], ["literal", ["Regular"]]]},
                "paint": {"text-color": place}}));
        }
    }
    json!({"version": 8, "name": format!("mapterm {}", if dark { "dark" } else { "light" }), "sources": {}, "layers": layers})
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_roads_style_has_no_closure_colors() {
        // Closures are red, orange, amber and yellow: no color in the style leans warm.
        let style = super::roads_style(super::Schema::OpenMapTiles);
        let text = style.to_string();
        let colors: Vec<&str> = text.split('"').filter(|t| t.starts_with('#') && t.len() == 7).collect();
        assert!(colors.len() > 10);
        for c in colors {
            let v = |i: usize| u8::from_str_radix(&c[i..i + 2], 16).unwrap() as i32;
            let (r, g, b) = (v(1), v(3), v(5));
            assert!(r <= g + 12 && r <= b + 12, "{c} is warm");
        }
        assert!(text.contains("boundary-county") && text.contains("road-minor-label"));
    }

    #[test]
    fn the_weather_style_is_grey() {
        // Radar and alerts are the only color: every color in the style is a grey (no blue
        // water to mistake for light rain).
        let style = super::weather_style(super::Schema::OpenMapTiles);
        let text = style.to_string();
        let colors: Vec<&str> = text.split('"').filter(|t| t.starts_with('#') && t.len() == 7).collect();
        assert!(colors.len() >= 6, "{colors:?}");
        for c in colors {
            let ch: Vec<i32> = (0..3).map(|k| i32::from_str_radix(&c[1 + 2 * k..3 + 2 * k], 16).unwrap()).collect();
            let spread = ch.iter().max().unwrap() - ch.iter().min().unwrap();
            assert!(spread <= 0x12, "{c} isn't grey");
        }
        let ids: Vec<&str> = style["layers"].as_array().unwrap().iter().filter_map(|l| l["id"].as_str()).collect();
        assert!(ids.contains(&"coast") && ids.contains(&"boundary-state") && ids.contains(&"place"), "{ids:?}");
    }

    use super::*;
    use crate::{cluster::ClusterOptions, map::MapSource};
    use serde_json::json;

    #[test]
    fn names_resolve_to_openfreemap() {
        assert_eq!(style_location("liberty"), "https://tiles.openfreemap.org/styles/liberty");
        assert_eq!(style_location("./mine.json"), "./mine.json");
        assert_eq!(style_location("https://x/style.json"), "https://x/style.json");
    }

    #[tokio::test]
    async fn raster_providers_by_name() {
        // `mapterm:raster` names a built-in provider; `maxzoom` caps it. (OSM needs no
        // session, so this stays offline.)
        let style = json!({"version": 8, "sources": {"o": {"type": "raster", "mapterm:raster": "osm", "maxzoom": 12}},
            "layers": [{"id": "o", "type": "raster", "source": "o", "minzoom": 3}]});
        let map = Map::from_style_json(&style).await.unwrap();
        let Some(MapSource::Raster(r)) = map.source("o") else { panic!("o") };
        assert_eq!(r.src.max_zoom, 12);
        assert!(r.src.attribution.contains("OpenStreetMap"));
        let bad = json!({"version": 8, "sources": {"x": {"type": "raster", "mapterm:raster": "nope"}}, "layers": []});
        let err = match Map::from_style_json(&bad).await {
            Err(e) => format!("{e:#}"),
            Ok(m) => m.warnings().join(" "),
        };
        assert!(err.contains("not a provider name"), "{err}");
    }

    #[tokio::test]
    async fn a_style_with_inline_sources() {
        let doc = json!({
            "version": 8,
            "center": [-77.03, 38.89], "zoom": 11,
            "sources": {
                "sites": {"type": "geojson", "promoteId": "code", "cluster": true, "clusterRadius": 80, "clusterMaxZoom": 12,
                          "attribution": "<b>Site Data</b>",
                          "data": {"type": "Feature", "properties": {"code": "A1"}, "geometry": {"type": "Point", "coordinates": [-77.03, 38.89]}}},
                "imagery": {"type": "raster", "tiles": ["https://tiles.example/{z}/{x}/{y}.png"], "tileSize": 256, "maxzoom": 17,
                            "attribution": "Example Imagery"},
                "relief": {"type": "raster-dem", "url": "https://dem.example/tiles.json"}
            },
            "layers": [
                {"id": "bg", "type": "background", "paint": {"background-color": "#000"}},
                {"id": "img", "type": "raster", "source": "imagery"},
                {"id": "dots", "type": "circle", "source": "sites", "paint": {"circle-color": "#f00", "circle-blur": 1}},
                {"id": "odd", "type": "fill", "source": "sites", "filter": ["within", {}]},
                {"id": "hills", "type": "hillshade", "source": "relief"}
            ]
        });
        let map = Map::from_style_json(&doc).await.unwrap();
        assert_eq!(map.center, Some((-77.03, 38.89, 11.0)));
        assert_eq!(map.layer_ids(), vec!["bg", "img", "dots", "odd", "hills"]);
        // Sources: GeoJSON with its options, raster with its size and credit, raster-dem skipped.
        let Some(MapSource::GeoJson(g)) = map.source("sites") else { panic!("sites") };
        assert_eq!(g.promote_id.as_deref(), Some("code"));
        assert_eq!(g.cluster_options(), Some(ClusterOptions { radius_px: 80.0, max_zoom: 12 }));
        assert_eq!(g.attribution.as_deref(), Some("Site Data"), "HTML credit as text");
        let Some(MapSource::Raster(r)) = map.source("imagery") else { panic!("imagery") };
        assert_eq!((r.src.tile_px, r.src.max_zoom, r.src.attribution.as_str()), (256, 17, "Example Imagery"));
        assert!(map.source("relief").is_none());
        // What couldn't be used is reported, and the unusable filter hides its layer.
        let w = map.warnings().join("\n");
        assert!(w.contains("relief") && w.contains("raster-dem"), "{w}");
        assert!(w.contains("odd") && w.contains("hidden"), "{w}");
        assert!(!map.layer("odd").unwrap().visible);
        assert_eq!(map.attributions(11.0), vec!["Example Imagery", "Site Data"]);
    }

    #[tokio::test]
    async fn bad_styles_fail_clearly() {
        let no_layers = Map::from_style_json(&json!({"version": 8, "sources": {}})).await;
        assert!(no_layers.err().expect("an error").to_string().contains("layers"));
        let no_url = Map::from_style_json(&json!({"version": 8, "sources": {"v": {"type": "vector"}}, "layers": []})).await;
        assert!(format!("{:#}", no_url.err().expect("an error")).contains("url"));
        let mapbox = Map::from_style_json(&json!({"version": 8, "sources": {"v": {"type": "vector", "url": "mapbox://mapbox.streets"}}, "layers": []})).await;
        assert!(format!("{:#}", mapbox.err().expect("an error")).contains("mapbox://"));
        let missing = read_style("/nonexistent/style.json").await;
        assert!(missing.is_err());
    }

    #[tokio::test]
    async fn mbtiles_sources_next_to_the_style() {
        // A style in a folder with its MBTiles files, named relative to it (as MapLibre
        // Native's mbtiles://), opened from elsewhere: vector as a source, image as raster.
        let dir = std::env::temp_dir().join(format!("mapterm-style-mbt-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mvt = crate::mvt::tests_support::square_tile_with_id("water", 4096, Some(1));
        let v = crate::mbtiles::tests::write("pbf", &[((0, 0, 0), mvt)], &[("name", "Squares")]);
        let mut png = Vec::new();
        image::RgbaImage::from_pixel(4, 4, image::Rgba([0, 0, 255, 255])).write_to(&mut std::io::Cursor::new(&mut png), image::ImageFormat::Png).unwrap();
        let r = crate::mbtiles::tests::write("png", &[((0, 0, 0), png)], &[]);
        std::fs::rename(&v, dir.join("city.mbtiles")).unwrap();
        std::fs::rename(&r, dir.join("ortho.mbtiles")).unwrap();
        let style = dir.join("style.json");
        std::fs::write(
            &style,
            r#"{"version": 8, "sources": {"city": {"type": "vector", "url": "mbtiles://city.mbtiles"},
                "ortho": {"type": "raster", "url": "mbtiles://./ortho.mbtiles", "tileSize": 256}},
              "layers": [{"id": "o", "type": "raster", "source": "ortho"}, {"id": "w", "type": "fill", "source": "city", "source-layer": "water"}]}"#,
        )
        .unwrap();
        let map = Map::from_style(style.to_str().unwrap()).await.unwrap();
        assert!(map.warnings().is_empty(), "{:?}", map.warnings());
        let Some(MapSource::Vector(src)) = map.source("city") else { panic!("city is a vector source") };
        assert_eq!((src.min_zoom, src.max_zoom), (0, 0), "the file's zoom range, from its tiles");
        assert!(matches!(map.source("ortho"), Some(MapSource::Raster(_))));
        // An absolute path works too (three slashes).
        let abs =
            format!(r#"{{"version": 8, "sources": {{"c": {{"type": "vector", "url": "mbtiles://{}"}}}}, "layers": []}}"#, dir.join("city.mbtiles").display());
        assert!(Map::from_style_json(&serde_json::from_str(&abs).unwrap()).await.unwrap().source("c").is_some());
        // A style from the web can't name local files.
        let web = json!({"sources": {"c": {"type": "vector", "url": "mbtiles://city.mbtiles"}}});
        assert!(remote_sources_only(&web).is_err());
        assert_eq!(source_path("pmtiles://https://x/y.pmtiles", Some(&dir)), "https://x/y.pmtiles");
        for f in ["city.mbtiles", "ortho.mbtiles", "style.json"] {
            let _ = std::fs::remove_file(dir.join(f));
        }
        let _ = std::fs::remove_dir(&dir);
    }

    #[tokio::test]
    async fn read_style_from_a_file() {
        let path = std::env::temp_dir().join(format!("mapterm-style-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"version": 8, "sources": {}, "layers": [{"id": "bg", "type": "background"}]}"#).unwrap();
        let map = Map::from_style(path.to_str().unwrap()).await.unwrap();
        assert_eq!(map.layer_ids(), vec!["bg"]);
        std::fs::write(&path, "not json").unwrap();
        assert!(Map::from_style(path.to_str().unwrap()).await.is_err());
        let _ = std::fs::remove_file(&path);
    }
}
