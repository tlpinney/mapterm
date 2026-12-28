//! Performance tests, run nightly (`cargo test --release --test perf -- --ignored
//! --test-threads=1`): they drive the map over pinned tiles (`tests/fixtures/perf-dc.mbtiles`)
//! and synthetic live layers, and compare with `tests/perf-baseline.json`.
//!
//! - Bytes sent to the terminal are the same on every machine, so they're checked strictly:
//!   more than 25% over the baseline fails. They catch redraws that send far more than they
//!   need (a full-screen image every pan frame, say).
//! - Times vary between machines, so they're checked only against a baseline from the same
//!   platform, and only fail past twice the baseline: a real slowdown, not noise.
//!
//! `MAPTERM_PERF_UPDATE=1` writes this run's numbers as the new baseline (times under this
//! platform). Results also go to `target/perf-results.json` and, in GitHub Actions, the run
//! summary.

use std::collections::BTreeMap;
use std::io::Write;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use mapterm::{Camera, Map, MapSource, Source, stylejson::Schema};
use ratatui::{Terminal, TerminalOptions, backend::CrosstermBackend, layout::Rect};
use serde_json::{Value as Json, json};

const FIXTURE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/perf-dc.mbtiles");
const BASELINE: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/perf-baseline.json");
/// The terminal the map is drawn into.
const AREA: Rect = Rect { x: 0, y: 0, width: 160, height: 48 };

/// What one test measured: bytes (strict) and milliseconds (loose, per platform).
#[derive(Default)]
struct Metrics {
    bytes: BTreeMap<String, f64>,
    ms: BTreeMap<String, f64>,
}

/// All tests' metrics, checked and written once each test has added its own.
static RESULTS: Mutex<Vec<(String, Metrics)>> = Mutex::new(Vec::new());

fn platform() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

/// Compare `m` with the baseline (or record it with MAPTERM_PERF_UPDATE=1), report it, and
/// fail on a regression.
fn check(test: &str, m: Metrics) {
    let update = std::env::var("MAPTERM_PERF_UPDATE").is_ok_and(|v| v == "1");
    let mut base: Json = std::fs::read(BASELINE).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_else(|| json!({}));
    let plat = platform();
    let mut failures = Vec::new();
    let mut table = format!("### {test}\n\n| metric | this run | baseline | limit |\n|---|---|---|---|\n");
    for (k, v) in &m.bytes {
        let b = base["bytes"][test][k].as_f64();
        let limit = b.map(|b| b * 1.25 + 2048.0);
        if let Some(l) = limit.filter(|l| *v > *l) {
            failures.push(format!("{k}: {v:.0} bytes, over {l:.0} (baseline {:.0})", b.unwrap_or(0.0)));
        }
        table += &format!("| {k} | {v:.0} B | {} | {} |\n", b.map_or("-".into(), |b| format!("{b:.0} B")), limit.map_or("-".into(), |l| format!("{l:.0} B")));
    }
    for (k, v) in &m.ms {
        let b = base["ms"][&plat][test][k].as_f64();
        let limit = b.map(|b| b * 2.0 + 1.0);
        if let Some(l) = limit.filter(|l| *v > *l) {
            failures.push(format!("{k}: {v:.2} ms, over {l:.2} (baseline {:.2} on {plat})", b.unwrap_or(0.0)));
        }
        table +=
            &format!("| {k} | {v:.2} ms | {} | {} |\n", b.map_or("-".into(), |b| format!("{b:.2} ms")), limit.map_or("-".into(), |l| format!("{l:.2} ms")));
    }
    println!("{table}");
    if let Ok(path) = std::env::var("GITHUB_STEP_SUMMARY")
        && let Ok(mut f) = std::fs::OpenOptions::new().append(true).create(true).open(path)
    {
        let _ = writeln!(f, "{table}");
    }
    if update {
        for (k, v) in &m.bytes {
            base["bytes"][test][k] = json!(v.round());
        }
        for (k, v) in &m.ms {
            base["ms"][&plat][test][k] = json!((v * 100.0).round() / 100.0);
        }
        std::fs::write(BASELINE, serde_json::to_string_pretty(&base).unwrap() + "\n").unwrap();
    }
    let mut all = RESULTS.lock().unwrap();
    all.push((test.to_string(), m));
    let out: BTreeMap<&str, Json> = all.iter().map(|(t, m)| (t.as_str(), json!({"bytes": m.bytes, "ms": m.ms}))).collect();
    let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/target");
    let _ = std::fs::create_dir_all(dir);
    let _ = std::fs::write(format!("{dir}/perf-results.json"), serde_json::to_string_pretty(&json!({"platform": plat, "tests": out})).unwrap());
    assert!(update || failures.is_empty(), "{test} got slower or heavier:\n  {}", failures.join("\n  "));
}

/// Percentile `p` (0 to 100) of `v`.
fn percentile(v: &[f64], p: f64) -> f64 {
    let mut s = v.to_vec();
    s.sort_by(f64::total_cmp);
    s[((s.len() - 1) as f64 * p / 100.0).round() as usize]
}

/// A writer that only counts what the terminal would receive.
#[derive(Clone, Default)]
struct Counter(Arc<AtomicUsize>);

impl Write for Counter {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.fetch_add(b.len(), Ordering::Relaxed);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn terminal(counter: &Counter) -> Terminal<CrosstermBackend<Counter>> {
    Terminal::with_options(CrosstermBackend::new(counter.clone()), TerminalOptions { viewport: ratatui::Viewport::Fixed(AREA) }).unwrap()
}

/// The pinned map, drawn with the built-in dark style.
async fn fixture_map() -> Map {
    let src = Source::open(FIXTURE).await.expect("the perf fixture");
    Map::terminal(src, Schema::OpenMapTiles, true).unwrap()
}

/// The camera path: pan east and north at zoom 12, zoom in to 14 over the Mall, and back out.
fn path() -> Vec<Camera> {
    let mut v = Vec::new();
    let (mut lon, mut lat) = (-77.06, 38.88);
    for _ in 0..40 {
        lon += 0.0015;
        v.push(Camera::new(lon, lat, 12.0));
    }
    for _ in 0..40 {
        lat += 0.001;
        v.push(Camera::new(lon, lat, 12.0));
    }
    let (mall_lon, mall_lat) = (-77.03, 38.89);
    for i in 0..=40 {
        let f = i as f64 / 40.0;
        v.push(Camera::new(lon + (mall_lon - lon) * f, lat + (mall_lat - lat) * f, 12.0 + 2.0 * f));
    }
    for i in 0..=40 {
        v.push(Camera::new(mall_lon, mall_lat, 14.0 - 2.0 * i as f64 / 40.0));
    }
    v
}

/// Draw the camera path over the pinned tiles (loaded beforehand, so only drawing is timed).
#[tokio::test(flavor = "multi_thread")]
#[ignore = "nightly performance test"]
async fn render_path() {
    let mut map = fixture_map().await;
    let cams = path();
    for c in &cams {
        let _ = map.load_tiles(c, AREA).await;
    }
    let counter = Counter::default();
    let mut term = terminal(&counter);
    let (mut ms, mut bytes) = (Vec::new(), Vec::new());
    for c in &cams {
        let before = counter.0.load(Ordering::Relaxed);
        let t = Instant::now();
        term.draw(|f| f.render_widget(map.view(c), AREA)).unwrap();
        ms.push(t.elapsed().as_secs_f64() * 1000.0);
        bytes.push((counter.0.load(Ordering::Relaxed) - before) as f64);
    }
    // Held still: frames after the first should send next to nothing.
    let still = cams.last().unwrap();
    let before = counter.0.load(Ordering::Relaxed);
    for _ in 0..20 {
        term.draw(|f| f.render_widget(map.view(still), AREA)).unwrap();
    }
    let still_bytes = (counter.0.load(Ordering::Relaxed) - before) as f64 / 20.0;
    let mut m = Metrics::default();
    m.bytes.insert("total over the path".into(), bytes.iter().sum());
    m.bytes.insert("largest frame".into(), percentile(&bytes, 100.0));
    m.bytes.insert("per frame held still".into(), still_bytes);
    m.ms.insert("frame p50".into(), percentile(&ms, 50.0));
    m.ms.insert("frame p95".into(), percentile(&ms, 95.0));
    check("render_path", m);
}

/// A small deterministic random sequence (no dependency, same numbers everywhere).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> f64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        (self.0 >> 11) as f64 / (1u64 << 53) as f64
    }
}

/// A plugin's `moving` message: `n` things around DC, every one `step`s of 10 s along its way
/// from `t0`, with trails.
fn moving(n: usize, seed: u64, knots: f64, t0: f64, steps: std::ops::Range<usize>) -> Json {
    let mut r = Lcg(seed);
    let things: Vec<Json> = (0..n)
        .map(|i| {
            let (lon, lat, bearing, speed) = (-77.25 + r.next() * 0.45, 38.7 + r.next() * 0.4, r.next() * 360.0, knots * (0.3 + r.next()) / 1.944);
            let at: Vec<Json> = steps
                .clone()
                .map(|k| {
                    let d = speed * 10.0 * k as f64 / 111_320.0;
                    json!([
                        t0 + 10.0 * k as f64,
                        lon + d * bearing.to_radians().sin() / 38.9f64.to_radians().cos(),
                        lat + d * bearing.to_radians().cos(),
                        r.next() * 38000.0
                    ])
                })
                .collect();
            json!({"id": format!("{seed}-{i}"), "at": at, "speed": speed, "bearing": bearing,
                   "properties": {"glyph": "→", "label": format!("TST{i}"), "color": "#ff9f43", "trail": "#ff9f43", "detail": "aircraft · B738"}})
        })
        .collect();
    json!({"type": "moving", "timing": {"delay": 11, "trail": 90, "keep": 600, "ahead": 30}, "things": things})
}

fn said(m: &Json) -> mapterm::moving::Update {
    match mapterm::plugin::FromPlugin::parse(&m.to_string()) {
        Ok(Some(mapterm::plugin::FromPlugin::Moving(u))) => u,
        other => panic!("{other:?}"),
    }
}

/// 300 fast things and 500 slow ones on the map, from two plugins: what they say, GeoJSON,
/// drawing, and trail images; and 17,000 satellites as dots.
#[tokio::test(flavor = "multi_thread")]
#[ignore = "nightly performance test"]
async fn live_layers() {
    let mut map = fixture_map().await;
    let cam = Camera::new(-77.03, 38.89, 12.0);
    let _ = map.load_tiles(&cam, AREA).await;
    let empty = json!({"type": "FeatureCollection", "features": []});
    for id in ["ships", "aircraft"] {
        map.add_source(id, MapSource::geojson(&empty).unwrap()).unwrap();
        map.add_layers(vec![mapterm::moving::layer(id, id)], None).unwrap();
    }

    // Twelve rounds of updates, 10 s apart, so the trails have points.
    let (mut air, mut sea) = (mapterm::moving::Moving::default(), mapterm::moving::Moving::default());
    let (t0, mut update_ms) = (1_000_000.0, Vec::new());
    for step in 0..12 {
        let (a, b) = (moving(300, 7, 400.0, t0, step..step + 1), moving(500, 11, 12.0, t0, step..step + 1));
        let s = Instant::now();
        air.apply(said(&a));
        sea.apply(said(&b));
        update_ms.push(s.elapsed().as_secs_f64() * 1000.0);
    }
    let t = t0 + 110.0;

    // The viewer's 4-a-second refresh: GeoJSON for both layers, then a frame.
    let counter = Counter::default();
    let mut term = terminal(&counter);
    let (mut data_ms, mut frame_ms) = (Vec::new(), Vec::new());
    for i in 0..40 {
        let now = t + i as f64 * 0.25;
        let s = Instant::now();
        map.set_data("aircraft", &air.points(now)).unwrap();
        map.set_data("ships", &sea.points(now)).unwrap();
        data_ms.push(s.elapsed().as_secs_f64() * 1000.0);
        let s = Instant::now();
        term.draw(|f| f.render_widget(map.view(&cam), AREA)).unwrap();
        frame_ms.push(s.elapsed().as_secs_f64() * 1000.0);
    }

    // One trail image of each, at a typical retina cell size.
    let vp = mapterm::Viewport::new(&cam, AREA);
    let (cell, w, h) = ((18.0, 36.0), 160 * 18, 48 * 36);
    let trails = |m: &mapterm::moving::Moving| {
        let s = Instant::now();
        let rgba = mapterm::timeseries::render_trails(m.trail_paths(t), t - 11.0, 90.0, &vp, w, h, cell);
        assert!(rgba.chunks(4).any(|p| p[3] > 0), "trails drawn");
        s.elapsed().as_secs_f64() * 1000.0
    };
    let (air_ms, sea_ms) = (trails(&air), trails(&sea));

    // As many as there are satellites, as dots, which the viewer draws up to 15 times a second.
    let mut sky = mapterm::moving::Moving::default();
    let many = moving(17_000, 13, 14_000.0, t0, 11..14);
    let s = Instant::now();
    sky.apply(said(&many));
    let sky_ms = s.elapsed().as_secs_f64() * 1000.0;
    let mut dots_ms = Vec::new();
    for i in 0..10 {
        let s = Instant::now();
        assert!(!sky.render_dots(t + 11.0 + i as f64 * 0.1, &vp, w, h, cell, true, None).is_empty());
        dots_ms.push(s.elapsed().as_secs_f64() * 1000.0);
    }

    let mut m = Metrics::default();
    m.bytes.insert("per refresh frame".into(), counter.0.load(Ordering::Relaxed) as f64 / 40.0);
    m.ms.insert("update 300 + 500 things".into(), percentile(&update_ms, 50.0));
    m.ms.insert("GeoJSON refresh p50".into(), percentile(&data_ms, 50.0));
    m.ms.insert("frame with live layers p95".into(), percentile(&frame_ms, 95.0));
    m.ms.insert("300 fast trails image".into(), air_ms);
    m.ms.insert("500 slow trails image".into(), sea_ms);
    m.ms.insert("take in 17,000 satellites".into(), sky_ms);
    m.ms.insert("17,000 satellites as dots p50".into(), percentile(&dots_ms, 50.0));
    check("live_layers", m);
}

/// A plugin that has 60 things on their way for the next minute, and says no more. Its path.
fn fake_plugin(dir: &std::path::Path) -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let describe = json!({"name": "fake", "title": "Fake aircraft", "attribution": "nobody", "refresh_secs": 60, "serve": true,
                          "layers": [{"name": "all", "title": "all", "geometry": "Point", "moving": true}]});
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).unwrap().as_secs_f64();
    std::fs::write(dir.join("describe.json"), describe.to_string()).unwrap();
    std::fs::write(dir.join("moving.json"), format!("{}\n", moving(60, 7, 400.0, now - 30.0, 0..12))).unwrap();
    let path = dir.join("mapterm-fake");
    let at = dir.display();
    // `serve` ends when its stdin does, as a plugin must.
    let script = format!("#!/bin/sh\ncase \"$1\" in\n--describe) cat '{at}/describe.json' ;;\nserve) cat '{at}/moving.json'; cat > /dev/null ;;\nesac\n");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// The viewer itself on a pseudo-terminal, over the pinned tiles with a plugin's aircraft:
/// pans after the trails are up. Trail images must not be redrawn while the map moves
/// (each is a full-screen image the terminal must take in), and must come back after.
#[test]
#[ignore = "nightly performance test"]
fn viewer_pans() {
    let dir = std::env::temp_dir().join(format!("mapterm-perf-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let (log, typescript) = (dir.join("viewer.log"), dir.join("typescript"));
    let plugin = fake_plugin(&dir);
    let demo = "right@5,right@5.4,right@5.8,left@6.2,down@6.6,up@7,q@12";
    let cmd = format!(
        "stty cols 120 rows 40; XDG_CONFIG_HOME='{}' MAPTERM_LOG='{}' MAPTERM_DEMO='{demo}' MAPTERM_GRAPHICS=kitty MAPTERM_KITTY_MEDIUM=direct '{}' '{FIXTURE}' --plugin '{}' --at 38.89,-77.03 -z 12",
        // Its history stays out of yours.
        dir.join("config").display(),
        log.display(),
        env!("CARGO_BIN_EXE_mapterm"),
        plugin.display(),
    );
    // `script` gives the viewer a terminal; its BSD and util-linux flags differ.
    let mut script = std::process::Command::new("script");
    if cfg!(target_os = "macos") {
        script.args(["-q", typescript.to_str().unwrap(), "sh", "-c", &cmd]);
    } else {
        script.args(["-q", "-e", "-c", &format!("sh -c \"{}\"", cmd.replace('"', "\\\"")), typescript.to_str().unwrap()]);
    }
    let status = script.stdin(std::process::Stdio::null()).stdout(std::process::Stdio::null()).status().expect("running script(1)");
    let text = std::fs::read_to_string(&log).unwrap_or_default();
    assert!(status.success() && text.contains("demo: right"), "the viewer didn't run its script ({status}):\n{text}");
    let times = |pat: &str| -> Vec<f64> { text.lines().filter(|l| l.contains(pat)).filter_map(|l| l.split_whitespace().next()?.parse().ok()).collect() };
    let trails = times("trails:");
    let during = trails.iter().filter(|t| (5.0..7.1).contains(*t)).count();
    let after = trails.iter().filter(|t| **t > 7.1).count();
    let before = trails.iter().filter(|t| **t < 5.0).count();
    let sent = std::fs::metadata(&typescript).map(|m| m.len()).unwrap_or(0) as f64;
    let _ = std::fs::remove_dir_all(&dir);
    assert!(before >= 1, "no trail image before the pans (trail draws at {trails:?})");
    assert!(after >= 1, "the trail image didn't come back after the pans (trail draws at {trails:?})");
    assert!(during <= 3, "trail images drawn {during} times during 2 s of panning (at {trails:?})");
    let mut m = Metrics::default();
    m.bytes.insert("sent to the terminal over the run".into(), sent);
    check("viewer_pans", m);
}
