//! The `mapterm` command, end to end and offline: a one-tile PMTiles archive is built from the
//! fixture tile (z14 over the National Mall), and the binary draws, picks and exports from it.

use std::{
    path::{Path, PathBuf},
    process::{Command, Output},
    sync::OnceLock,
};

const TILE: (u8, u32, u32) = (14, 4686, 6268);
/// The tile's center, a little overzoomed so the view stays inside it.
const AT: &str = "38.88248,-77.02515";

fn tmp(name: &str) -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join(name)
}

fn varint(out: &mut Vec<u8>, mut v: u64) {
    while v >= 0x80 {
        out.push((v as u8) | 0x80);
        v >>= 7;
    }
    out.push(v as u8);
}

/// A PMTiles v3 archive holding one uncompressed MVT tile, with an attribution in its metadata.
fn pmtiles() -> &'static Path {
    static PATH: OnceLock<PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let tile = std::fs::read(concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/omt-14-4686-6268.pbf")).unwrap();
        let mut dir = Vec::new();
        varint(&mut dir, 1); // one entry
        varint(&mut dir, mapterm::pmtiles::tile_id(TILE.0, TILE.1, TILE.2));
        varint(&mut dir, 1); // run length
        varint(&mut dir, tile.len() as u64);
        varint(&mut dir, 1); // offset 0, stored plus one
        let meta = br#"{"attribution":"<a href=\"https://example.org\">&copy; Test Tiles</a>"}"#;
        let (root_off, meta_off) = (127u64, 127 + dir.len() as u64);
        let data_off = meta_off + meta.len() as u64;
        let mut h = vec![0u8; 127];
        h[..7].copy_from_slice(b"PMTiles");
        h[7] = 3;
        let mut put = |o: usize, v: u64| h[o..o + 8].copy_from_slice(&v.to_le_bytes());
        put(8, root_off);
        put(16, dir.len() as u64);
        put(24, meta_off);
        put(32, meta.len() as u64);
        put(40, data_off);
        put(48, 0);
        put(56, data_off);
        put(64, tile.len() as u64);
        put(72, 1);
        put(80, 1);
        put(88, 1);
        h[96] = 1; // clustered
        h[97] = 1; // no compression (directories)
        h[98] = 1; // no compression (tiles)
        h[99] = 1; // MVT
        h[100] = 14;
        h[101] = 14;
        let e7 = |v: f64| ((v * 1e7) as i32).to_le_bytes();
        h[118] = 14;
        h[119..123].copy_from_slice(&e7(-77.0251));
        h[123..127].copy_from_slice(&e7(38.8825));
        let mut file = h;
        file.extend_from_slice(&dir);
        file.extend_from_slice(meta);
        file.extend_from_slice(&tile);
        let path = tmp("mall.pmtiles");
        std::fs::write(&path, file).unwrap();
        path
    })
}

fn mapterm(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_mapterm")).args(args).env("HOME", env!("CARGO_TARGET_TMPDIR")).output().unwrap()
}

fn ok(args: &[&str]) -> String {
    let out = mapterm(args);
    assert!(out.status.success(), "mapterm {args:?} failed:\n{}", String::from_utf8_lossy(&out.stderr));
    String::from_utf8(out.stdout).unwrap()
}

fn snapshot(extra: &[&str]) -> String {
    let pm = pmtiles().to_str().unwrap().to_string();
    let mut args = vec![pm.as_str(), "--at", AT, "-z", "14.6", "--snapshot", "100x30"];
    args.extend_from_slice(extra);
    ok(&args)
}

#[test]
fn help_and_bad_arguments() {
    let help = ok(&["--help"]);
    assert!(help.contains("usage: mapterm") && help.contains("--geojson") && help.contains("--style"));
    let out = mapterm(&["--nope"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("unknown option --nope"));
    let out = mapterm(&["--style", "x.json", "y.pmtiles"]);
    assert!(!out.status.success(), "SOURCE and --style together");
    let out = mapterm(&[tmp("missing.pmtiles").to_str().unwrap(), "--snapshot", "10x5"]);
    assert!(!out.status.success(), "a missing file fails");
}

#[test]
fn options_of_layers_that_are_plugins_now_say_so() {
    for (old, now) in [
        ("--adsb", "--plugin aircraft"),
        ("--ais", "--plugin ships"),
        ("--sats", "--plugin satellites"),
        ("--sondes", "--plugin sondes"),
        ("--streetview", "--plugin streetview"),
        ("--adsb-key-cmd", "ADSB_LOL_KEY"),
    ] {
        let out = mapterm(&[old, "x"]);
        let said = String::from_utf8_lossy(&out.stderr).into_owned();
        assert!(!out.status.success() && said.contains(now), "{old}: {said}");
    }
}

#[test]
fn raster_provider_list() {
    let list = ok(&["--raster-list"]);
    for name in ["osm", "esri", "gibs", "vantor", "planet"] {
        assert!(list.contains(name), "{name} missing from:\n{list}");
    }
    assert!(list.contains("VANTOR_API_KEY"), "keyed providers name their key variable");
}

#[test]
fn snapshot_draws_the_tile_with_the_builtin_style() {
    let text = snapshot(&[]);
    assert_eq!(text.lines().count(), 30);
    for name in ["L'Enfant Plaza Southwest", "7th Street Southwest", "I-395"] {
        assert!(text.contains(name), "{name} missing:\n{text}");
    }
    assert!(text.chars().any(|c| ('\u{2801}'..='\u{28ff}').contains(&c)), "braille lines");
}

#[test]
fn snapshot_formats() {
    let ansi = snapshot(&["--format", "ansi"]);
    assert!(ansi.contains(";38;2;"), "24-bit foreground colors");
    assert!(ansi.lines().all(|l| l.ends_with("\x1b[0m")), "each line resets its colors");
    let html = snapshot(&["--format", "html"]);
    assert!(html.starts_with("<pre") && html.trim_end().ends_with("</pre>"));
    // The visible text, without tags (a label can span several color runs) and entities.
    let mut text = String::new();
    let mut in_tag = false;
    for c in html.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => text.push(c),
            _ => {}
        }
    }
    let text = text.replace("&#39;", "'").replace("&apos;", "'").replace("&amp;", "&").replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"");
    assert!(text.contains("L'Enfant Plaza Southwest"), "{text}");
    let out = mapterm(&[pmtiles().to_str().unwrap(), "--snapshot", "10x5", "--format", "svg"]);
    assert!(!out.status.success());
}

#[test]
fn pick_prints_features_as_json() {
    let out = snapshot(&["--pick", "50,15"]);
    let picks: Vec<serde_json::Value> = out.lines().map(|l| serde_json::from_str(l).unwrap()).collect();
    assert!(!picks.is_empty());
    for p in &picks {
        assert!(p["_layer"].is_string() && p["_geometry"].is_string() && p["_center"].is_array(), "{p}");
        assert_eq!(p["_source"], "basemap");
    }
    assert!(picks.iter().any(|p| p["_style_layer"].is_string()), "some are drawn, and say by which layer");
}

#[test]
fn data_layers_over_the_map() {
    let csv = tmp("sites.csv");
    std::fs::write(&csv, "name,lat,lon\nTest Site,38.8829,-77.0270\n").unwrap();
    let gpx = tmp("walk.gpx");
    std::fs::write(&gpx, r#"<gpx version="1.1"><trk><name>Test Walk</name><trkseg><trkpt lat="38.8800" lon="-77.0330"/><trkpt lat="38.8850" lon="-77.0180"/></trkseg></trk></gpx>"#).unwrap();
    let text = snapshot(&["--geojson", csv.to_str().unwrap(), "--geojson", gpx.to_str().unwrap()]);
    assert!(text.contains("Test Site"), "{text}");
    assert!(text.contains("Test Walk"), "{text}");
    // Pick where the site's ● is drawn.
    let alone = snapshot(&["--geojson", csv.to_str().unwrap()]);
    let (row, line) = alone.lines().enumerate().find(|(_, l)| l.contains("Test Site")).unwrap();
    let col = line.chars().position(|c| c == '●').unwrap();
    let at = format!("{col},{row}");
    let picks = snapshot(&["--geojson", csv.to_str().unwrap(), "--pick", &at]);
    assert!(picks.lines().next().is_some_and(|l| l.contains("\"Test Site\"") && l.contains("\"_source\":\"sites\"")), "your data is listed first:\n{picks}");
}

#[test]
fn local_maplibre_style() {
    // A style pointing at the archive with pmtiles://, drawing water, roads and their names.
    let style = serde_json::json!({
        "version": 8,
        "center": [-77.02515, 38.88248], "zoom": 14.6,
        "sources": {"omt": {"type": "vector", "url": format!("pmtiles://{}", pmtiles().display()), "attribution": "Style Credit"}},
        "layers": [
            {"id": "bg", "type": "background", "paint": {"background-color": "#102030"}},
            {"id": "water", "type": "fill", "source": "omt", "source-layer": "water", "paint": {"fill-color": "#0000ff"}},
            {"id": "roads", "type": "line", "source": "omt", "source-layer": "transportation", "paint": {"line-color": "#ffffff"}},
            {"id": "names", "type": "symbol", "source": "omt", "source-layer": "transportation_name",
             "layout": {"text-field": "{name}", "symbol-placement": "line"}, "paint": {"text-color": "#ffff00"}}
        ]
    });
    let path = tmp("style.json");
    std::fs::write(&path, style.to_string()).unwrap();
    let text = ok(&["--style", path.to_str().unwrap(), "--snapshot", "100x30"]);
    assert!(text.contains("L'Enfant Plaza Southwest"), "{text}");
    let picks = ok(&["--style", path.to_str().unwrap(), "--snapshot", "100x30", "--pick", "50,15"]);
    assert!(picks.contains("\"_source\":\"omt\""), "{picks}");
}

/// A plugin that draws an area, a place and a plane (and has one feature without a shape) once
/// it's told the view, then stays quiet until its input closes.
#[cfg(unix)]
fn fake_plugin() -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let describe = serde_json::json!({"name": "fake", "title": "Fake", "serve": true, "layers": [{"name": "all", "moving": true}]});
    let square = serde_json::json!([[[-77.0285, 38.8815], [-77.0265, 38.8815], [-77.0265, 38.8835], [-77.0285, 38.8835], [-77.0285, 38.8815]]]);
    let data = serde_json::json!({"type": "data", "features": {"type": "FeatureCollection", "features": [
        {"type": "Feature", "id": "a", "geometry": {"type": "Polygon", "coordinates": square}, "properties": {}},
        {"type": "Feature", "id": "p", "geometry": {"type": "Point", "coordinates": [-77.02515, 38.88248]}, "properties": {"name": "FAKEPLACE", "color": "#ff00ff"}}
    ]}});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    let moving = serde_json::json!({"type": "moving", "things": [
        {"id": "x", "at": [[now - 600.0, -77.0235, 38.8815], [now + 600.0, -77.0235, 38.8815]], "properties": {"name": "FAKEPLANE", "glyph": "✈", "color": "#00ff00"}}
    ]});
    let path = tmp("mapterm-fake");
    let script =
        format!("#!/bin/sh\nif [ \"$1\" = --describe ]; then\necho '{describe}'\nexit\nfi\nread -r view\necho '{data}'\necho '{moving}'\ncat > /dev/null\n");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

#[test]
#[cfg(unix)]
fn snapshots_show_plugins() {
    let plugin = fake_plugin();
    let plugin = plugin.to_str().unwrap();
    let view = [pmtiles().to_str().unwrap(), "--at", AT, "-z", "14.6", "--snapshot", "100x30"];
    let run = |extra: &[&str]| mapterm(&[&view[..], extra].concat());
    // (At once: each waits a few seconds for the plugin to go quiet.)
    let (text, png, missing) = std::thread::scope(|s| {
        let text = s.spawn(|| run(&["--plugin", plugin]));
        let png = s.spawn(|| run(&["--plugin", plugin, "--format", "png"]));
        let missing = s.spawn(|| run(&["--plugin", "not-a-plugin-there-is"]));
        (text.join().unwrap(), png.join().unwrap(), missing.join().unwrap())
    });
    let said = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();
    let out = String::from_utf8_lossy(&text.stdout).into_owned();
    assert!(out.contains("FAKEPLACE") && out.contains('✈'), "{out}\n{}", said(&text));
    assert!(!said(&text).contains("warning"), "{}", said(&text));
    // In an image: dots in their colors.
    let img = image::load_from_memory(&png.stdout).unwrap().to_rgba8();
    for (color, what) in [([255, 0, 255, 255], "the place"), ([0, 255, 0, 255], "the plane")] {
        assert!(img.pixels().any(|p| p.0 == color), "{what} is in the image\n{}", said(&png));
    }
    // One that can't run: the map still, and why it's without.
    assert!(missing.status.success() && !missing.stdout.is_empty());
    assert!(said(&missing).contains("warning: plugin not-a-plugin-there-is"), "{}", said(&missing));
}

/// A router that answers every request with a route across the fixture tile and an alternate along the same road (or, `found`
/// false, with Valhalla's error), as Valhalla does. Returns its URL.
fn fake_router(found: bool) -> String {
    use std::io::{Read, Write};
    // Google's polyline encoding, at Valhalla's six digits.
    let mut shape = String::new();
    let mut last = (0i64, 0i64);
    for (lat, lon) in [(38.8815, -77.0285), (38.88248, -77.02515), (38.8835, -77.0215)] {
        let p = ((lat * 1e6_f64).round() as i64, (lon * 1e6_f64).round() as i64);
        for d in [p.0 - last.0, p.1 - last.1] {
            let mut v = if d < 0 { !(d << 1) } else { d << 1 };
            while v >= 0x20 {
                shape.push((((v & 0x1f) | 0x20) as u8 + 63) as char);
                v >>= 5;
            }
            shape.push((v as u8 + 63) as char);
        }
        last = p;
    }
    let (status, body) = if found {
        (
            "200 OK",
            serde_json::json!({
                "trip": {"summary": {"length": 3.25, "time": 600}, "legs": [{"shape": shape, "maneuvers": []}]},
                "alternates": [{"trip": {"summary": {"length": 4.0, "time": 700}, "legs": [{"shape": shape, "maneuvers": []}]}}]
            }),
        )
    } else {
        ("400 Bad Request", serde_json::json!({"error_code": 442, "error": "No path could be found for input"}))
    };
    let reply = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.to_string().len());
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", l.local_addr().unwrap());
    std::thread::spawn(move || {
        for c in l.incoming() {
            let Ok(mut c) = c else { return };
            // The whole request, or closing would cut the answer off.
            let (mut req, mut buf) = (Vec::new(), [0u8; 4096]);
            loop {
                let n = c.read(&mut buf).unwrap_or(0);
                req.extend_from_slice(&buf[..n]);
                let text = String::from_utf8_lossy(&req).to_ascii_lowercase();
                let whole = text.split_once("\r\n\r\n").is_some_and(|(head, body)| {
                    let len = head.lines().find_map(|l| l.strip_prefix("content-length:")?.trim().parse::<usize>().ok()).unwrap_or(0);
                    body.len() >= len
                });
                if n == 0 || whole {
                    break;
                }
            }
            let _ = c.write_all(reply.as_bytes());
        }
    });
    url
}

#[test]
fn snapshots_show_the_route() {
    let (router, none) = (fake_router(true), fake_router(false));
    let pm = pmtiles().to_str().unwrap();
    let ends = ["--route", "38.8815,-77.0285", "38.8835,-77.0215", "--router"];
    let run = |view: &[&str], router: &str| mapterm(&[&[pm][..], view, &ends, &[router]].concat());
    let here = ["--at", AT, "-z", "14.6", "--snapshot", "100x30", "--format", "ansi"];
    let said = |o: &Output| String::from_utf8_lossy(&o.stderr).into_owned();
    let cyan = "38;2;34;211;238";
    let out = run(&here, &router);
    assert!(String::from_utf8_lossy(&out.stdout).contains(cyan), "the route's color\n{}", said(&out));
    assert!(said(&out).contains("route: drive 3.2 mi, 10 min"), "{}", said(&out));
    assert!(!String::from_utf8_lossy(&out.stdout).contains("38;2;100;116;139"), "the alternate, along the same road, is under it");
    let png = run(&["--at", AT, "-z", "14.6", "--snapshot", "100x30", "--format", "png"], &router);
    let img = image::load_from_memory(&png.stdout).unwrap().to_rgba8();
    let count = |c: [u8; 4]| img.pixels().filter(|p| p.0 == c).count();
    assert!(count([34, 211, 238, 255]) > 1000 && count([100, 116, 139, 255]) == 0, "and in an image");
    // Without --at, the view is of the route.
    let out = run(&["--snapshot", "100x30", "--format", "describe"], &router);
    assert!(String::from_utf8_lossy(&out.stdout).contains("38.882"), "{}", String::from_utf8_lossy(&out.stdout));
    // None: the map still, and why.
    let out = run(&here, &none);
    assert!(out.status.success() && !String::from_utf8_lossy(&out.stdout).contains(cyan));
    assert!(said(&out).contains("warning: route: Valhalla: No path could be found"), "{}", said(&out));
}
