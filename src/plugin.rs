//! The host's side of the data plugin protocol: what mapterm and a running plugin
//! (`mapterm-NAME serve`) say to each other, a JSON message a line, and turning what a
//! plugin describes into map layers and legends.
//!
//! mapterm writes [`ToPlugin`] to the plugin's stdin (and closes it to stop); the plugin
//! writes [`FromPlugin`] to its stdout. Each ignores message types it doesn't know. The
//! plugin's side, and the protocol's documentation, are in the mapterm-plugins repository.

use anyhow::{Context, Result};
use ratatui::style::Color;
use serde_json::{Value as Json, json};

use crate::StyleLayer;
use crate::legend::Legend;

/// What mapterm tells a plugin.
#[derive(Clone, Debug, PartialEq)]
pub enum ToPlugin {
    /// The area on screen: west, south, east, north, and the zoom.
    View((f64, f64, f64, f64), f64),
    /// The feature clicked (its id), or None once it's let go; and how many characters wide
    /// its panel is.
    Select(Option<String>, usize),
    /// A spot clicked where there was no feature: an id for the panel about it, longitude,
    /// latitude, and the panel's width.
    Click(String, f64, f64, usize),
    /// Another of its layers to show from now on.
    Layer(String),
    /// Where you are (longitude, latitude), to a plugin that asks for it.
    You(f64, f64),
    /// One of the choices it offered in the finder, picked.
    Choose(String),
    /// A key pressed that the panel shown takes: the panel's id, and the key (see [`Panel::keys`]).
    Key(String, String),
}

impl ToPlugin {
    /// The message as a line of JSON, newline included.
    pub fn line(&self) -> String {
        let v = match self {
            ToPlugin::View((w, s, e, n), z) => json!({"type": "view", "west": w, "south": s, "east": e, "north": n, "zoom": z}),
            ToPlugin::Select(id, width) => json!({"type": "select", "id": id, "width": width}),
            ToPlugin::Click(id, lon, lat, width) => json!({"type": "click", "id": id, "lon": lon, "lat": lat, "width": width}),
            ToPlugin::Layer(layer) => json!({"type": "layer", "layer": layer}),
            ToPlugin::You(lon, lat) => json!({"type": "you", "lon": lon, "lat": lat}),
            ToPlugin::Choose(id) => json!({"type": "choose", "id": id}),
            ToPlugin::Key(id, key) => json!({"type": "key", "id": id, "key": key}),
        };
        format!("{v}\n")
    }
}

/// What a plugin tells mapterm.
#[derive(Clone, Debug, PartialEq)]
pub enum FromPlugin {
    /// The whole layer (a FeatureCollection), in place of the last.
    Data(Json),
    /// Things that move: where they were or will be, and when.
    Moving(crate::moving::Update),
    /// What the finder offers besides the things themselves, in place of the last.
    Choices(Vec<Choice>),
    /// Who to credit, in place of its attribution.
    Credit(String),
    /// Vector tiles to draw from.
    Tiles(Tiles),
    /// A place to take the map to (longitude, latitude, and a zoom to be at least at), about
    /// what's selected.
    Fly(f64, f64, f64),
    /// What its colors and symbols mean, in place of the last ones.
    Legends(Vec<Legend>),
    /// Pictures at different times, in place of the last ones.
    Frames(crate::frames::Frames),
    /// A few words for the status line.
    Status(TextLine),
    /// About the feature selected.
    Panel(Panel),
    /// Something failed; the data before still stands.
    Error(String),
}

/// Something to pick in the finder: a way to show fewer of a plugin's things (a country's
/// satellites).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Choice {
    /// What the plugin is told when it's picked.
    pub id: String,
    /// What it's called.
    pub name: String,
    /// A few words beside it.
    pub detail: String,
    /// What it's found by, each on its own; its name, if there are none.
    pub words: Vec<String>,
    /// Added to its score, to put it above or below other matches.
    pub boost: i32,
    /// Listed before anything's typed.
    pub first: bool,
}

/// What the side panel shows for a feature.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Panel {
    /// The feature's id.
    pub id: String,
    /// The panel's title.
    pub title: String,
    /// Its lines, top to bottom.
    pub lines: Vec<TextLine>,
    /// A picture above them: a JPEG or PNG file (empty: one that's coming).
    pub image: Option<String>,
    /// Room for the picture: most of the map's width.
    pub wide: bool,
    /// The keys the plugin is told of while the panel is up, each with what it does for the
    /// panel's last line (empty: not listed). `esc` goes to it once, to go back a step; the
    /// next closes the panel whatever the plugin does.
    pub keys: Vec<(String, String)>,
}

/// Vector tiles a plugin draws from (where there are street-level photos).
#[derive(Clone, PartialEq)]
pub struct Tiles {
    /// With `{z}`, `{x}` and `{y}`. It may hold the user's key: never in a message.
    pub url: String,
    /// The deepest there are.
    pub max_zoom: u8,
    /// How to draw them: MapLibre style layers, with their `source-layer`.
    pub style: Vec<Json>,
    /// Lines to draw smooth, where the terminal shows images.
    pub smooth: Option<Smooth>,
}

impl std::fmt::Debug for Tiles {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Tiles").field("max_zoom", &self.max_zoom).finish_non_exhaustive()
    }
}

/// Lines of vector tiles drawn as smooth images.
#[derive(Clone, Debug, PartialEq)]
pub struct Smooth {
    /// The tiles' layer that has them.
    pub layer: String,
    /// Their color.
    pub color: (u8, u8, u8),
    /// From this zoom.
    pub min_zoom: u8,
    /// To this one, where `style`'s own lines take over.
    pub until: f64,
}

/// A line of text from a plugin; an empty one is a gap.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TextLine {
    /// A dim name in a column before the text.
    pub key: Option<String>,
    /// The text.
    pub text: String,
    /// A time (Unix seconds), to write in the viewer's time zone.
    pub time: Option<f64>,
    /// With `time`: until when.
    pub until: Option<f64>,
    /// Its color.
    pub color: Option<Color>,
    /// Bold.
    pub bold: bool,
    /// Dim.
    pub dim: bool,
    /// Clicked, the map flies there (longitude, latitude).
    pub go: Option<(f64, f64)>,
    /// More on the same line, each with its own look.
    pub more: Vec<TextLine>,
}

/// Text from another program: no control characters (they'd reach the terminal), and no
/// longer than `max`.
pub(crate) fn text(v: &Json, max: usize) -> String {
    v.as_str().map(|s| s.chars().filter(|c| !c.is_control()).take(max).collect()).unwrap_or_default()
}

pub(crate) fn color(v: &Json) -> Option<Color> {
    let s = v.as_str()?.strip_prefix('#').filter(|s| s.len() == 6 && s.is_ascii())?;
    let n = u32::from_str_radix(s, 16).ok()?;
    Some(Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

impl TextLine {
    /// A piece of a line: just text and its look.
    fn piece(v: &Json) -> TextLine {
        TextLine { text: text(&v["text"], 2000), color: color(&v["color"]), bold: v["bold"] == true, dim: v["dim"] == true, ..TextLine::default() }
    }

    pub(crate) fn parse(v: &Json) -> TextLine {
        TextLine {
            // One deep: a piece has no pieces.
            more: v["more"].as_array().into_iter().flatten().take(20).map(TextLine::piece).collect(),
            key: v["key"].as_str().map(|_| text(&v["key"], 40)),
            text: text(&v["text"], 2000),
            time: v["time"].as_f64(),
            until: v["until"].as_f64(),
            color: color(&v["color"]),
            bold: v["bold"] == true,
            dim: v["dim"] == true,
            go: v["go"][0].as_f64().zip(v["go"][1].as_f64()).filter(|(lon, lat)| lon.abs() <= 180.0 && lat.abs() <= 90.0),
        }
    }
}

/// `text` with each `{clock:UNIX}` in it (a time, Unix seconds) written as `hhmm` writes it: a
/// plugin doesn't know the viewer's time zone.
pub fn clocks(text: &str, hhmm: impl Fn(f64) -> String) -> std::borrow::Cow<'_, str> {
    const OPEN: &str = "{clock:";
    if !text.contains(OPEN) {
        return text.into();
    }
    let mut out = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once(OPEN) {
        out.push_str(before);
        match after.split_once('}').and_then(|(t, tail)| Some((t.parse::<f64>().ok().filter(|t| t.is_finite())?, tail))) {
            Some((t, tail)) => {
                out.push_str(&hhmm(t));
                rest = tail;
            }
            None => {
                out.push_str(OPEN);
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out.into()
}

impl FromPlugin {
    /// A line from a plugin. None: a message type this version doesn't know.
    pub fn parse(line: &str) -> Result<Option<FromPlugin>> {
        let mut v: Json = serde_json::from_str(line).context("not JSON")?;
        let list = |v: &Json| v.as_array().cloned().unwrap_or_default();
        Ok(Some(match v["type"].as_str().context("a message without a type")? {
            "data" => {
                let fc = v["features"].take();
                fc["features"].as_array().context("data: not a FeatureCollection")?;
                FromPlugin::Data(fc)
            }
            "legends" => FromPlugin::Legends(
                list(&v["legends"])
                    .iter()
                    .take(8)
                    .map(|l| {
                        list(&l["entries"]).iter().take(40).fold(Legend::new(text(&l["title"], 60)), |l, e| {
                            let count = e["count"].as_u64().map(|n| n as usize);
                            l.entry(text(&e["glyph"], 8), color(&e["color"]).unwrap_or(Color::Gray), text(&e["label"], 60), count)
                        })
                    })
                    .collect(),
            ),
            "moving" => FromPlugin::Moving(crate::moving::Update::parse(&mut v)?),
            "choices" => FromPlugin::Choices(
                list(&v["choices"])
                    .iter()
                    .take(1000)
                    .map(|c| Choice {
                        id: text(&c["id"], 200),
                        name: text(&c["name"], 100),
                        detail: text(&c["detail"], 100),
                        words: list(&c["words"]).iter().take(20).map(|w| text(w, 300)).collect(),
                        boost: c["boost"].as_i64().unwrap_or(0).clamp(-1000, 100_000) as i32,
                        first: c["first"] == true,
                    })
                    .collect(),
            ),
            "credit" => FromPlugin::Credit(text(&v["text"], 200)),
            "frames" => FromPlugin::Frames(crate::frames::Frames::parse(&v)?),
            "status" => FromPlugin::Status(TextLine::parse(&v)),
            "panel" => FromPlugin::Panel(Panel {
                id: text(&v["id"], 200),
                title: text(&v["title"], 60),
                lines: list(&v["lines"]).iter().take(500).map(TextLine::parse).collect(),
                image: v["image"].as_str().map(str::to_string),
                wide: v["wide"] == true,
                keys: list(&v["keys"]).iter().take(20).map(|k| (text(&k["key"], 20), text(&k["does"], 30))).filter(|k| !k.0.is_empty()).collect(),
            }),
            "tiles" => {
                let url = v["url"].as_str().filter(|u| u.starts_with("https://") || u.starts_with("http://")).context("tiles: no url")?;
                let s = &v["smooth"];
                FromPlugin::Tiles(Tiles {
                    url: url.to_string(),
                    max_zoom: v["max_zoom"].as_u64().unwrap_or(14).min(22) as u8,
                    style: list(&v["style"]),
                    smooth: s["layer"].as_str().zip(color(&s["color"])).and_then(|(layer, c)| {
                        let Color::Rgb(r, g, b) = c else { return None };
                        let (min_zoom, until) = (s["min_zoom"].as_u64().unwrap_or(0).min(22) as u8, s["until"].as_f64().unwrap_or(24.0));
                        Some(Smooth { layer: layer.to_string(), color: (r, g, b), min_zoom, until })
                    }),
                })
            }
            "fly" => {
                let n = |k: &str, max: f64| v[k].as_f64().filter(|x| x.abs() <= max).with_context(|| format!("fly: no {k}"));
                FromPlugin::Fly(n("lon", 180.0)?, n("lat", 90.0)?, v["zoom"].as_f64().unwrap_or(0.0).clamp(0.0, 22.0))
            }
            "error" => FromPlugin::Error(text(&v["message"], 500)),
            _ => return Ok(None),
        }))
    }
}

/// Whether `name` can name a plugin: letters, digits, dashes and underscores.
pub fn valid_name(name: &str) -> bool {
    !name.is_empty() && name.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// The plugins installed: the names of the programs called `mapterm-NAME` in the folders of
/// `path` (a PATH), sorted. Only looks; nothing is run.
pub fn installed(path: &std::ffi::OsStr) -> Vec<String> {
    let runs = |p: &std::path::Path| {
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::metadata(p).is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        }
        #[cfg(not(unix))]
        p.is_file()
    };
    let mut names: Vec<String> = std::env::split_paths(path)
        .filter(|d| d.is_absolute())
        .filter_map(|d| std::fs::read_dir(d).ok())
        .flat_map(|d| d.flatten())
        .filter_map(|e| {
            let file = e.file_name().into_string().ok()?;
            let name = file.strip_suffix(std::env::consts::EXE_SUFFIX)?.strip_prefix("mapterm-")?;
            (valid_name(name) && runs(&e.path())).then(|| name.to_string())
        })
        .collect();
    names.sort();
    names.dedup();
    names
}

/// How a plugin's shaded areas (`areas` in its `--describe`) are drawn as images: each
/// feature in its own `color`, `fill-opacity` and `stroke-opacity`, in the order they come;
/// lines (roads) `line-width` pixels wide.
pub fn area_shapes(features: &[Json]) -> Vec<crate::areas::Shape> {
    let alpha = |v: &Json, default: f64| (v.as_f64().unwrap_or(default).clamp(0.0, 1.0) * 255.0).round() as u8;
    features
        .iter()
        .map(|f| {
            let p = &f["properties"];
            let rgb = match color(&p["color"]) {
                Some(Color::Rgb(r, g, b)) => (r, g, b),
                _ => (0x9a, 0xa5, 0xb1),
            };
            let selected = p["selected"] == true;
            let mut s = if matches!(f["geometry"]["type"].as_str(), Some("LineString" | "MultiLineString")) {
                crate::areas::Shape::lines(rgb, p["line-width"].as_f64().unwrap_or(2.5).clamp(1.0, 12.0) as f32, selected)
            } else {
                let mut s = crate::areas::Shape::new(rgb, selected);
                (s.fill, s.line) = (alpha(&p["fill-opacity"], 0.2), alpha(&p["stroke-opacity"], 0.9));
                s
            };
            s.add(&f["geometry"]);
            s
        })
        .collect()
}

/// Whether a feature is in force at `t` (Unix seconds): between its `from` and `to`, where it
/// has them.
pub fn in_force(f: &Json, t: f64) -> bool {
    let p = &f["properties"];
    p["from"].as_f64().is_none_or(|from| t >= from) && p["to"].as_f64().is_none_or(|to| t < to)
}

/// The map layers that draw a plugin's [`Tiles`] from source `source`; where `smooth` ones are
/// images, its own lines for them only from where those end.
pub fn tile_layers(source: &str, t: &Tiles, images: bool) -> Result<Vec<StyleLayer>> {
    t.style
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let mut l = l.clone();
            let o = l.as_object_mut().context("a style layer isn't an object")?;
            o.insert("id".into(), json!(format!("{source}-{i}")));
            o.insert("source".into(), json!(source));
            if let Some(s) = t.smooth.as_ref().filter(|s| images && o.get("source-layer").is_some_and(|x| *x == s.layer)) {
                o.insert("minzoom".into(), json!(s.until));
            }
            Ok(StyleLayer::from_json(&l)?.0)
        })
        .collect()
}

/// The map layers a plugin's `style` asks for (MapLibre style layers), drawing source
/// `source`: ids prefixed with it, so plugins can't clash with the map or each other. With
/// what couldn't be used, for the log.
pub fn style_layers(source: &str, style: &[Json]) -> Result<(Vec<StyleLayer>, Vec<String>)> {
    let mut layers = Vec::new();
    let mut warnings = Vec::new();
    for (i, l) in style.iter().enumerate() {
        let mut l = l.clone();
        let own = l["id"].as_str().map_or_else(|| i.to_string(), str::to_string);
        let o = l.as_object_mut().context("a style layer isn't an object")?;
        o.insert("id".into(), json!(format!("{source}-style-{own}")));
        let moving = o.get("source").is_some_and(|s| s == "moving");
        o.insert("source".into(), json!(if moving { format!("{source}-moving") } else { source.to_string() }));
        o.remove("source-layer");
        let (layer, w) = StyleLayer::from_json(&l)?;
        layers.push(layer);
        warnings.extend(w);
    }
    Ok((layers, warnings))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_panel_can_have_a_picture_and_keys() {
        let said = FromPlugin::parse(
            r#"{"type": "panel", "id": "a", "title": "t", "image": "/x.jpg", "wide": true, "keys": [{"key": "tab", "does": "next"}, {"key": "w"}, {}]}"#,
        );
        let Ok(Some(FromPlugin::Panel(p))) = said else { panic!("{said:?}") };
        assert_eq!((p.image.as_deref(), p.wide), (Some("/x.jpg"), true));
        assert_eq!(p.keys, [("tab".to_string(), "next".to_string()), ("w".to_string(), String::new())]);
        assert_eq!(ToPlugin::Key("a".into(), "tab".into()).line(), "{\"id\":\"a\",\"key\":\"tab\",\"type\":\"key\"}\n");
    }

    #[test]
    fn tiles_keep_their_key_and_give_way_to_smooth_lines() {
        let said = r##"{"type": "tiles", "url": "https://t.example/{z}/{x}/{y}?key=s3cret", "max_zoom": 14,
            "smooth": {"layer": "ways", "color": "#05cb63", "min_zoom": 6, "until": 15},
            "style": [{"type": "circle", "source-layer": "dots"}, {"type": "line", "source-layer": "ways", "minzoom": 6}]}"##
            .replace('\n', " ");
        let Ok(Some(FromPlugin::Tiles(t))) = FromPlugin::parse(&said) else { panic!() };
        assert!(!format!("{t:?}").contains("s3cret"));
        let zooms = |images| tile_layers("p", &t, images).unwrap().iter().map(|l| l.min_zoom).collect::<Vec<_>>();
        assert_eq!(zooms(false)[1], 6.0);
        assert_eq!(zooms(true)[1], 15.0);
        assert!(FromPlugin::parse(r#"{"type": "tiles", "url": "file:///etc/passwd"}"#).is_err());
    }

    #[test]
    fn clock_times_are_the_viewers() {
        let at = |t: f64| format!("<{t}>");
        assert_eq!(clocks("lands {clock:100} or {clock:200.5}.", at), "lands <100> or <200.5>.");
        assert_eq!(clocks("{clock:x} {clock:5", at), "{clock:x} {clock:5");
        assert_eq!(clocks("plain {braces}", at), "plain {braces}");
    }

    #[test]
    fn says() {
        assert_eq!(ToPlugin::Select(None, 48).line(), "{\"id\":null,\"type\":\"select\",\"width\":48}\n");
        let v: Json = serde_json::from_str(&ToPlugin::View((-78.0, 38.0, -76.0, 39.0), 9.5).line()).unwrap();
        assert_eq!((v["type"].as_str(), v["west"].as_f64(), v["zoom"].as_f64()), (Some("view"), Some(-78.0), Some(9.5)));
    }

    #[test]
    fn hears() {
        let p = |s: &str| FromPlugin::parse(s);
        assert!(matches!(p(r#"{"type":"data","features":{"type":"FeatureCollection","features":[]}}"#), Ok(Some(FromPlugin::Data(_)))));
        assert!(p(r#"{"type":"data","features":{"error":{"code":500}}}"#).is_err(), "an error body isn't an empty layer");
        assert_eq!(p(r#"{"type":"tilt"}"#).unwrap(), None, "from a newer plugin");
        assert!(p("hello").is_err());
        let Ok(Some(FromPlugin::Legends(l))) = p(
            r##"{"type":"legends","legends":[{"title":"by age","entries":[{"glyph":"●","color":"#ff453a","label":"past hour","count":3}]},{"title":"by size"}]}"##,
        ) else {
            panic!("legends")
        };
        assert_eq!(l.len(), 2);
        let l = &l[0];
        assert_eq!((l.entries[0].color, l.entries[0].count), (Color::Rgb(0xff, 0x45, 0x3a), Some(3)));
        let Ok(Some(FromPlugin::Panel(p))) = p(
            "{\"type\":\"panel\",\"id\":\"a\",\"title\":\"t\",\"lines\":[{\"text\":\"\\u001b[2Jhi\",\"bold\":true,\"more\":[{\"text\":\"▁▂\",\"color\":\"#4fa3ff\"}]},{\"key\":\"when\",\"time\":5}]}",
        ) else {
            panic!("a panel")
        };
        assert_eq!((p.lines[0].text.as_str(), p.lines[0].bold), ("[2Jhi", true), "no escape sequences reach the terminal");
        assert_eq!((p.lines[0].more[0].text.as_str(), p.lines[0].more[0].color), ("▁▂", Some(Color::Rgb(0x4f, 0xa3, 0xff))));
        assert_eq!((p.lines[1].key.as_deref(), p.lines[1].time), (Some("when"), Some(5.0)));
    }

    #[test]
    #[cfg(unix)]
    fn finds_installed() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("mapterm-installed-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for (file, mode) in [("mapterm-tfrs", 0o755), ("mapterm-fires", 0o755), ("mapterm-notes", 0o644), ("mapterm-a.d", 0o755), ("mapterm", 0o755)] {
            std::fs::write(dir.join(file), "").unwrap();
            std::fs::set_permissions(dir.join(file), std::fs::Permissions::from_mode(mode)).unwrap();
        }
        let path = std::env::join_paths([dir.as_path(), dir.as_path(), std::path::Path::new("/nowhere")]).unwrap();
        let found = installed(&path);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(found, ["fires", "tfrs"], "programs only, each once, in order");
    }

    #[test]
    fn areas() {
        let square = json!({"type": "Polygon", "coordinates": [[[-78, 38], [-76, 38], [-76, 40], [-78, 40], [-78, 38]]]});
        let s = area_shapes(&[
            json!({"geometry": square, "properties": {"color": "#ff453a", "fill-opacity": 0.0, "stroke-opacity": 1.0, "selected": true}}),
            json!({"geometry": square, "properties": {}}),
        ]);
        assert_eq!((s[0].rgb, s[0].fill, s[0].line, s[0].selected), ((0xff, 0x45, 0x3a), 0, 255, true));
        assert_eq!((s[1].fill, s[1].line, s[1].selected), (51, 230, false));
        let road = json!({"type": "LineString", "coordinates": [[-78, 38], [-76, 38]]});
        let r = area_shapes(&[json!({"geometry": road, "properties": {"line-width": 4}})]);
        assert!(r[0].open && r[0].width == 4.0, "a road, not an area");
        let tiles = crate::areas::AreaTiles::default();
        tiles.set(s);
        assert!(tiles.draw(0, 0, 0, 256).is_some());
    }

    #[test]
    fn features_in_force() {
        let f = json!({"properties": {"from": 100, "to": 200}});
        assert!(!in_force(&f, 99.0) && in_force(&f, 100.0) && !in_force(&f, 200.0));
        assert!(in_force(&json!({"properties": {"to": null}}), 1e12), "no end given");
    }

    #[test]
    fn styles() {
        let (l, w) = style_layers(
            "plugin-0",
            &[json!({"id": "quakes", "type": "symbol", "source": "openmaptiles", "source-layer": "poi",
                     "layout": {"mapterm:glyph": ["get", "glyph"]}, "paint": {"icon-color": ["get", "color"]}})],
        )
        .unwrap();
        assert!(w.is_empty(), "{w:?}");
        assert_eq!((l[0].id.as_str(), l[0].source.as_deref(), &l[0].source_layer), ("plugin-0-style-quakes", Some("plugin-0"), &None));
        assert!(l[0].layout_expr("mapterm:glyph").is_some());
    }
}
