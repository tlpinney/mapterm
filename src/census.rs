//! US Census Bureau data where the map is clicked (`--census`): which census tract, county,
//! state and town a point is in (the Census Geocoder, no key), the tract's outline
//! (TIGERweb, no key), and a profile of the people and housing there from the American
//! Community Survey 5-year estimates, beside the county's and the state's (the Census Data
//! API, which wants a free key: <https://api.census.gov/data/key_signup.html>). All public
//! domain. Outlines are kept 90 days and profiles 30 in `~/.cache/mapterm/census`.

use std::path::PathBuf;

use anyhow::{Context, Result, bail};
use serde_json::Value;

/// Credit to show.
pub const CREDIT: &str = "U.S. Census Bureau (ACS 5-year, TIGERweb)";

/// Where the key is asked for.
pub const KEY_SIGNUP: &str = "https://api.census.gov/data/key_signup.html";

/// The ACS 5-year releases tried, newest first (the newest comes out each December).
const ACS_YEARS: [u32; 3] = [2024, 2023, 2022];

/// One geography: its id, name, and land area.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// The Census GEOID (`51059480902` for a tract, `51059` a county, `51` a state).
    pub geoid: String,
    /// Its name (`Census Tract 4809.02`, `Fairfax County`, `Virginia`).
    pub name: String,
    /// Land area, square meters.
    pub land_m2: f64,
}

/// Where a point is, in census geography.
#[derive(Clone, Debug, PartialEq)]
pub struct Place {
    /// The census tract (a few thousand people).
    pub tract: Area,
    /// Its county (or county equivalent).
    pub county: Area,
    /// Its state.
    pub state: Area,
    /// The town or city it's in, where it's in one (incorporated or census-designated).
    pub town: Option<Area>,
}

impl Place {
    /// The state's FIPS code (`51`), the county's (`059`) and the tract's (`480902`).
    fn codes(&self) -> (&str, &str, &str) {
        let g = &self.tract.geoid;
        (&g[..2.min(g.len())], g.get(2..5).unwrap_or(""), g.get(5..).unwrap_or(""))
    }
}

/// `~/.cache/mapterm/census`.
fn cache_dir() -> PathBuf {
    crate::cache::caches_root().join("census")
}

/// A cached file's contents if it's younger than `days`.
fn cached(path: &PathBuf, days: u64) -> Option<Vec<u8>> {
    let age = std::fs::metadata(path).ok()?.modified().ok()?.elapsed().ok()?;
    (age.as_secs() < days * 86400).then(|| std::fs::read(path).ok()).flatten()
}

/// Keep `bytes` in `path` (written whole or not at all).
fn keep(path: &PathBuf, bytes: &[u8]) {
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let tmp = path.with_extension("tmp");
    if std::fs::write(&tmp, bytes).is_ok() {
        let _ = std::fs::rename(&tmp, path);
    }
}

async fn get_json(url: &str) -> Result<Value> {
    let body = crate::source::get_limited(&crate::source::http_client(), url, &[], 16 << 20)
        .await?
        .with_context(|| format!("nothing at {}", url.split('?').next().unwrap_or(url)))?;
    serde_json::from_slice(&body).context("the Census Bureau's answer isn't JSON")
}

/// Which tract, county, state and town (lon, lat) is in.
pub async fn locate(lon: f64, lat: f64) -> Result<Place> {
    let url = format!(
        "https://geocoding.geo.census.gov/geocoder/geographies/coordinates?x={lon:.6}&y={lat:.6}&benchmark=Public_AR_Current&vintage=Current_Current&format=json"
    );
    parse_place(&get_json(&url).await?)
}

/// The geographies in a geocoder answer.
pub fn parse_place(v: &Value) -> Result<Place> {
    let g = &v["result"]["geographies"];
    let area = |k: &str| -> Option<Area> {
        let x = g[k].as_array()?.first()?;
        Some(Area {
            geoid: x["GEOID"].as_str()?.to_string(),
            name: x["NAME"].as_str()?.to_string(),
            land_m2: x["AREALAND"].as_f64().or_else(|| x["AREALAND"].as_str()?.parse().ok()).unwrap_or(0.0),
        })
    };
    let Some(tract) = area("Census Tracts") else { bail!("not in a US census tract (the Census Bureau covers the US and Puerto Rico)") };
    Ok(Place {
        county: area("Counties").context("no county")?,
        state: area("States").context("no state")?,
        town: area("Incorporated Places").or_else(|| area("Census Designated Places")),
        tract,
    })
}

/// A geography's outline (GeoJSON geometry): `layer` is TIGERweb's (8 tracts, 82 counties,
/// 28 incorporated places), kept 90 days.
pub async fn outline(layer: u32, geoid: &str) -> Result<Value> {
    if !geoid.bytes().all(|b| b.is_ascii_digit()) {
        bail!("not a GEOID: {geoid}");
    }
    let path = cache_dir().join("shapes").join(format!("{layer}-{geoid}.json"));
    if let Some(b) = cached(&path, 90)
        && let Ok(v) = serde_json::from_slice::<Value>(&b)
    {
        return Ok(v);
    }
    let url = format!(
        "https://tigerweb.geo.census.gov/arcgis/rest/services/TIGERweb/tigerWMS_Current/MapServer/{layer}/query?where=GEOID%3D%27{geoid}%27&outFields=GEOID&returnGeometry=true&outSR=4326&f=geojson"
    );
    let v = get_json(&url).await?;
    let geom = v["features"][0]["geometry"].clone();
    if geom.is_null() {
        bail!("no outline for {geoid}");
    }
    keep(&path, geom.to_string().as_bytes());
    Ok(geom)
}

/// How a measure is shown.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Kind {
    /// A number of people or homes.
    Count,
    /// Dollars.
    Dollars,
    /// A share, percent.
    Percent,
    /// Years (an age).
    Years,
    /// Minutes (a commute).
    Minutes,
    /// People per square kilometer.
    PerKm2,
}

/// The measures in a profile: a label, how it's shown, and the ACS variables it's made of
/// (a number, or a ratio of sums: the first group over the second).
pub const MEASURES: &[(&str, Kind, &[&str], &[&str])] = &[
    ("population", Kind::Count, &["B01003_001E"], &[]),
    ("density", Kind::PerKm2, &["B01003_001E"], &[]),
    ("median age", Kind::Years, &["B01002_001E"], &[]),
    ("household income", Kind::Dollars, &["B19013_001E"], &[]),
    ("income per person", Kind::Dollars, &["B19301_001E"], &[]),
    ("in poverty", Kind::Percent, &["B17001_002E"], &["B17001_001E"]),
    ("bachelor's or more", Kind::Percent, &["B15003_022E", "B15003_023E", "B15003_024E", "B15003_025E"], &["B15003_001E"]),
    ("homes", Kind::Count, &["B25001_001E"], &[]),
    ("owner-occupied", Kind::Percent, &["B25003_002E"], &["B25003_001E"]),
    ("median rent", Kind::Dollars, &["B25064_001E"], &[]),
    ("median home value", Kind::Dollars, &["B25077_001E"], &[]),
    ("work from home", Kind::Percent, &["B08301_021E"], &["B08301_001E"]),
    ("commute", Kind::Minutes, &["B08013_001E"], &["B08301_001E", "-B08301_021E"]),
    ("born abroad", Kind::Percent, &["B05002_013E"], &["B05002_001E"]),
];

/// Every ACS variable the measures use.
fn variables() -> Vec<&'static str> {
    let mut v: Vec<&str> = MEASURES.iter().flat_map(|(_, _, a, b)| a.iter().chain(b.iter())).map(|s| s.trim_start_matches('-')).collect();
    v.sort();
    v.dedup();
    v
}

/// A profile: each measure's value (None: not published there, too few people), and the
/// ACS release it's from.
#[derive(Clone, Debug, PartialEq)]
pub struct Profile {
    /// The ACS 5-year release (2024: the five years to 2024).
    pub year: u32,
    /// Each of [`MEASURES`], in order.
    pub values: Vec<Option<f64>>,
}

/// The measures from one row of an ACS answer (`vars` naming its columns), for a place of
/// `land_m2` square meters.
pub fn measures(vars: &[String], row: &[Value], land_m2: f64) -> Vec<Option<f64>> {
    let get = |name: &str| -> Option<f64> {
        let i = vars.iter().position(|v| v == name)?;
        let x = row.get(i)?;
        let n = x.as_f64().or_else(|| x.as_str()?.parse().ok())?;
        // The ACS marks what it can't estimate with large negative numbers.
        (n > -1e8).then_some(n)
    };
    let sum = |names: &[&str]| -> Option<f64> {
        names.iter().try_fold(0.0, |acc, n| match n.strip_prefix('-') {
            Some(n) => Some(acc - get(n)?),
            None => Some(acc + get(n)?),
        })
    };
    MEASURES
        .iter()
        .map(|(label, kind, top, bottom)| {
            let top = sum(top)?;
            match (kind, bottom.is_empty()) {
                (Kind::PerKm2, _) => (land_m2 > 0.0).then(|| top / (land_m2 / 1e6)),
                (_, true) => Some(top),
                (Kind::Percent, false) => sum(bottom).filter(|b| *b > 0.0).map(|b| 100.0 * top / b),
                (_, false) => sum(bottom).filter(|b| *b > 0.0).map(|b| top / b),
            }
            .filter(|_| !label.is_empty())
        })
        .collect()
}

/// The ACS profile of `area` (`for` and `in` say which: `tract:480902` in `state:51
/// county:059`), with `key`; kept 30 days.
async fn profile_of(area: &Area, for_: &str, in_: &str, key: &str) -> Result<Profile> {
    let path = cache_dir().join("acs").join(format!("{}.json", area.geoid));
    let vars = variables();
    let decode = |v: &Value, year: u32| -> Option<Profile> {
        let rows = v.as_array()?;
        let head: Vec<String> = rows.first()?.as_array()?.iter().filter_map(|h| h.as_str().map(str::to_string)).collect();
        let row = rows.get(1)?.as_array()?;
        Some(Profile { year, values: measures(&head, row, area.land_m2) })
    };
    if let Some(b) = cached(&path, 30)
        && let Ok(v) = serde_json::from_slice::<Value>(&b)
        && let Some(p) = v["year"].as_u64().and_then(|y| decode(&v["rows"], y as u32))
    {
        return Ok(p);
    }
    let mut last = None;
    for year in ACS_YEARS {
        let url = format!(
            "https://api.census.gov/data/{year}/acs/acs5?get={}&for={for_}{}&key={key}",
            vars.join(","),
            if in_.is_empty() { String::new() } else { format!("&in={}", in_.replace(' ', "%20")) }
        );
        match get_json(&url).await {
            Ok(v) => {
                if let Some(p) = decode(&v, year) {
                    keep(&path, serde_json::json!({"year": year, "rows": v}).to_string().as_bytes());
                    return Ok(p);
                }
            }
            // A release not out yet: the one before. The key stays out of errors.
            Err(e) => last = Some(anyhow::anyhow!("{}", format!("{e:#}").replace(key, "<key>"))),
        }
    }
    Err(last.unwrap_or_else(|| anyhow::anyhow!("no ACS profile for {}", area.name)))
}

/// The profiles of the tract, its county and its state.
pub async fn profiles(place: &Place, key: &str) -> Result<[Profile; 3]> {
    let (st, co, tr) = place.codes();
    let (f_tract, i_tract) = (format!("tract:{tr}"), format!("state:{st} county:{co}"));
    let (f_county, i_county) = (format!("county:{co}"), format!("state:{st}"));
    let f_state = format!("state:{st}");
    let (a, b, c) = tokio::join!(
        profile_of(&place.tract, &f_tract, &i_tract, key),
        profile_of(&place.county, &f_county, &i_county, key),
        profile_of(&place.state, &f_state, "", key),
    );
    Ok([a?, b?, c?])
}

/// A value as shown: `12,345`, `$98,765`, `12.3%`, `38.2 yrs`, `29 min`, `1,234/km²`.
pub fn show(kind: Kind, v: Option<f64>) -> String {
    let Some(v) = v else { return "–".into() };
    let thousands = |n: f64| {
        let s = format!("{:.0}", n.abs());
        let mut out = String::new();
        for (i, c) in s.chars().enumerate() {
            if i > 0 && (s.len() - i) % 3 == 0 {
                out.push(',');
            }
            out.push(c);
        }
        if n < 0.0 { format!("-{out}") } else { out }
    };
    match kind {
        Kind::Count => thousands(v),
        Kind::Dollars => format!("${}", thousands(v)),
        Kind::Percent => format!("{v:.1}%"),
        Kind::Years => format!("{v:.1} yrs"),
        Kind::Minutes => format!("{v:.0} min"),
        Kind::PerKm2 => format!("{}/km²", thousands(v)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn places_and_measures() {
        let geo = serde_json::json!({"result": {"geographies": {
            "Census Tracts": [{"GEOID": "51059480902", "NAME": "Census Tract 4809.02", "AREALAND": 2386902}],
            "Counties": [{"GEOID": "51059", "NAME": "Fairfax County", "AREALAND": 1012740183}],
            "States": [{"GEOID": "51", "NAME": "Virginia", "AREALAND": 102256265428u64}],
            "Incorporated Places": [{"GEOID": "5136648", "NAME": "Herndon town", "AREALAND": 11101827}]
        }}});
        let p = parse_place(&geo).unwrap();
        assert_eq!(p.codes(), ("51", "059", "480902"));
        assert_eq!(p.town.as_ref().unwrap().name, "Herndon town");
        let vars: Vec<String> = variables().iter().map(|s| s.to_string()).collect();
        let mut row: Vec<Value> = vars.iter().map(|_| Value::from("0")).collect();
        let set = |row: &mut Vec<Value>, k: &str, v: &str| row[vars.iter().position(|x| x == k).unwrap()] = Value::from(v);
        set(&mut row, "B01003_001E", "4800");
        set(&mut row, "B17001_002E", "240");
        set(&mut row, "B17001_001E", "4800");
        set(&mut row, "B19013_001E", "-666666666");
        set(&mut row, "B08013_001E", "60000");
        set(&mut row, "B08301_001E", "2500");
        set(&mut row, "B08301_021E", "500");
        let m = measures(&vars, &row, 2_400_000.0);
        assert_eq!(m[0], Some(4800.0));
        assert_eq!(m[1], Some(2000.0), "per km²");
        assert_eq!(m[3], None, "not estimated");
        assert_eq!(m[5], Some(5.0));
        assert_eq!(m[12], Some(30.0), "minutes per commuter who doesn't work from home");
        assert_eq!(show(Kind::Dollars, Some(98765.0)), "$98,765");
        assert_eq!(show(Kind::PerKm2, Some(1234.4)), "1,234/km²");
    }
}

// The census map (`--census-map`): counties or tracts shaded by a measure, from the Census
// Bureau's bulk files (no key): the ACS 5-year tables, each every geography in the country
// in one download, and the cartographic boundary files. A release doesn't change, so each
// file is downloaded once and kept: of a table, only its county and tract rows.

/// The ACS 5-year release and boundary vintage the map uses.
pub const MAP_YEAR: u32 = 2024;

/// A measure the map can shade by: its key, label, how it's shown, and the bulk table
/// columns it's made of (a sum, or a ratio of sums: `top` over `bottom`).
#[derive(Debug)]
pub struct MapMeasure {
    /// What `--census-map` takes (`income`).
    pub key: &'static str,
    /// What the legend says (`household income`).
    pub label: &'static str,
    /// How its values are shown.
    pub kind: Kind,
    /// The columns summed on top.
    pub top: &'static [&'static str],
    /// The columns summed underneath (none: no ratio; density divides by land area).
    pub bottom: &'static [&'static str],
}

/// The measures, the default first.
pub const MAP_MEASURES: &[MapMeasure] = &[
    MapMeasure { key: "density", label: "people per km²", kind: Kind::PerKm2, top: &["B01003_E001"], bottom: &[] },
    MapMeasure { key: "income", label: "household income", kind: Kind::Dollars, top: &["B19013_E001"], bottom: &[] },
    MapMeasure { key: "age", label: "median age", kind: Kind::Years, top: &["B01002_E001"], bottom: &[] },
    MapMeasure { key: "rent", label: "median rent", kind: Kind::Dollars, top: &["B25064_E001"], bottom: &[] },
    MapMeasure { key: "home-value", label: "median home value", kind: Kind::Dollars, top: &["B25077_E001"], bottom: &[] },
    MapMeasure { key: "poverty", label: "in poverty", kind: Kind::Percent, top: &["B17001_E002"], bottom: &["B17001_E001"] },
    MapMeasure {
        key: "degree",
        label: "bachelor's or more",
        kind: Kind::Percent,
        top: &["B15003_E022", "B15003_E023", "B15003_E024", "B15003_E025"],
        bottom: &["B15003_E001"],
    },
    MapMeasure { key: "wfh", label: "work from home", kind: Kind::Percent, top: &["B08301_E021"], bottom: &["B08301_E001"] },
    MapMeasure { key: "population", label: "population", kind: Kind::Count, top: &["B01003_E001"], bottom: &[] },
];

/// The measure `key` names.
pub fn map_measure(key: &str) -> Option<usize> {
    MAP_MEASURES.iter().position(|m| m.key == key)
}

/// What the map shades: counties (zoomed out), tracts, or block groups (close in).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Level {
    /// Counties and county equivalents, the whole country.
    County,
    /// Census tracts, a state at a time.
    Tract,
    /// Block groups (a few hundred to a few thousand people), from vector tiles, for the
    /// measures they carry ([`blockgroup_value`]).
    BlockGroup,
}

/// Block groups' tiles: the ACS 2020-2024 block groups joined to their 2024 shapes, as
/// PMTiles (layer `blockgroup`), from Source Cooperative (cboettig/census; public domain).
pub const BLOCKGROUP_TILES: &str = "https://data.source.coop/cboettig/census/acs-2020-2024/blockgroup.pmtiles";
/// Credit for them.
pub const BLOCKGROUP_CREDIT: &str = "ACS block groups: U.S. Census Bureau via Source Cooperative (cboettig/census)";
/// Block groups from this zoom.
pub const BLOCKGROUP_ZOOM: f64 = 12.0;

/// Measure `key` of a block group as a style expression over the tiles' properties, and the
/// property that has to be a number for it to mean anything; None where the tiles don't
/// carry it (the map stays at tracts then).
pub fn blockgroup_value(key: &str) -> Option<(Value, &'static str)> {
    use serde_json::json;
    Some(match key {
        "density" => (json!(["/", ["get", "TotPop"], ["max", 0.001, ["/", ["get", "ALAND"], 1_000_000]]]), "TotPop"),
        "income" => (json!(["get", "MHHI"]), "MHHI"),
        "poverty" => (json!(["*", 100, ["/", ["get", "PovInd"], ["max", 1, ["get", "TotPop"]]]]), "PovInd"),
        "population" => (json!(["get", "TotPop"]), "TotPop"),
        _ => return None,
    })
}

impl Level {
    /// The level shown at `zoom` for measure `key`.
    pub fn at(zoom: f64, key: &str) -> Level {
        match zoom {
            z if z >= BLOCKGROUP_ZOOM && blockgroup_value(key).is_some() => Level::BlockGroup,
            z if z >= 8.0 => Level::Tract,
            _ => Level::County,
        }
    }

    /// The GEO_ID prefix of its rows in the bulk tables.
    fn prefix(self) -> &'static str {
        match self {
            Level::County => "0500000US",
            Level::Tract | Level::BlockGroup => "1400000US",
        }
    }

    /// Its name, plural.
    pub fn name(self) -> &'static str {
        match self {
            Level::County => "counties",
            Level::Tract => "tracts",
            Level::BlockGroup => "block groups",
        }
    }
}

/// One bulk table's county and tract rows: its columns, and each GEOID's values.
#[derive(Debug, Default)]
pub struct Table {
    /// The columns (`B01003_E001`).
    pub cols: Vec<String>,
    /// GEOID (`51059`, `51059480902`) to a value per column.
    pub rows: std::collections::HashMap<String, Vec<Option<f64>>>,
}

impl Table {
    /// As kept on disk: `{"cols": [...], "rows": {"51059": [...], ...}}`.
    fn to_json(&self) -> Value {
        let rows: serde_json::Map<String, Value> = self.rows.iter().map(|(k, v)| (k.clone(), serde_json::json!(v))).collect();
        serde_json::json!({"cols": self.cols, "rows": rows})
    }

    /// From [`Table::to_json`].
    fn from_json(v: &Value) -> Option<Table> {
        let cols = v["cols"].as_array()?.iter().filter_map(|c| c.as_str().map(str::to_string)).collect();
        let rows = v["rows"].as_object()?.iter().map(|(k, r)| (k.clone(), r.as_array().into_iter().flatten().map(Value::as_f64).collect())).collect();
        Some(Table { cols, rows })
    }

    /// Column `col` of `geoid`.
    pub fn get(&self, geoid: &str, col: &str) -> Option<f64> {
        let i = self.cols.iter().position(|c| c == col)?;
        self.rows.get(geoid)?.get(i).copied().flatten()
    }

    /// The county and tract rows of a bulk table file (pipe-separated, `GEO_ID|B01003_E001|…`).
    pub fn parse(text: &str) -> Table {
        let mut lines = text.lines();
        let head: Vec<&str> = lines.next().unwrap_or("").split('|').collect();
        // Estimates only (the margins of error are the _M columns).
        let keep: Vec<usize> = (1..head.len()).filter(|&i| head[i].contains("_E")).collect();
        let mut t = Table { cols: keep.iter().map(|&i| head[i].to_string()).collect(), ..Table::default() };
        for line in lines {
            let mut f = line.split('|');
            let Some(id) = f.next() else { continue };
            let geoid = [Level::County, Level::Tract].iter().find_map(|l| id.strip_prefix(l.prefix()));
            let Some(geoid) = geoid else { continue };
            let vals: Vec<&str> = std::iter::once("").chain(f).collect();
            let row = keep.iter().map(|&i| vals.get(i).and_then(|v| v.parse::<f64>().ok()).filter(|n| *n > -1e8)).collect();
            t.rows.insert(geoid.to_string(), row);
        }
        t
    }
}

/// Bulk table `table` (`b01003`): downloaded once (18-27 MB each) and its county and tract
/// rows kept.
pub async fn bulk_table(table: &str) -> Result<Table> {
    if !table.bytes().all(|b| b.is_ascii_alphanumeric()) {
        bail!("not a table: {table}");
    }
    let path = cache_dir().join("bulk").join(format!("{MAP_YEAR}-{table}.json"));
    if let Ok(b) = std::fs::read(&path)
        && let Some(t) = serde_json::from_slice::<Value>(&b).ok().as_ref().and_then(Table::from_json)
    {
        return Ok(t);
    }
    let url = format!("https://www2.census.gov/programs-surveys/acs/summary_file/{MAP_YEAR}/table-based-SF/data/5YRData/acsdt5y{MAP_YEAR}-{table}.dat");
    let body = crate::source::get_limited(&crate::source::http_client(), &url, &[], 96 << 20).await?.with_context(|| format!("no ACS table {table}"))?;
    let t = Table::parse(&String::from_utf8_lossy(&body));
    if t.rows.is_empty() {
        bail!("ACS table {table}: no counties or tracts in it");
    }
    keep(&path, t.to_json().to_string().as_bytes());
    Ok(t)
}

/// One shaded area: its GEOID, name, land area and outline (GeoJSON geometry).
#[derive(Clone, Debug)]
pub struct Shape {
    /// `51059` or `51059480902`.
    pub geoid: String,
    /// `Fairfax County, Virginia` or `Census Tract 4809.02, Fairfax County, Virginia`.
    pub name: String,
    /// Square meters.
    pub land_m2: f64,
    /// West, south, east, north.
    pub bbox: (f64, f64, f64, f64),
    /// Its outline.
    pub geometry: Value,
}

/// A cartographic boundary file (`cb_2024_us_county_500k`), downloaded once and kept, as
/// its shapes.
async fn boundaries(name: &str) -> Result<Vec<Shape>> {
    if !name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_') {
        bail!("not a boundary file: {name}");
    }
    let path = cache_dir().join("boundaries").join(format!("{name}.zip"));
    let zip = match std::fs::read(&path) {
        Ok(b) => b,
        Err(_) => {
            let year = name.split('_').nth(1).unwrap_or("2024");
            let url = format!("https://www2.census.gov/geo/tiger/GENZ{year}/shp/{name}.zip");
            let b = crate::source::get_limited(&crate::source::http_client(), &url, &[], 64 << 20).await?.with_context(|| format!("no {name}"))?;
            keep(&path, &b);
            b
        }
    };
    let files = crate::towers::unzip(&zip, |n| [".shp", ".dbf", ".prj", ".cpg"].iter().any(|e| n.ends_with(e)))?;
    let part = |ext: &str| files.iter().find(|(n, _)| n.ends_with(ext)).map(|(_, b)| b.as_slice());
    let shp = part(".shp").with_context(|| format!("{name}: no .shp"))?;
    let gj = crate::shp::to_geojson(&crate::shp::Parts { shp, dbf: part(".dbf"), prj: part(".prj"), cpg: part(".cpg") })?;
    Ok(gj["features"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|f| {
            let p = &f["properties"];
            let geoid = p["GEOID"].as_str()?.to_string();
            let lsad = p["NAMELSAD"].as_str().or(p["NAME"].as_str()).unwrap_or("").to_string();
            let name = match (p["NAMELSADCO"].as_str(), p["STATE_NAME"].as_str()) {
                (Some(co), Some(st)) => format!("{lsad}, {co}, {st}"),
                (None, Some(st)) => format!("{lsad}, {st}"),
                _ => lsad,
            };
            let mut b = (f64::MAX, f64::MAX, f64::MIN, f64::MIN);
            fn walk(v: &Value, b: &mut (f64, f64, f64, f64)) {
                match v.as_array() {
                    Some(a) if a.len() >= 2 && a[0].is_number() => {
                        let (x, y) = (a[0].as_f64().unwrap_or(0.0), a[1].as_f64().unwrap_or(0.0));
                        *b = (b.0.min(x), b.1.min(y), b.2.max(x), b.3.max(y));
                    }
                    Some(a) => a.iter().for_each(|x| walk(x, b)),
                    None => {}
                }
            }
            walk(&f["geometry"]["coordinates"], &mut b);
            Some(Shape { geoid, name, land_m2: p["ALAND"].as_f64().unwrap_or(0.0), bbox: b, geometry: f["geometry"].clone() })
        })
        .collect())
}

/// Every county (and county equivalent) in the country.
pub async fn counties() -> Result<Vec<Shape>> {
    boundaries(&format!("cb_{MAP_YEAR}_us_county_500k")).await
}

/// The states (to know which are in view).
pub async fn states() -> Result<Vec<Shape>> {
    boundaries(&format!("cb_{MAP_YEAR}_us_state_500k")).await
}

/// The tracts of state `fips` (`51`).
pub async fn tracts(fips: &str) -> Result<Vec<Shape>> {
    if fips.len() != 2 || !fips.bytes().all(|b| b.is_ascii_digit()) {
        bail!("not a state: {fips}");
    }
    boundaries(&format!("cb_{MAP_YEAR}_{fips}_tract_500k")).await
}

/// The tables measure `m` needs.
pub fn tables_for(m: &MapMeasure) -> Vec<String> {
    let mut t: Vec<String> = m.top.iter().chain(m.bottom).map(|c| c.split('_').next().unwrap_or("").to_ascii_lowercase()).collect();
    t.sort();
    t.dedup();
    t
}

/// Measure `m` of each of `shapes` from `tables` (by table name).
pub fn values(m: &MapMeasure, shapes: &[Shape], tables: &std::collections::HashMap<String, Table>) -> std::collections::HashMap<String, f64> {
    let get = |geoid: &str, col: &str| tables.get(&col.split('_').next().unwrap_or("").to_ascii_lowercase())?.get(geoid, col);
    let sum = |geoid: &str, cols: &[&str]| cols.iter().try_fold(0.0, |a, c| Some(a + get(geoid, c)?));
    shapes
        .iter()
        .filter_map(|s| {
            let top = sum(&s.geoid, m.top)?;
            let v = match m.kind {
                Kind::PerKm2 => (s.land_m2 > 0.0).then(|| top / (s.land_m2 / 1e6))?,
                _ if m.bottom.is_empty() => top,
                Kind::Percent => 100.0 * top / sum(&s.geoid, m.bottom).filter(|b| *b > 0.0)?,
                _ => top / sum(&s.geoid, m.bottom).filter(|b| *b > 0.0)?,
            };
            Some((s.geoid.clone(), v))
        })
        .collect()
}

/// The colors of the classes, low to high (viridis).
pub const RAMP: [(u8, u8, u8); 7] =
    [(0x44, 0x01, 0x54), (0x44, 0x3a, 0x83), (0x31, 0x68, 0x8e), (0x21, 0x90, 0x8d), (0x35, 0xb7, 0x79), (0x8f, 0xd7, 0x44), (0xfd, 0xe7, 0x25)];

/// Class breaks splitting `values` into [`RAMP`]'s classes of about as many each (quantiles):
/// the upper bound of each but the last.
pub fn breaks(values: impl Iterator<Item = f64>) -> Vec<f64> {
    let mut v: Vec<f64> = values.filter(|x| x.is_finite()).collect();
    v.sort_by(f64::total_cmp);
    if v.is_empty() {
        return Vec::new();
    }
    (1..RAMP.len()).map(|k| v[(v.len() * k / RAMP.len()).min(v.len() - 1)]).collect()
}

/// A style expression coloring a block group by measure `key` in [`RAMP`]'s classes split at
/// `breaks`, clear where it has no value.
pub fn blockgroup_color(key: &str, breaks: &[f64]) -> Option<Value> {
    let (v, need) = blockgroup_value(key)?;
    let hex = |(r, g, b): (u8, u8, u8)| format!("#{r:02x}{g:02x}{b:02x}");
    let mut step = vec![serde_json::json!("step"), v, serde_json::json!(hex(RAMP[0]))];
    for (k, b) in breaks.iter().enumerate().take(RAMP.len() - 1) {
        step.push(serde_json::json!(b));
        step.push(serde_json::json!(hex(RAMP[k + 1])));
    }
    Some(serde_json::json!(["case", ["==", ["typeof", ["get", need]], "number"], Value::Array(step), "rgba(0,0,0,0)"]))
}

/// The class of `v` given `breaks`.
pub fn class(v: f64, breaks: &[f64]) -> usize {
    breaks.iter().position(|b| v < *b).unwrap_or(breaks.len()).min(RAMP.len() - 1)
}

#[cfg(test)]
mod map_tests {
    use super::*;

    #[test]
    fn bulk_rows_and_classes() {
        let t = Table::parse(
            "GEO_ID|B01003_E001|B01003_M001\n0100000US|332387540|-555555555\n0500000US51059|1150000|-555555555\n1400000US51059480902|4800|300\n1400000US51059480903|-666666666|0\n",
        );
        assert_eq!(t.cols, vec!["B01003_E001"]);
        assert_eq!(t.rows.len(), 3, "the nation's row left out");
        assert_eq!(t.get("51059", "B01003_E001"), Some(1_150_000.0));
        assert_eq!(t.get("51059480903", "B01003_E001"), None, "not estimated");
        let shapes = vec![Shape { geoid: "51059480902".into(), name: "t".into(), land_m2: 2_400_000.0, bbox: (0.0, 0.0, 1.0, 1.0), geometry: Value::Null }];
        let tables = std::collections::HashMap::from([("b01003".to_string(), t)]);
        let v = values(&MAP_MEASURES[0], &shapes, &tables);
        assert_eq!(v["51059480902"], 2000.0);
        let b = breaks((1..=70).map(f64::from));
        assert_eq!(b.len(), 6);
        assert_eq!(class(1.0, &b), 0);
        assert_eq!(class(70.0, &b), 6);
        assert_eq!(tables_for(&MAP_MEASURES[6]), vec!["b15003"]);
        assert_eq!(Level::at(13.0, "income"), Level::BlockGroup);
        assert_eq!(Level::at(13.0, "age"), Level::Tract, "the tiles don't carry it");
        let c = blockgroup_color("income", &b).unwrap();
        assert_eq!(c[0], "case");
        assert_eq!(c[2][0], "step");
        let back = Table::from_json(&tables["b01003"].to_json()).unwrap();
        assert_eq!(back.get("51059", "B01003_E001"), Some(1_150_000.0));
    }
}
