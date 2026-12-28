//! Things that move, from any plugin: aircraft, ships, weather balloons, satellites.
//!
//! A plugin says where each was (or will be) and when ([`Update`]); this keeps the recent
//! fixes of each as a [`SampledPosition`] and answers where all of them are at a moment, so a
//! viewer can draw them many times a second however rarely the plugin speaks: a little in the
//! past (`delay`) for a feed that reports in steps, so they glide between real fixes; at this
//! very moment for something worked out ahead, like an orbit.

use anyhow::{Context, Result};
use ratatui::style::Color;
use serde_json::{Map, Value as Json, json};
use std::collections::{BTreeMap, HashMap};

use crate::timeseries::{Sample, SampledPosition, Velocity};

/// How a plugin's things are followed over time.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Timing {
    /// They're drawn where they were this many seconds ago.
    pub delay: f64,
    /// Where each has been is drawn behind it, this many seconds back (0: not at all).
    pub trail: f64,
    /// Fixes are kept this long before the newest, seconds.
    pub keep: f64,
    /// Past its last fix a thing goes on at its speed for at most this long, seconds.
    pub ahead: f64,
}

impl Default for Timing {
    fn default() -> Self {
        Timing { delay: 0.0, trail: 0.0, keep: 120.0, ahead: 30.0 }
    }
}

/// What a plugin says of its things: those listed are added or brought up to date, the rest
/// stay as they are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Update {
    /// Forget everything said before.
    pub reset: bool,
    /// How they're followed from now on.
    pub timing: Option<Timing>,
    /// Those new or changed.
    pub things: Vec<Change>,
    /// The ids of those that have gone.
    pub gone: Vec<String>,
}

/// News of one thing.
#[derive(Clone, Debug, PartialEq)]
pub struct Change {
    /// Its id.
    pub id: String,
    /// New fixes.
    pub at: Vec<Sample>,
    /// Its speed and direction, to go on past its last fix (Some(None): it has none now).
    pub velocity: Option<Option<Velocity>>,
    /// Its properties, in place of the last ones.
    pub properties: Option<Map<String, Json>>,
}

/// The most things a plugin can have, and fixes one message can give of each.
const MOST: usize = 50_000;
const MOST_FIXES: usize = 5_000;

impl Update {
    /// From a plugin's `moving` message.
    pub fn parse(v: &mut Json) -> Result<Update> {
        let timing = v["timing"].is_object().then(|| {
            let (t, d) = (&v["timing"], Timing::default());
            let secs = |k: &str, or: f64, max: f64| t[k].as_f64().map_or(or, |x| x.clamp(0.0, max));
            const DAY: f64 = 86400.0;
            Timing {
                delay: secs("delay", d.delay, DAY),
                trail: secs("trail", d.trail, DAY),
                keep: secs("keep", d.keep, DAY),
                ahead: secs("ahead", d.ahead, DAY),
            }
        });
        let gone = v["gone"].as_array().into_iter().flatten().filter_map(|x| x.as_str().map(str::to_string)).collect();
        let mut things = Vec::new();
        if let Json::Array(list) = v["things"].take() {
            for mut t in list.into_iter().take(MOST) {
                let id = crate::plugin::text(&t["id"], 200);
                anyhow::ensure!(!id.is_empty(), "moving: a thing without an id");
                let at = t["at"]
                    .as_array()
                    .into_iter()
                    .flatten()
                    .take(MOST_FIXES)
                    .map(|s| {
                        let n = |i: usize| s[i].as_f64().filter(|x| x.is_finite());
                        let (t, lon, lat) =
                            (n(0).context("a fix without a time")?, n(1).context("a fix without a longitude")?, n(2).context("a fix without a latitude")?);
                        Ok(Sample { t, lon, lat, alt: n(3) })
                    })
                    .collect::<Result<Vec<Sample>>>()
                    .context("moving")?;
                // As of the last of the fixes: new ones without any mean it has none.
                let velocity =
                    (!at.is_empty() || t.get("speed").is_some()).then(|| Some(Velocity { speed: t["speed"].as_f64()?, bearing: t["bearing"].as_f64()? }));
                let properties = match t["properties"].take() {
                    Json::Object(o) => Some(o),
                    _ => None,
                };
                things.push(Change { id, at, velocity, properties });
            }
        }
        Ok(Update { reset: v["reset"] == true, timing, things, gone })
    }
}

/// One thing: what it is and where it has been.
struct Thing {
    id: String,
    path: SampledPosition,
    properties: Map<String, Json>,
    /// From the properties, read once: they're wanted for every dot of every frame.
    color: (u8, u8, u8),
    trail: Option<(u8, u8, u8)>,
}

fn rgb(v: Option<&Json>) -> Option<(u8, u8, u8)> {
    match crate::plugin::color(v?) {
        Some(Color::Rgb(r, g, b)) => Some((r, g, b)),
        _ => None,
    }
}

impl Thing {
    fn word(&self, key: &str) -> &str {
        self.properties.get(key).and_then(Json::as_str).unwrap_or("")
    }

    /// What it's called: its `name`, else its `label`.
    fn name(&self) -> &str {
        [self.word("name"), self.word("label")].into_iter().find(|s| !s.is_empty()).unwrap_or("")
    }

    fn describe(&mut self, properties: Map<String, Json>) {
        self.color = rgb(properties.get("color")).unwrap_or((0x7f, 0xb2, 0xff));
        self.trail = rgb(properties.get("trail"));
        self.properties = properties;
    }
}

/// A plugin's things and where they are.
#[derive(Default)]
pub struct Moving {
    /// By when each was first told of: that's the order they're drawn in, and among names
    /// that would overlap the earlier wins.
    things: BTreeMap<u64, Thing>,
    /// Each one's place in `things`.
    at: HashMap<String, u64>,
    next: u64,
    timing: Timing,
}

/// One found by name: how well it matches, its id, its name and a few words on it.
pub type Found = (i32, String, String, String);

impl Moving {
    /// Take what the plugin said.
    pub fn apply(&mut self, u: Update) {
        if u.reset {
            self.things.clear();
            self.at.clear();
        }
        if let Some(t) = u.timing {
            self.timing = t;
        }
        for id in &u.gone {
            if let Some(n) = self.at.remove(id) {
                self.things.remove(&n);
            }
        }
        for c in u.things {
            if self.things.len() >= MOST && !self.at.contains_key(&c.id) {
                continue;
            }
            let timing = self.timing;
            let n = *self.at.entry(c.id.clone()).or_insert_with(|| {
                self.next += 1;
                self.next
            });
            let t = self.things.entry(n).or_insert_with(|| Thing {
                id: c.id,
                path: SampledPosition::new(timing.keep, timing.ahead),
                properties: Map::new(),
                color: (0x7f, 0xb2, 0xff),
                trail: None,
            });
            for s in c.at {
                t.path.push(s);
            }
            if let Some(v) = c.velocity {
                t.path.set_velocity(v);
            }
            if let Some(p) = c.properties {
                t.describe(p);
            }
        }
    }

    fn get(&self, id: &str) -> Option<&Thing> {
        self.things.get(self.at.get(id)?)
    }

    /// How they're followed over time.
    pub fn timing(&self) -> Timing {
        self.timing
    }

    /// How many there are, of those that are somewhere: one without a fix is only known of
    /// (see [`Moving::find`]).
    pub fn len(&self) -> usize {
        self.things.values().filter(|t| t.path.last().is_some()).count()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.things.values().all(|t| t.path.last().is_none())
    }

    /// Where `id` is drawn at `now`, if there is one.
    pub fn at(&self, id: &str, now: f64) -> Option<Sample> {
        self.get(id)?.path.at(now - self.timing.delay)
    }

    /// The symbol and the name of `id`, to mark the one selected.
    pub fn mark(&self, id: &str) -> Option<(&str, &str)> {
        let t = self.get(id)?;
        Some((Some(t.word("glyph")).filter(|g| !g.is_empty()).unwrap_or("•"), t.name()))
    }

    /// `id` as a GeoJSON feature.
    pub fn feature(&self, id: &str, now: f64) -> Option<Json> {
        let t = self.get(id)?;
        Some(feature(t, t.path.at(now - self.timing.delay)?))
    }

    /// Everything where it's drawn at `now`, as GeoJSON points with the properties the plugin
    /// gave, and `alt`, the height at that moment, for those with one.
    pub fn points(&self, now: f64) -> Json {
        let t = now - self.timing.delay;
        let features: Vec<Json> = self.things.values().filter_map(|x| Some(feature(x, x.path.at(t)?))).collect();
        json!({"type": "FeatureCollection", "features": features})
    }

    /// Where each with a `trail` color has been, as GeoJSON lines in that `color`.
    pub fn trails(&self, now: f64) -> Json {
        let t = now - self.timing.delay;
        let features: Vec<Json> = self
            .things
            .values()
            .filter_map(|x| {
                let (r, g, b) = x.trail?;
                let pts = x.path.trail(t, self.timing.trail);
                (self.timing.trail > 0.0 && pts.len() >= 2).then(|| {
                    json!({
                        "type": "Feature",
                        "geometry": {"type": "LineString", "coordinates": pts.iter().map(|&(x, y)| [x, y]).collect::<Vec<_>>()},
                        "properties": {"color": format!("#{r:02x}{g:02x}{b:02x}")},
                    })
                })
            })
            .collect();
        json!({"type": "FeatureCollection", "features": features})
    }

    /// The paths behind those with a `trail` color, for [`crate::timeseries::render_trails`]
    /// at `now - delay`; none when there's nothing to draw.
    pub fn trail_paths(&self, now: f64) -> Vec<(&SampledPosition, (u8, u8, u8))> {
        let t = now - self.timing.delay;
        let drawn = |p: &SampledPosition| self.timing.trail > 0.0 && p.trail_samples(t, self.timing.trail).len() >= 2;
        self.things.values().filter_map(|x| Some((&x.path, x.trail?))).filter(|(p, _)| drawn(p)).collect()
    }

    /// The one drawn nearest the braille dot `dot` of the map `vp`, within `within` dots.
    pub fn nearest(&self, now: f64, vp: &crate::Viewport, dot: (f64, f64), within: f64) -> Option<(f64, String)> {
        let t = now - self.timing.delay;
        self.things
            .values()
            .filter_map(|thing| {
                let p = thing.path.at(t)?;
                let (x, y) = vp.dot_ll(p.lon, p.lat);
                // Cells are about twice as tall as wide, and so are 2 x 4 dots: weigh rows half.
                let d = ((x - dot.0).powi(2) + ((y - dot.1) / 2.0).powi(2)).sqrt();
                (d <= within).then_some((d, &thing.id))
            })
            .min_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(b.1)))
            .map(|(d, id)| (d, id.clone()))
    }

    /// Their ids by distance from (`lon`, `lat`), nearest first.
    pub fn by_distance(&self, now: f64, lon: f64, lat: f64) -> Vec<String> {
        let t = now - self.timing.delay;
        let from = unit(lon, lat);
        // The nearer, the greater the cosine of the angle between.
        let near = |p: Sample| dot(from, unit(p.lon, p.lat));
        let mut v: Vec<(f64, &String)> = self.things.values().filter_map(|x| Some((near(x.path.at(t)?), &x.id))).collect();
        v.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.cmp(b.1)));
        v.into_iter().map(|(_, id)| id.clone()).collect()
    }

    /// Those matching `query` as typed in the finder: by name, id and `words`. One that isn't
    /// anywhere (its plugin hides it just now) is found too: the plugin is told when it's
    /// picked, and can bring it back.
    pub fn find(&self, query: &str) -> Vec<Found> {
        self.things
            .values()
            .filter_map(|t| {
                let id = &t.id;
                let by_name = crate::fuzzy::score(query, &format!("{} {id}", t.name()));
                // Other words for it count a little less than its name.
                let words = t.properties.get("words").map_or(&[][..], |w| w.as_array().map_or(std::slice::from_ref(w), Vec::as_slice));
                let by_word = words.iter().filter_map(|w| crate::fuzzy::score(query, w.as_str().filter(|w| !w.is_empty())?)).max().map(|s| s - 8);
                Some((by_name.max(by_word)?, id.clone(), t.name().to_string(), t.word("detail").to_string()))
            })
            .collect()
    }

    /// Everything at `now` as dots in an RGBA image (not premultiplied), `w` x `h` pixels, for
    /// a map drawn by `vp` in cells of `cell_px` pixels (the image may be smaller than the
    /// cells and scaled up by the terminal): placed to the pixel, so they move smoothly where
    /// a cell-sized glyph would hop. Each in its `color`, `dot` times the usual size. With
    /// `labels`, their `label`s beside them, lower `rank` first, any that would overlap one
    /// already placed left out. The `selected` one gets a ring and its name, before any other.
    #[allow(clippy::too_many_arguments)]
    pub fn render_dots(&self, now: f64, vp: &crate::Viewport, w: u32, h: u32, cell_px: (f64, f64), labels: bool, selected: Option<&str>) -> Vec<u8> {
        use tiny_skia::{FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};
        let Some(mut pm) = Pixmap::new(w.max(1), h.max(1)) else { return Vec::new() };
        let t = now - self.timing.delay;
        let (sx, sy) = (cell_px.0 / 2.0, cell_px.1 / 4.0);
        let size = (cell_px.0 / 4.0).max(1.0) as f32;
        let mut named: Vec<(f64, f32, f32, f32, &str)> = Vec::new();
        let mut chosen: Option<(f32, f32, f32, &str)> = None;
        for x in self.things.values() {
            let Some(p) = x.path.at(t) else { continue };
            let (px, py) = vp.dot_ll(p.lon, p.lat);
            let (px, py) = ((px * sx) as f32, (py * sy) as f32);
            if px < -8.0 || py < -8.0 || px > w as f32 + 8.0 || py > h as f32 + 8.0 {
                continue;
            }
            let n = |k: &str, or: f64| x.properties.get(k).and_then(Json::as_f64).unwrap_or(or);
            let r = size * n("dot", 1.0).clamp(0.2, 4.0) as f32;
            let Some(dot) = PathBuilder::from_circle(px, py, r.max(0.8)) else { continue };
            let mut paint = Paint::default();
            paint.set_color_rgba8(x.color.0, x.color.1, x.color.2, 235);
            paint.anti_alias = true;
            pm.fill_path(&dot, &paint, FillRule::Winding, Transform::identity(), None);
            if Some(x.id.as_str()) == selected {
                chosen = Some((px, py, r, x.name()));
            } else if labels && !x.word("label").is_empty() {
                named.push((n("rank", 0.0), px, py, r, x.word("label")));
            }
        }
        // The selected one: a ring round its dot (in the highlight blue).
        if let Some((x, y, r, _)) = chosen
            && let Some(ring) = PathBuilder::from_circle(x, y, r + (cell_px.0 as f32 * 0.35).max(2.0))
        {
            let mut paint = Paint::default();
            paint.set_color_rgba8(127, 178, 255, 255);
            paint.anti_alias = true;
            let stroke = Stroke { width: (cell_px.0 as f32 / 6.0).max(1.2), ..Stroke::default() };
            pm.stroke_path(&ring, &paint, &stroke, Transform::identity(), None);
        }
        if labels || chosen.is_some() {
            // The lower rank first, then the earlier.
            named.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut glyphs = crate::imagetext::Glyphs::new((cell_px.1 * 0.62) as f32);
            let mut placed: Vec<crate::imagetext::Rect> = Vec::new();
            // The selected one's name first, in the highlight blue; then the others around it.
            if let Some((x, y, r, name)) = chosen {
                let at = (x + r + cell_px.0 as f32 * 0.6, y);
                glyphs.draw(&mut pm, name, at.0, at.1, (127, 178, 255));
                placed.push(glyphs.bounds(name, at.0, at.1));
            }
            for (_, x, y, r, name) in named {
                let at = (x + r + cell_px.0 as f32 * 0.4, y);
                let b = glyphs.bounds(name, at.0, at.1);
                if b.0 > w as f32 || placed.iter().any(|p| crate::imagetext::overlaps(*p, b)) {
                    continue;
                }
                glyphs.draw(&mut pm, name, at.0, at.1, (0xc9, 0xd1, 0xd9));
                placed.push(b);
            }
        }
        crate::timeseries::to_rgba(pm)
    }

    /// Whether any has a `label` (so its dots need an image sharp enough for text).
    pub fn labeled(&self) -> bool {
        self.things.values().any(|x| !x.word("label").is_empty())
    }
}

fn feature(t: &Thing, at: Sample) -> Json {
    let mut p = t.properties.clone();
    if let Some(alt) = at.alt {
        p.insert("alt".into(), json!(alt));
    }
    json!({"type": "Feature", "id": t.id, "geometry": {"type": "Point", "coordinates": [at.lon, at.lat]}, "properties": p})
}

fn unit(lon: f64, lat: f64) -> [f64; 3] {
    let ((sin, cos), (y, x)) = (lat.to_radians().sin_cos(), lon.to_radians().sin_cos());
    [cos * x, cos * y, sin]
}

fn dot(a: [f64; 3], b: [f64; 3]) -> f64 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

/// How things are drawn where the plugin doesn't say: their `glyph` in their `color`, their
/// `label` beside it.
pub fn layer(id: &str, source: &str) -> crate::StyleLayer {
    crate::StyleLayer::symbol(id, source)
        .glyph(json!(["get", "glyph"]))
        .text(json!(["get", "label"]))
        .color("#c9d1d9")
        .paint("icon-color", json!(["get", "color"]))
}

/// The trails, where the terminal shows no images: thin dimmed lines.
pub fn trail_layer(id: &str, source: &str) -> crate::StyleLayer {
    crate::StyleLayer::line(id, source).color(json!(["get", "color"])).opacity(0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(text: &str) -> Update {
        Update::parse(&mut serde_json::from_str(text).unwrap()).unwrap()
    }

    fn two() -> Moving {
        let mut m = Moving::default();
        m.apply(said(
            r##"{"timing": {"delay": 10, "trail": 60}, "things": [
                {"id": "a", "at": [[0, 0, 0, 100], [10, 1, 0, 200]], "speed": 100, "bearing": 90, "properties": {"label": "AAL1", "glyph": "→", "trail": "#ff0000", "detail": "a jet", "words": ["boeing", "jet"]}},
                {"id": "b", "at": [[0, 40, 40]], "properties": {"name": "B two", "color": "#00ff00"}}]}"##,
        ));
        m
    }

    #[test]
    fn things_glide_between_their_fixes_a_little_in_the_past() {
        let m = two();
        let at = m.at("a", 15.0).unwrap();
        assert!((at.lon - 0.5).abs() < 1e-9, "10 s behind: halfway");
        assert_eq!((at.lat, at.alt), (0.0, Some(150.0)));
        let f = m.feature("a", 15.0).unwrap();
        assert_eq!((&f["properties"]["alt"], &f["properties"]["label"]), (&json!(150.0), &json!("AAL1")));
        assert_eq!(m.points(15.0)["features"].as_array().unwrap().len(), 2);
        // Past the last fix it goes on at its speed.
        assert!(m.at("a", 30.0).unwrap().lon > 1.0);
        assert_eq!(m.at("b", 1000.0).unwrap().lon, 40.0, "no speed: it stays");
    }

    #[test]
    fn an_update_adds_to_what_is_there() {
        let mut m = two();
        m.apply(said(r#"{"things": [{"id": "a", "at": [[20, 2, 0]]}], "gone": ["b"]}"#));
        assert_eq!(m.len(), 1);
        assert!((m.at("a", 25.0).unwrap().lon - 1.5).abs() < 1e-9);
        assert_eq!(m.mark("a"), Some(("→", "AAL1")), "its properties stay as they were");
        assert_eq!(m.timing().delay, 10.0, "and the timing");
        m.apply(said(r#"{"things": [{"id": "a", "speed": null}]}"#));
        assert_eq!(m.at("a", 60.0).unwrap().lon, 2.0, "it has stopped");
        m.apply(said(r#"{"reset": true}"#));
        assert!(m.is_empty());
    }

    #[test]
    fn only_those_with_a_trail_color_leave_one() {
        let m = two();
        let t = m.trails(20.0);
        assert_eq!(t["features"].as_array().unwrap().len(), 1);
        assert_eq!(t["features"][0]["geometry"]["coordinates"], json!([[0.0, 0.0], [1.0, 0.0]]));
        assert_eq!(m.trail_paths(20.0)[0].1, (0xff, 0, 0));
    }

    #[test]
    fn found_by_name_words_and_place() {
        let m = two();
        assert_eq!(m.find("aal")[0].1, "a");
        assert_eq!(m.find("boeing")[0].3, "a jet");
        assert!(m.find("zzz").is_empty());
        assert_eq!(m.by_distance(15.0, 39.0, 39.0), ["b", "a"]);
        let vp = crate::Viewport::new(&crate::Camera::new(0.0, 0.0, 3.0), ratatui::layout::Rect::new(0, 0, 40, 10));
        let spot = vp.dot_ll(0.5, 0.0);
        assert_eq!(m.nearest(15.0, &vp, spot, 6.0).unwrap().1, "a");
    }

    #[test]
    fn dots_are_drawn_where_things_are() {
        let m = two();
        let vp = crate::Viewport::new(&crate::Camera::new(40.0, 40.0, 3.0), ratatui::layout::Rect::new(0, 0, 40, 10));
        let rgba = m.render_dots(15.0, &vp, 320, 160, (8.0, 16.0), false, None);
        let green = rgba.chunks(4).filter(|p| p[1] > 200 && p[0] < 50).count();
        assert!(green > 4, "{green}");
        let ringed = m.render_dots(15.0, &vp, 320, 160, (8.0, 16.0), true, Some("b"));
        assert!(ringed.chunks(4).filter(|p| p[2] > 200).count() > 20, "its ring and name");
    }

    #[test]
    fn one_without_a_fix_is_only_found() {
        let mut m = two();
        m.apply(said(r#"{"things": [{"id": "c", "properties": {"name": "Hidden one"}}]}"#));
        assert_eq!((m.len(), m.at("c", 15.0), m.points(15.0)["features"].as_array().unwrap().len()), (2, None, 2));
        assert_eq!(m.find("hidden")[0].1, "c");
    }

    #[test]
    fn nonsense_is_refused() {
        for bad in [r#"{"things": [{"at": []}]}"#, r#"{"things": [{"id": "a", "at": [[1, 2]]}]}"#] {
            assert!(Update::parse(&mut serde_json::from_str(bad).unwrap()).is_err(), "{bad}");
        }
    }
}
