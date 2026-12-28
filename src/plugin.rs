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
    /// The feature clicked (its id), or None once it's let go.
    Select(Option<String>),
}

impl ToPlugin {
    /// The message as a line of JSON, newline included.
    pub fn line(&self) -> String {
        let v = match self {
            ToPlugin::View((w, s, e, n), z) => json!({"type": "view", "west": w, "south": s, "east": e, "north": n, "zoom": z}),
            ToPlugin::Select(id) => json!({"type": "select", "id": id}),
        };
        format!("{v}\n")
    }
}

/// What a plugin tells mapterm.
#[derive(Clone, Debug, PartialEq)]
pub enum FromPlugin {
    /// The whole layer (a FeatureCollection), in place of the last.
    Data(Json),
    /// What its colors and symbols mean.
    Legend(Legend),
    /// A few words for the status line.
    Status(TextLine),
    /// About the feature selected.
    Panel(Panel),
    /// Something failed; the data before still stands.
    Error(String),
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
    /// Its color.
    pub color: Option<Color>,
    /// Bold.
    pub bold: bool,
    /// Dim.
    pub dim: bool,
}

/// Text from another program: no control characters (they'd reach the terminal), and no
/// longer than `max`.
fn text(v: &Json, max: usize) -> String {
    v.as_str().map(|s| s.chars().filter(|c| !c.is_control()).take(max).collect()).unwrap_or_default()
}

fn color(v: &Json) -> Option<Color> {
    let s = v.as_str()?.strip_prefix('#').filter(|s| s.len() == 6 && s.is_ascii())?;
    let n = u32::from_str_radix(s, 16).ok()?;
    Some(Color::Rgb((n >> 16) as u8, (n >> 8) as u8, n as u8))
}

impl TextLine {
    fn parse(v: &Json) -> TextLine {
        TextLine {
            key: v["key"].as_str().map(|_| text(&v["key"], 40)),
            text: text(&v["text"], 2000),
            time: v["time"].as_f64(),
            color: color(&v["color"]),
            bold: v["bold"] == true,
            dim: v["dim"] == true,
        }
    }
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
            "legend" => FromPlugin::Legend(list(&v["entries"]).iter().take(40).fold(Legend::new(text(&v["title"], 60)), |l, e| {
                let count = e["count"].as_u64().map(|n| n as usize);
                l.entry(text(&e["glyph"], 8), color(&e["color"]).unwrap_or(Color::Gray), text(&e["label"], 60), count)
            })),
            "status" => FromPlugin::Status(TextLine::parse(&v)),
            "panel" => FromPlugin::Panel(Panel {
                id: text(&v["id"], 200),
                title: text(&v["title"], 60),
                lines: list(&v["lines"]).iter().take(500).map(TextLine::parse).collect(),
            }),
            "error" => FromPlugin::Error(text(&v["message"], 500)),
            _ => return Ok(None),
        }))
    }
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
        o.insert("source".into(), json!(source));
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
    fn says() {
        assert_eq!(ToPlugin::Select(None).line(), "{\"id\":null,\"type\":\"select\"}\n");
        let v: Json = serde_json::from_str(&ToPlugin::View((-78.0, 38.0, -76.0, 39.0), 9.5).line()).unwrap();
        assert_eq!((v["type"].as_str(), v["west"].as_f64(), v["zoom"].as_f64()), (Some("view"), Some(-78.0), Some(9.5)));
    }

    #[test]
    fn hears() {
        let p = |s: &str| FromPlugin::parse(s);
        assert!(matches!(p(r#"{"type":"data","features":{"type":"FeatureCollection","features":[]}}"#), Ok(Some(FromPlugin::Data(_)))));
        assert!(p(r#"{"type":"data","features":{"error":{"code":500}}}"#).is_err(), "an error body isn't an empty layer");
        assert_eq!(p(r#"{"type":"frames"}"#).unwrap(), None, "from a newer plugin");
        assert!(p("hello").is_err());
        let Ok(Some(FromPlugin::Legend(l))) =
            p(r##"{"type":"legend","title":"by age","entries":[{"glyph":"●","color":"#ff453a","label":"past hour","count":3}]}"##)
        else {
            panic!("a legend")
        };
        assert_eq!((l.entries[0].color, l.entries[0].count), (Color::Rgb(0xff, 0x45, 0x3a), Some(3)));
        let Ok(Some(FromPlugin::Panel(p))) =
            p("{\"type\":\"panel\",\"id\":\"a\",\"title\":\"t\",\"lines\":[{\"text\":\"\\u001b[2Jhi\",\"bold\":true},{\"key\":\"when\",\"time\":5}]}")
        else {
            panic!("a panel")
        };
        assert_eq!((p.lines[0].text.as_str(), p.lines[0].bold), ("[2Jhi", true), "no escape sequences reach the terminal");
        assert_eq!((p.lines[1].key.as_deref(), p.lines[1].time), (Some("when"), Some(5.0)));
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
