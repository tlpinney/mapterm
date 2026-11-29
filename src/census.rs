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
