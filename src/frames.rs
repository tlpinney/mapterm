//! Pictures of the map at different times, from a plugin: radar scans, satellite images. The
//! plugin says where each one's tiles are and when it's of; mapterm loads them, shows the one
//! for the clock's time and plays them ([`crate::timelayer::TimeRaster`]).

use std::sync::{Arc, Mutex, OnceLock};

use anyhow::{Context, Result, bail};
use ratatui::style::Color;
use serde_json::Value;

use crate::plugin::{TextLine, color, text};
use crate::raster::RasterSource;

/// The most frames taken from one plugin.
const MOST: usize = 1000;

/// A plugin's pictures (`frames` in the protocol).
#[derive(Clone, Debug, PartialEq)]
pub struct Frames {
    /// Each picture.
    pub frames: Vec<Frame>,
    /// How long the last stays up, seconds (each other one lasts until the next).
    pub last_for: f64,
    /// How opaque they're drawn, 0 to 1.
    pub opacity: f64,
    /// Tiles asked for a minute, at most.
    pub per_minute: u32,
    /// How many frames ahead to load while playing (None: all).
    pub ahead: Option<usize>,
    /// The timeline's color over the time they cover.
    pub highlight: Option<Color>,
    /// Where to stop the clock when they arrive, if it's live.
    pub start: Option<f64>,
    /// A few words to show once.
    pub note: Option<String>,
    size: u32,
    opaque_is_empty: bool,
    keep_secs: Option<i64>,
}

/// One picture.
#[derive(Clone, Debug, PartialEq)]
pub struct Frame {
    /// When it's of, Unix seconds.
    pub time: f64,
    /// Its mark on the timeline.
    pub mark: Option<Color>,
    /// The status line while it shows; with a `time`, that and how old it is follow.
    pub status: Option<TextLine>,
    url: String,
    credit: String,
    min_zoom: u8,
    max_zoom: u8,
}

impl Frames {
    /// From a `frames` message.
    pub fn parse(v: &Value) -> Result<Frames> {
        let list = v["frames"].as_array().context("frames: no list")?;
        let zoom = |v: &Value| v.as_u64().map(|z| z.min(24) as u8);
        let whole = (zoom(&v["min_zoom"]).unwrap_or(0), zoom(&v["max_zoom"]).unwrap_or(18));
        let frames = list.iter().take(MOST).map(|f| {
            let url = f["url"].as_str().context("frames: one without a url")?.to_string();
            if !(url.starts_with("https://") || url.starts_with("http://")) || url.chars().any(char::is_control) {
                bail!("frames: a url that isn't http(s)");
            }
            Ok(Frame {
                time: f["time"].as_f64().filter(|t| t.is_finite()).context("frames: one without a time")?,
                mark: color(&f["mark"]),
                status: f["status"].is_object().then(|| TextLine::parse(&f["status"])),
                credit: text(if f["credit"].is_string() { &f["credit"] } else { &v["credit"] }, 200),
                min_zoom: zoom(&f["min_zoom"]).unwrap_or(whole.0),
                max_zoom: zoom(&f["max_zoom"]).unwrap_or(whole.1),
                url,
            })
        });
        Ok(Frames {
            frames: frames.collect::<Result<_>>()?,
            last_for: v["last_for"].as_f64().unwrap_or(600.0).max(0.0),
            opacity: v["opacity"].as_f64().unwrap_or(1.0).clamp(0.0, 1.0),
            per_minute: v["per_minute"].as_u64().unwrap_or(120).clamp(1, 600) as u32,
            ahead: v["ahead"].as_u64().map(|n| n as usize),
            highlight: color(&v["highlight"]),
            start: v["start"].as_f64(),
            note: v["note"].as_str().map(|_| text(&v["note"], 200)),
            size: if v["size"] == 512 { 512 } else { 256 },
            opaque_is_empty: v["opaque_is_empty"] == true,
            keep_secs: v["keep_secs"].as_i64().filter(|s| *s > 0),
        })
    }

    /// Each picture's time and tiles, as a map source.
    pub fn sources(&self) -> Result<Vec<(f64, Arc<RasterSource>)>> {
        let one = |f: &Frame| -> Result<(f64, Arc<RasterSource>)> {
            let mut s = RasterSource::new(&f.url, false, f.max_zoom)?;
            s.min_zoom = f.min_zoom;
            s.tile_px = self.size;
            // Clear where there's nothing: the map shows through.
            s.overlay = true;
            s.require_alpha = self.opaque_is_empty;
            s.cache = false;
            s.store = self.keep_secs.map(|secs| Arc::new(Kept { frame: f.url.clone(), secs }) as Arc<dyn crate::raster::TileStore>);
            s.name = "picture".into();
            s.attribution = f.credit.clone();
            Ok((f.time, Arc::new(s)))
        };
        self.frames.iter().map(one).collect()
    }

    /// The picture taken at `t`.
    pub fn at(&self, t: f64) -> Option<&Frame> {
        self.frames.iter().find(|f| f.time == t)
    }
}

/// The database of tiles kept, opened once: by picture, zoom, column and row, each until a
/// time.
fn db() -> Option<&'static Mutex<rusqlite::Connection>> {
    static DB: OnceLock<Option<Mutex<rusqlite::Connection>>> = OnceLock::new();
    DB.get_or_init(|| {
        let c = crate::tilecache::connect(&crate::source::cache_root().join("frames.sqlite")).ok()?;
        c.execute_batch(
            "CREATE TABLE IF NOT EXISTS tiles (frame TEXT, z INTEGER, x INTEGER, y INTEGER, data BLOB, until INTEGER,
                 PRIMARY KEY (frame, z, x, y)) WITHOUT ROWID;
             CREATE INDEX IF NOT EXISTS tiles_until ON tiles (until);",
        )
        .ok()?;
        Some(Mutex::new(c))
    })
    .as_ref()
}

fn unix_now() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() as i64)
}

/// Remove the tiles kept long enough, and give the space back.
pub fn prune() {
    if let Some(c) = db().and_then(|d| d.lock().ok()) {
        let _ = c.execute("DELETE FROM tiles WHERE until < ?1", [unix_now()]);
        let _ = c.execute_batch("PRAGMA incremental_vacuum;");
    }
}

/// One picture's tiles in the database, kept for `secs`.
struct Kept {
    frame: String,
    secs: i64,
}

impl crate::raster::TileStore for Kept {
    fn get(&self, z: u8, x: u32, y: u32) -> Option<Vec<u8>> {
        let c = db()?.lock().ok()?;
        c.query_row("SELECT data FROM tiles WHERE frame = ?1 AND z = ?2 AND x = ?3 AND y = ?4", rusqlite::params![self.frame, z, x, y], |r| r.get(0)).ok()
    }

    fn put(&self, z: u8, x: u32, y: u32, bytes: &[u8]) {
        if let Some(c) = db().and_then(|d| d.lock().ok()) {
            let _ = c
                .execute("INSERT OR REPLACE INTO tiles VALUES (?1, ?2, ?3, ?4, ?5, ?6)", rusqlite::params![self.frame, z, x, y, bytes, unix_now() + self.secs]);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn reads_frames() {
        let v = json!({"type": "frames", "last_for": 600, "opacity": 0.8, "size": 512, "max_zoom": 7, "per_minute": 60, "opaque_is_empty": true,
            "credit": "RainViewer", "highlight": "#22364d", "keep_secs": 10800, "frames": [
                {"time": 1200, "url": "https://t.example/b/{z}/{x}/{y}.png", "status": {"text": "☂ scan", "time": 1200}},
                {"time": 600, "url": "https://t.example/a/{z}/{x}/{y}.png", "max_zoom": 5, "credit": "other", "mark": "#5eead4"}]});
        let f = Frames::parse(&v).unwrap();
        assert_eq!((f.frames.len(), f.last_for, f.per_minute, f.highlight), (2, 600.0, 60, Some(Color::Rgb(0x22, 0x36, 0x4d))));
        assert_eq!(f.at(600.0).unwrap().mark, Some(Color::Rgb(0x5e, 0xea, 0xd4)));
        let s = f.sources().unwrap();
        assert_eq!((s[0].0, s[0].1.max_zoom, s[0].1.tile_px, s[0].1.attribution.as_str()), (1200.0, 7, 512, "RainViewer"));
        assert_eq!((s[1].1.max_zoom, s[1].1.attribution.as_str()), (5, "other"));
        assert!(s[0].1.overlay && s[0].1.require_alpha && s[0].1.store.is_some() && !s[0].1.cache);
        for bad in [
            json!({}),
            json!({"frames": [{"time": 1}]}),
            json!({"frames": [{"time": 1, "url": "file:///etc/passwd"}]}),
            json!({"frames": [{"url": "https://a/{z}/{x}/{y}"}]}),
        ] {
            assert!(Frames::parse(&bad).is_err(), "{bad}");
        }
        let no_place = Frames::parse(&json!({"frames": [{"time": 1, "url": "https://a/one.png"}]})).unwrap();
        assert!(no_place.sources().is_err(), "a url without {{z}}, {{x}} and {{y}}");
    }
}
