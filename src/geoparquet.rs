//! GeoParquet: Parquet files whose `geo` metadata names a geometry column, as the Planetary
//! Computer, Overture and GDAL write them. Read with the `geoparquet` crate (Arrow, column by
//! column): the primary geometry column becomes GeoJSON geometry, the other columns its
//! properties.
//!
//! Only what's needed is read. A local file is read in place. A URL is read with HTTP range
//! requests: the footer first, then only the chunks (row groups) kept. With a bounding box,
//! chunks whose bbox statistics (GeoParquet 1.1's `covering`) lie outside it are skipped
//! without being fetched, and rows outside it are dropped.
//!
//! Coordinates must be lon/lat: GeoParquet's default (OGC:CRS84), or a `crs` of EPSG:4326 or
//! OGC:CRS84 (GeoParquet always stores x then y, so EPSG:4326 is lon/lat too). Any other
//! `crs` is refused with its name; reprojection is for later.

use std::ops::Range;
use std::sync::Arc;

use anyhow::{Context, Result, anyhow, bail};
use arrow_array::{Array, RecordBatch, cast::AsArray};
use arrow_schema::{DataType, SchemaRef};
use bytes::Bytes;
use futures::{FutureExt, TryStreamExt, future::BoxFuture};
use geo_traits::{
    CoordTrait, GeometryCollectionTrait, GeometryTrait, GeometryType, LineStringTrait, MultiLineStringTrait, MultiPointTrait, MultiPolygonTrait, PointTrait,
    PolygonTrait,
};
use geoarrow_array::{GeoArrowArray, GeoArrowArrayAccessor};
use geoparquet::reader::{GeoParquetReaderBuilder, GeoParquetRecordBatchReader, GeoParquetRecordBatchStream};
use parquet::arrow::ParquetRecordBatchStreamBuilder;
use parquet::arrow::arrow_reader::{ArrowReaderBuilder, ParquetRecordBatchReaderBuilder};
use parquet::arrow::async_reader::AsyncFileReader;
use parquet::file::metadata::{ParquetMetaData, ParquetMetaDataReader};
use serde_json::{Map, Value as Json, json};

/// An area to read, in lon/lat: west, south, east, north.
pub type Bbox = [f64; 4];

/// Whether `bytes` look like a Parquet file (`PAR1` at both ends).
pub fn is_parquet(bytes: &[u8]) -> bool {
    bytes.len() >= 12 && bytes.starts_with(b"PAR1") && bytes.ends_with(b"PAR1")
}

/// A GeoParquet file already in memory, as a GeoJSON FeatureCollection.
pub fn to_geojson(bytes: &[u8]) -> Result<Json> {
    let builder = ParquetRecordBatchReaderBuilder::try_new(Bytes::copy_from_slice(bytes)).context("not a Parquet file")?;
    read_sync(builder, None)
}

/// A local GeoParquet file, read in place (only the chunks inside `bbox`, if given).
pub fn read_file(path: &str, bbox: Option<Bbox>) -> Result<Json> {
    let file = std::fs::File::open(path).with_context(|| format!("{path}: can't open"))?;
    let builder = ParquetRecordBatchReaderBuilder::try_new(file).context("not a Parquet file")?;
    read_sync(builder, bbox)
}

/// Like [`read_file`], with every column (none skipped as heavy): for files whose every
/// column is wanted, such as mapterm's own.
pub fn read_file_all(path: &str, bbox: Option<Bbox>) -> Result<Json> {
    FORCE_ALL.with(|f| f.set(true));
    let r = read_file(path, bbox);
    FORCE_ALL.with(|f| f.set(false));
    r
}

thread_local! {
    /// Every column for this thread's read ([`read_file_all`]).
    static FORCE_ALL: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// A GeoParquet file at an http(s) URL, read with range requests: its footer, then only the
/// chunks inside `bbox` (all of them without one).
pub async fn read_url(url: &str, bbox: Option<Bbox>) -> Result<Json> {
    let reader = HttpReader::open(url).await?;
    let builder = ParquetRecordBatchStreamBuilder::new(reader).await.context("not a Parquet file")?;
    let (builder, read, schema) = prepare(builder, bbox)?;
    let stream = GeoParquetRecordBatchStream::try_new(builder.build()?, schema)?;
    let batches: Vec<RecordBatch> = stream.try_collect().await?;
    collect(&batches, &read)
}

fn read_sync<T: parquet::file::reader::ChunkReader + 'static>(builder: ParquetRecordBatchReaderBuilder<T>, bbox: Option<Bbox>) -> Result<Json> {
    let (builder, read, schema) = prepare(builder, bbox)?;
    let reader = GeoParquetRecordBatchReader::try_new(builder.build()?, schema)?;
    let batches = reader.collect::<Result<Vec<_>, _>>()?;
    collect(&batches, &read)
}

/// A file's GeoParquet metadata, and its raw JSON. Files from before GeoParquet 1.0 (such
/// as Microsoft's building footprints on the Planetary Computer) leave out fields that came
/// later; they're filled in with the spec's defaults (`geometry_types` empty: any type).
fn geo_metadata(meta: &parquet::file::metadata::FileMetaData) -> Result<(geoparquet::metadata::GeoParquetMetadata, Json)> {
    let raw: Json = meta
        .key_value_metadata()
        .and_then(|kv| kv.iter().find(|k| k.key == "geo"))
        .and_then(|k| k.value.as_deref())
        .context("a Parquet file without GeoParquet's \"geo\" metadata (no geometry column named)")
        .and_then(|v| serde_json::from_str(v).context("GeoParquet \"geo\" metadata isn't JSON"))?;
    let mut fixed = raw.clone();
    if fixed["version"].is_null() {
        fixed["version"] = json!("1.0.0");
    }
    if let Some(cols) = fixed["columns"].as_object_mut() {
        for c in cols.values_mut() {
            if c["geometry_types"].is_null() {
                c["geometry_types"] = json!([]);
            }
        }
    }
    let geo = serde_json::from_value(fixed).context("GeoParquet metadata")?;
    Ok((geo, raw))
}

static ALL_COLUMNS: std::sync::atomic::AtomicBool = std::sync::atomic::AtomicBool::new(false);

/// Read every column, not just the light ones. Off by default: when the chunks read come to
/// more than 1 MB, a column over 5% of their bytes (ids and provenance records, not what's
/// drawn) is skipped.
pub fn set_all_columns(on: bool) {
    ALL_COLUMNS.store(on, std::sync::atomic::Ordering::Relaxed);
}

/// A column heavier than this share of the chunks read is skipped (unless
/// [`set_all_columns`]): such columns are ids and provenance records, not what's drawn.
const HEAVY_SHARE: f64 = 0.05;

/// Heavy columns are skipped only when the chunks read come to more than this (bytes).
const SKIP_ABOVE: i64 = 1 << 20;

/// Which top-level columns to read from `groups`: the geometry; not the covering bbox column
/// (bookkeeping for skipping chunks); and no other column over [`HEAVY_SHARE`] of their bytes.
/// In Overture's buildings that drops `id`, `bbox` and `sources`, about a third of each
/// chunk. Returns the mask and the kept columns' indices.
fn projection(meta: &ParquetMetaData, groups: &[usize], geometry: &str, covering: Option<&str>) -> (parquet::arrow::ProjectionMask, Vec<usize>) {
    let descr = meta.file_metadata().schema_descr();
    let roots: Vec<String> = descr.root_schema().get_fields().iter().map(|f| f.name().to_string()).collect();
    let mut size = vec![0i64; roots.len()];
    for &g in groups {
        let Some(rg) = meta.row_groups().get(g) else { continue };
        for c in rg.columns() {
            if let Some(i) = c.column_path().parts().first().and_then(|top| roots.iter().position(|r| r == top)) {
                size[i] += c.compressed_size();
            }
        }
    }
    let total = size.iter().sum::<i64>().max(1) as f64;
    // Small reads keep every column: skipping saves little there, and in a small file every
    // column is a large share.
    let all = ALL_COLUMNS.load(std::sync::atomic::Ordering::Relaxed) || FORCE_ALL.with(|f| f.get()) || total < SKIP_ABOVE as f64;
    let keep: Vec<usize> = roots
        .iter()
        .enumerate()
        .filter(|(i, name)| *name == geometry || (Some(name.as_str()) != covering && (all || size[*i] as f64 / total <= HEAVY_SHARE)))
        .map(|(i, _)| i)
        .collect();
    (parquet::arrow::ProjectionMask::roots(descr, keep.iter().copied()), keep)
}

/// What [`collect`] needs to know about a read.
struct Read {
    /// The geometry column.
    column: String,
    /// Keep only rows touching this box (when the file can't skip by itself).
    keep: Option<Bbox>,
    /// The column holding each row's bbox (GeoParquet 1.1 covering), left out of properties.
    covering: Option<String>,
}

/// Check the metadata and coordinate system, give the geometry column GeoArrow metadata, and
/// narrow the read to `bbox`. With GeoParquet 1.1 bbox columns, chunks outside it are skipped
/// and rows filtered as they're read; without them, every row is read and the returned box is
/// for filtering rows afterwards.
fn prepare<T>(builder: ArrowReaderBuilder<T>, bbox: Option<Bbox>) -> Result<(ArrowReaderBuilder<T>, Read, SchemaRef)> {
    let (geo, raw) = geo_metadata(builder.metadata().file_metadata())?;
    let col = &raw["columns"][&geo.primary_column];
    check_crs(&col["crs"], col.get("crs").is_some())?;
    let schema = builder.geoarrow_schema(&geo, false, Default::default()).map_err(|e| anyhow!("GeoParquet schema: {e}"))?;
    let mut builder = builder;
    let mut keep = None;
    if let Some([w, s, e, n]) = bbox {
        let rect = geo_types::Rect::new(geo_types::coord! { x: w, y: s }, geo_types::coord! { x: e, y: n });
        match builder.intersecting_row_groups(rect, &geo, None) {
            Ok(groups) => {
                builder = builder.with_row_groups(groups);
                builder = builder.with_intersecting_row_filter(rect, &geo, None).map_err(|e| anyhow!("GeoParquet bbox filter: {e}"))?;
            }
            // No bbox columns: read everything, keep the rows inside.
            Err(_) => keep = bbox,
        }
    }
    // The covering's bbox column is bookkeeping for skipping, not a property.
    let covering = col["covering"]["bbox"]["xmin"][0].as_str().map(str::to_string);
    // The chunks being read: those in the box when the file could skip by bbox, else all.
    let groups: Vec<usize> = match bbox {
        Some([w, s, e, n]) if keep.is_none() => {
            let rect = geo_types::Rect::new(geo_types::coord! { x: w, y: s }, geo_types::coord! { x: e, y: n });
            builder.intersecting_row_groups(rect, &geo, None).unwrap_or_default()
        }
        _ => (0..builder.metadata().num_row_groups()).collect(),
    };
    let (mask, cols) = projection(builder.metadata(), &groups, &geo.primary_column, covering.as_deref());
    let schema = Arc::new(schema.project(&cols)?);
    let builder = builder.with_projection(mask);
    Ok((builder, Read { column: geo.primary_column.clone(), keep, covering }, schema))
}

/// Record batches as a GeoJSON FeatureCollection, keeping only geometries that touch `keep`.
fn collect(batches: &[RecordBatch], read: &Read) -> Result<Json> {
    let (column, keep) = (read.column.as_str(), read.keep);
    let mut features = Vec::new();
    for batch in batches {
        let schema = batch.schema();
        let gi = schema.index_of(column).with_context(|| format!("no geometry column {column:?}"))?;
        let geoms =
            geoarrow_array::array::from_arrow_array(batch.column(gi).as_ref(), schema.field(gi)).map_err(|e| anyhow!("geometry column {column:?}: {e}"))?;
        // Any encoding (WKB, or GeoArrow's native ones) read through WKB.
        let wkb = geoarrow_array::cast::to_wkb::<i32>(geoms.as_ref()).map_err(|e| anyhow!("geometry column {column:?}: {e}"))?;
        let opts = arrow_cast::display::FormatOptions::default();
        let props: Vec<(String, &dyn Array, arrow_cast::display::ArrayFormatter)> = schema
            .fields()
            .iter()
            .enumerate()
            .filter(|(i, f)| *i != gi && Some(f.name()) != read.covering.as_ref())
            .map(|(i, f)| {
                let a = batch.column(i).as_ref();
                Ok((f.name().clone(), a, arrow_cast::display::ArrayFormatter::try_new(a, &opts)?))
            })
            .collect::<Result<_, arrow_schema::ArrowError>>()?;
        for row in 0..batch.num_rows() {
            let geometry = if wkb.is_null(row) {
                Json::Null
            } else {
                let g = wkb.value(row).map_err(|e| anyhow!("row {}: geometry: {e}", features.len()))?;
                geometry(&g, 0).with_context(|| format!("row {}: geometry", features.len()))?
            };
            if let Some(b) = keep
                && !extent(&geometry).is_some_and(|e| e[0] <= b[2] && e[2] >= b[0] && e[1] <= b[3] && e[3] >= b[1])
            {
                continue;
            }
            let mut p = Map::new();
            for (name, a, fmt) in &props {
                p.insert(name.clone(), property(*a, fmt, row));
            }
            features.push(json!({"type": "Feature", "properties": p, "geometry": geometry}));
        }
    }
    Ok(json!({"type": "FeatureCollection", "features": features}))
}

/// A column's value as a property: numbers, text and booleans as themselves; binary as
/// nothing (a property can't show bytes); anything else (dates, decimals, lists, ...) as
/// Arrow writes it as text.
fn property(a: &dyn Array, fmt: &arrow_cast::display::ArrayFormatter, row: usize) -> Json {
    if a.is_null(row) {
        return Json::Null;
    }
    use arrow_array::types::*;
    match a.data_type() {
        DataType::Boolean => json!(a.as_boolean().value(row)),
        DataType::Int8 => json!(a.as_primitive::<Int8Type>().value(row)),
        DataType::Int16 => json!(a.as_primitive::<Int16Type>().value(row)),
        DataType::Int32 => json!(a.as_primitive::<Int32Type>().value(row)),
        DataType::Int64 => json!(a.as_primitive::<Int64Type>().value(row)),
        DataType::UInt8 => json!(a.as_primitive::<UInt8Type>().value(row)),
        DataType::UInt16 => json!(a.as_primitive::<UInt16Type>().value(row)),
        DataType::UInt32 => json!(a.as_primitive::<UInt32Type>().value(row)),
        DataType::UInt64 => json!(a.as_primitive::<UInt64Type>().value(row)),
        DataType::Float32 => json!(a.as_primitive::<Float32Type>().value(row)),
        DataType::Float64 => json!(a.as_primitive::<Float64Type>().value(row)),
        DataType::Binary | DataType::LargeBinary | DataType::BinaryView | DataType::FixedSizeBinary(_) => Json::Null,
        _ => Json::String(fmt.value(row).to_string()),
    }
}

/// Refuse coordinates that aren't lon/lat. A missing `crs` is GeoParquet's default, OGC:CRS84;
/// an explicit null means "unknown". Any geographic system is read as lon/lat (NAD83, which
/// the Census Bureau uses, is within a meter or two of WGS84 in the US); projected ones
/// (meters east and north) aren't.
fn check_crs(crs: &Json, given: bool) -> Result<()> {
    if !given {
        return Ok(());
    }
    let id = |c: &Json| -> Option<(String, String)> {
        let id = &c["id"];
        Some((
            id["authority"].as_str()?.to_ascii_uppercase(),
            match &id["code"] {
                Json::String(s) => s.to_ascii_uppercase(),
                n => n.to_string(),
            },
        ))
    };
    match crs {
        Json::Null => bail!("GeoParquet geometry with an unknown coordinate system (crs: null); only lon/lat is read"),
        Json::String(s) if matches!(s.to_ascii_uppercase().as_str(), "OGC:CRS84" | "EPSG:4326" | "EPSG:4269") => Ok(()),
        // WKT: GEOGCRS["NAD83", ...] (older files give that in place of PROJJSON).
        Json::String(s) if ["GEOGCRS[", "GEOGCS[", "GEOGRAPHICCRS["].iter().any(|k| s.trim_start().to_ascii_uppercase().starts_with(k)) => Ok(()),
        // Before GeoParquet 1.0 the PROJJSON came as a string.
        Json::String(s) if s.trim_start().starts_with('{') => check_crs(&serde_json::from_str(s).context("crs isn't PROJJSON")?, true),
        // PROJJSON of a geographic system.
        c if c["type"] == "GeographicCRS" => Ok(()),
        c => match id(c) {
            Some((a, code)) if (a == "EPSG" && code == "4326") || (a == "OGC" && code == "CRS84") => Ok(()),
            _ => {
                let name = c["name"].as_str().map(str::to_string).or_else(|| id(c).map(|(a, n)| format!("{a}:{n}"))).unwrap_or_else(|| c.to_string());
                bail!("GeoParquet geometry in {name}; only lon/lat (OGC:CRS84 / EPSG:4326) is read for now")
            }
        },
    }
}

// ---- geometry ----

/// A geometry (WKB, as the `wkb` crate reads it) as GeoJSON. Z and M are dropped; an empty
/// point is null.
fn geometry(g: &impl GeometryTrait<T = f64>, depth: u32) -> Result<Json> {
    if depth > 32 {
        bail!("geometry nested too deeply");
    }
    Ok(match g.as_type() {
        GeometryType::Point(p) => match p.coord() {
            Some(c) if !c.x().is_nan() => json!({"type": "Point", "coordinates": xy(&c)}),
            _ => Json::Null,
        },
        GeometryType::LineString(l) => json!({"type": "LineString", "coordinates": line(l)}),
        GeometryType::Polygon(p) => json!({"type": "Polygon", "coordinates": rings(p)}),
        GeometryType::MultiPoint(m) => json!({"type": "MultiPoint", "coordinates": m.points().filter_map(|p| p.coord().map(|c| xy(&c))).collect::<Vec<_>>()}),
        GeometryType::MultiLineString(m) => json!({"type": "MultiLineString", "coordinates": m.line_strings().map(|l| line(&l)).collect::<Vec<_>>()}),
        GeometryType::MultiPolygon(m) => json!({"type": "MultiPolygon", "coordinates": m.polygons().map(|p| rings(&p)).collect::<Vec<_>>()}),
        GeometryType::GeometryCollection(c) => {
            json!({"type": "GeometryCollection", "geometries": c.geometries().map(|g| geometry(&g, depth + 1)).collect::<Result<Vec<_>>>()?})
        }
        _ => bail!("geometry type isn't read (rectangles, triangles and lines aren't)"),
    })
}

/// A GeoJSON geometry's extent: west, south, east, north (None when empty).
fn extent(g: &Json) -> Option<Bbox> {
    fn walk(v: &Json, b: &mut Option<Bbox>) {
        match v.as_array() {
            Some(a) if a.len() >= 2 && a[0].is_number() => {
                let (x, y) = (a[0].as_f64().unwrap_or(f64::NAN), a[1].as_f64().unwrap_or(f64::NAN));
                let e = b.get_or_insert([x, y, x, y]);
                *e = [e[0].min(x), e[1].min(y), e[2].max(x), e[3].max(y)];
            }
            Some(a) => a.iter().for_each(|x| walk(x, b)),
            None => {}
        }
    }
    let mut b = None;
    walk(&g["coordinates"], &mut b);
    for c in g["geometries"].as_array().into_iter().flatten() {
        if let Some(e) = extent(c) {
            let x = b.get_or_insert(e);
            *x = [x[0].min(e[0]), x[1].min(e[1]), x[2].max(e[2]), x[3].max(e[3])];
        }
    }
    b
}

fn xy(c: &impl CoordTrait<T = f64>) -> Json {
    json!([c.x(), c.y()])
}

fn line(l: &impl LineStringTrait<T = f64>) -> Json {
    l.coords().map(|c| xy(&c)).collect()
}

fn rings(p: &impl PolygonTrait<T = f64>) -> Json {
    p.exterior().into_iter().map(|r| line(&r)).chain(p.interiors().map(|r| line(&r))).collect()
}

// ---- HTTP range reads ----

/// Bytes of remote GeoParquet downloaded so far (all reads), for measuring.
static FETCHED: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Bytes of remote GeoParquet downloaded so far by this process.
#[doc(hidden)]
pub fn bytes_fetched() -> u64 {
    FETCHED.load(std::sync::atomic::Ordering::Relaxed)
}

/// Default for [`set_cache_limit`].
pub const DEFAULT_CACHE_LIMIT: u64 = 2 << 30;

static CACHE_LIMIT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(DEFAULT_CACHE_LIMIT);

/// How much disk fetched GeoParquet ranges (footers and chunks of remote files) may take;
/// past it the least recently used go. 0 keeps none. Default [`DEFAULT_CACHE_LIMIT`].
pub fn set_cache_limit(bytes: u64) {
    CACHE_LIMIT.store(bytes, std::sync::atomic::Ordering::Relaxed);
}

/// The limit set with [`set_cache_limit`].
pub fn cache_limit() -> u64 {
    CACHE_LIMIT.load(std::sync::atomic::Ordering::Relaxed)
}

/// Where the cache lives (tests point it elsewhere).
static CACHE_ROOT: std::sync::OnceLock<std::sync::Mutex<Option<std::path::PathBuf>>> = std::sync::OnceLock::new();

/// The range cache file: `~/.cache/mapterm/geoparquet.sqlite`.
fn cache_file() -> std::path::PathBuf {
    let over = CACHE_ROOT.get_or_init(Default::default).lock().unwrap_or_else(|e| e.into_inner()).clone();
    over.unwrap_or_else(crate::source::cache_root).join("geoparquet.sqlite")
}

/// The range store, if it can be opened.
fn ranges() -> Option<Arc<crate::tilecache::RangeCache>> {
    crate::tilecache::RangeCache::at(&cache_file())
}

/// A file's key in the range cache: by URL and ETag, so a new version of the file starts
/// empty. None without an ETag, or with the cache off.
fn cache_key(url: &str, etag: Option<&str>) -> Option<String> {
    let etag = etag?;
    (cache_limit() > 0).then(|| crate::source::hash(&format!("{url}\n{etag}")))
}

/// Large ranges are fetched in pieces of this size, at once (see [`HttpReader::range`]).
const PIECE: u64 = 512 << 10;

/// Ranges closer than this are read in one request (the bytes between are cheaper than
/// another round trip). Small, so columns skipped by [`projection`] aren't fetched anyway.
const MERGE_GAP: u64 = 64 << 10;

/// A remote file read with HTTP range requests.
struct HttpReader {
    client: reqwest::Client,
    url: String,
    len: u64,
    /// The file's version (ETag), if the server gives one.
    etag: Option<String>,
    /// The key its fetched ranges are kept under: URL and ETag, so a changed file never
    /// serves old bytes. None without an ETag (no way to tell a change) or with the cache off.
    cache: Option<String>,
}

impl HttpReader {
    async fn open(url: &str) -> Result<HttpReader> {
        let client = crate::source::http_client();
        let r = client.head(url).send().await.with_context(|| format!("{url}: HEAD"))?;
        if !r.status().is_success() {
            bail!("{url}: HTTP {}", r.status());
        }
        let len = r
            .headers()
            .get(reqwest::header::CONTENT_LENGTH)
            .and_then(|v| v.to_str().ok()?.parse().ok())
            .with_context(|| format!("{url}: no Content-Length, so it can't be read in parts"))?;
        let etag = r.headers().get(reqwest::header::ETAG).and_then(|v| v.to_str().ok()).map(str::to_string);
        Ok(HttpReader { client, url: url.to_string(), len, cache: cache_key(url, etag.as_deref()), etag })
    }

    /// The file's version (ETag), for readers made later with [`HttpReader::known`].
    fn etag(&self) -> Option<String> {
        self.etag.clone()
    }

    /// A reader for a file whose length is known (no HEAD request).
    fn known(client: reqwest::Client, url: &str, len: u64, etag: Option<&str>) -> HttpReader {
        HttpReader { client, url: url.to_string(), len, cache: cache_key(url, etag), etag: etag.map(str::to_string) }
    }

    /// Bytes `range`. A large range is fetched as [`PIECE`]-sized pieces at once: one
    /// connection to an object store manages about 1 MB/s from afar, several manage several.
    async fn range(&self, range: Range<u64>) -> parquet::errors::Result<Bytes> {
        let store = self.cache.as_ref().and_then(|_| ranges());
        if let (Some(key), Some(st)) = (&self.cache, &store)
            && let Some(b) = st.get(key, range.start, range.end)
            && b.len() as u64 == range.end - range.start
        {
            return Ok(Bytes::from(b));
        }
        let b = self.fetch(range.clone()).await?;
        if let (Some(key), Some(st)) = (&self.cache, &store) {
            st.put(key, range.start, range.end, &b, cache_limit());
        }
        Ok(b)
    }

    /// Bytes `range` from the network (see [`HttpReader::range`]).
    async fn fetch(&self, range: Range<u64>) -> parquet::errors::Result<Bytes> {
        if range.end - range.start <= 2 * PIECE {
            return self.one(range).await;
        }
        let pieces: Vec<Range<u64>> = (range.start..range.end).step_by(PIECE as usize).map(|s| s..(s + PIECE).min(range.end)).collect();
        let parts = futures::future::try_join_all(pieces.into_iter().map(|r| self.one(r))).await?;
        let mut out = bytes::BytesMut::with_capacity((range.end - range.start) as usize);
        for p in parts {
            out.extend_from_slice(&p);
        }
        Ok(out.freeze())
    }

    /// One range request.
    async fn one(&self, range: Range<u64>) -> parquet::errors::Result<Bytes> {
        let err = |e: String| parquet::errors::ParquetError::External(e.into());
        if range.start >= range.end {
            return Ok(Bytes::new());
        }
        let r = self
            .client
            .get(&self.url)
            .header(reqwest::header::RANGE, format!("bytes={}-{}", range.start, range.end - 1))
            .send()
            .await
            .map_err(|e| err(format!("{}: {e}", self.url)))?;
        if r.status() != reqwest::StatusCode::PARTIAL_CONTENT {
            return Err(err(format!("{}: range request answered HTTP {} (the server must support ranges)", self.url, r.status())));
        }
        let b = r.bytes().await.map_err(|e| err(format!("{}: {e}", self.url)))?;
        if b.len() as u64 != range.end - range.start {
            return Err(err(format!("{}: asked for {} bytes, got {}", self.url, range.end - range.start, b.len())));
        }
        FETCHED.fetch_add(b.len() as u64, std::sync::atomic::Ordering::Relaxed);
        Ok(b)
    }
}

impl AsyncFileReader for HttpReader {
    fn get_bytes(&mut self, range: Range<u64>) -> BoxFuture<'_, parquet::errors::Result<Bytes>> {
        async move { self.range(range).await }.boxed()
    }

    /// A chunk's columns lie next to each other: ranges less than [`MERGE_GAP`] apart are
    /// fetched as one request, and the requests run at once (parquet would ask for each
    /// column in turn).
    fn get_byte_ranges(&mut self, ranges: Vec<Range<u64>>) -> BoxFuture<'_, parquet::errors::Result<Vec<Bytes>>> {
        async move {
            let mut order: Vec<usize> = (0..ranges.len()).collect();
            order.sort_by_key(|&i| ranges[i].start);
            let mut merged: Vec<Range<u64>> = Vec::new();
            for &i in &order {
                let r = &ranges[i];
                match merged.last_mut() {
                    Some(m) if r.start <= m.end + MERGE_GAP => m.end = m.end.max(r.end),
                    _ => merged.push(r.clone()),
                }
            }
            let fetched = futures::future::try_join_all(merged.iter().map(|m| self.range(m.clone()))).await?;
            Ok(ranges
                .iter()
                .map(|r| {
                    let k = merged.iter().position(|m| m.start <= r.start && r.end <= m.end).expect("covered");
                    let base = merged[k].start;
                    fetched[k].slice((r.start - base) as usize..(r.end - base) as usize)
                })
                .collect())
        }
        .boxed()
    }

    fn get_metadata<'a>(
        &'a mut self,
        _options: Option<&'a parquet::arrow::arrow_reader::ArrowReaderOptions>,
    ) -> BoxFuture<'a, parquet::errors::Result<Arc<ParquetMetaData>>> {
        async move {
            let len = self.len;
            // The footer and usually the whole metadata in one request (Overture's run ~0.7 MB).
            let meta = ParquetMetaDataReader::new().with_prefetch_hint(Some(1 << 20)).load_and_finish(&mut *self, len).await?;
            Ok(Arc::new(meta))
        }
        .boxed()
    }
}

// ---- datasets loaded as the map moves ----

/// A GeoParquet dataset read a chunk at a time while the map moves: one file at a URL, or the
/// files of a STAC collection (as Overture publishes them). Each file's footer is read the
/// first time the view touches the file's box; then the chunks (row groups) under the view
/// are read, nearest the center first, each with HTTP range requests.
///
/// The work comes as [`Job`]s: [`Dataset::wanted`] lists them for a view, [`Dataset::run`]
/// gives a future that does one (no borrow of the dataset, so several run at once), and
/// [`Dataset::apply`] takes its result in, returning a loaded chunk's features to add to the
/// map ([`crate::Map::add_part`]).
pub struct Dataset {
    /// A short name (the collection's id, or the file name).
    pub name: String,
    files: Vec<DFile>,
    client: reqwest::Client,
    /// Below this zoom nothing is loaded (a view would cover too many chunks).
    pub min_zoom: f64,
    /// Chunks loaded, with their feature counts.
    loaded: std::collections::HashMap<(usize, usize), usize>,
    /// What its index is saved as, where that isn't the spec it was opened with (a short
    /// name's collection, in the latest release).
    index: Option<String>,
}

struct DFile {
    /// Its STAC item (for a collection).
    item: Option<String>,
    /// The item is still to be read, for the file's URL and box.
    unread: bool,
    url: Option<String>,
    /// Lon/lat box (the whole world until known).
    bbox: Bbox,
    /// Once read: the footer (metadata, the geometry column, the covering column, each
    /// chunk's box), or for a Microsoft tile, its pieces on disk.
    meta: Option<Meta>,
    /// A Microsoft footprints tile (zoom, x, y): read whole and split into pieces.
    tile: Option<(u8, u32, u32)>,
    len: u64,
    /// Its version (ETag), keying its cached ranges.
    etag: Option<String>,
    /// A job for it failed: not asked for again.
    failed: bool,
}

#[derive(Clone)]
enum Meta {
    Parquet(FileMeta),
    /// A Microsoft tile split on disk: its directory, each piece's box, and which hold
    /// buildings.
    Pieces {
        dir: std::path::PathBuf,
        groups: Vec<Bbox>,
        have: Vec<bool>,
    },
}

impl Meta {
    /// Each chunk's (or piece's) box, and whether it has anything to load.
    fn chunks(&self) -> impl Iterator<Item = (usize, &Bbox)> {
        let (groups, have): (&Vec<Bbox>, Option<&Vec<bool>>) = match self {
            Meta::Parquet(m) => (&m.groups, None),
            Meta::Pieces { groups, have, .. } => (groups, Some(have)),
        };
        groups.iter().enumerate().filter(move |(g, _)| have.is_none_or(|h| h.get(*g).copied().unwrap_or(false)))
    }

    fn group(&self, g: usize) -> Option<&Bbox> {
        match self {
            Meta::Parquet(m) => m.groups.get(g),
            Meta::Pieces { groups, .. } => groups.get(g),
        }
    }
}

#[derive(Clone)]
struct FileMeta {
    arrow: parquet::arrow::arrow_reader::ArrowReaderMetadata,
    read: Arc<Read>,
    groups: Vec<Bbox>,
}

/// Work for a [`Dataset`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Job {
    /// Read file `.0`'s STAC item (for its URL and box).
    Item(usize),
    /// Read file `.0`'s footer.
    Footer(usize),
    /// Read chunk (row group) `.1` of file `.0`.
    Chunk(usize, usize),
}

/// What a [`Job`] produced, for [`Dataset::apply`].
pub struct Done(Job, Result<Output>);

impl Done {
    /// The job this is the result of.
    pub fn job(&self) -> Job {
        self.0
    }
}

enum Output {
    Item { url: String, bbox: Bbox },
    Footer { len: u64, etag: Option<String>, meta: Meta, bbox: Option<Bbox> },
    Chunk(Vec<crate::geojson::Feature>),
}

/// Most STAC items a collection may list.
const MAX_ITEMS: usize = 20_000;

fn overlaps(a: &Bbox, b: &Bbox) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

impl Dataset {
    /// A dataset from `spec`: a GeoParquet file URL, or a STAC collection's URL (a
    /// `collection.json` whose items have a Parquet asset).
    pub async fn open(spec: &str) -> Result<Dataset> {
        if !crate::overture::is_spec(spec) {
            return Self::open_url(spec).await;
        }
        // An Overture short name: the latest release's collection, or if the catalog can't be
        // read, the same files in its bucket.
        let url = crate::overture::collection_url(spec).await;
        let opened = match &url {
            Ok(u) => Self::open_url(u).await,
            Err(e) => Err(anyhow::anyhow!("{e:#}")),
        };
        let (mut ds, index) = match opened {
            Ok(ds) => (ds, url?),
            Err(e) => {
                let files = crate::overture::bucket_files(spec).await.map_err(|b| anyhow::anyhow!("{e:#}; and {b:#}"))?;
                let index = files[0].rsplit_once('/').map_or(files[0].as_str(), |(dir, _)| dir).to_string();
                let ds = match fresh_index(&index) {
                    Some((name, rows)) => Self::indexed(name, rows),
                    None => Self::listed(spec.to_ascii_lowercase(), files, &index),
                };
                (ds, index)
            }
        };
        ds.index = Some(index);
        Ok(ds)
    }

    /// A dataset of `items` (STAC items or Parquet files) to read, but those in the index saved
    /// as `index`.
    fn listed(name: String, items: Vec<String>, index: &str) -> Dataset {
        // Item boxes are cached on disk (a release doesn't change); until then, the world.
        let cached = load_items_cache(index);
        let world = [-180.0, -90.0, 180.0, 90.0];
        let files = items
            .into_iter()
            .map(|item| match cached.get(&item) {
                Some((url, bbox)) => {
                    DFile { url: Some(url.clone()), bbox: *bbox, item: Some(item), unread: false, meta: None, tile: None, len: 0, etag: None, failed: false }
                }
                None => DFile { item: Some(item), unread: true, url: None, bbox: world, meta: None, tile: None, len: 0, etag: None, failed: false },
            })
            .collect();
        Dataset { name, files, client: crate::source::http_client(), min_zoom: 14.0, loaded: Default::default(), index: None }
    }

    /// A dataset from its saved index.
    fn indexed(name: String, rows: Vec<IndexRow>) -> Dataset {
        let files = rows
            .into_iter()
            .map(|(item, url, bbox)| DFile { url: Some(url), bbox, item: Some(item), unread: false, meta: None, tile: None, len: 0, etag: None, failed: false })
            .collect();
        Dataset { name, files, client: crate::source::http_client(), min_zoom: 14.0, loaded: Default::default(), index: None }
    }

    async fn open_url(spec: &str) -> Result<Dataset> {
        let client = crate::source::http_client();
        let world = [-180.0, -90.0, 180.0, 90.0];
        let path = spec.split(['?', '#']).next().unwrap_or(spec).to_ascii_lowercase();
        if crate::msbuildings::is_spec(spec) {
            let url = crate::msbuildings::index_url(spec).await;
            let csv = crate::msbuildings::index(&url).await?;
            let tiles = crate::msbuildings::parse_index(&csv).with_context(|| url.clone())?;
            let files = tiles
                .into_iter()
                .map(|t| {
                    let tile = crate::msbuildings::quadkey_tile(&t.quadkey).expect("checked when parsed");
                    DFile {
                        item: None,
                        unread: false,
                        url: Some(t.url),
                        bbox: crate::msbuildings::tile_bbox(tile.0, tile.1, tile.2),
                        meta: None,
                        tile: Some(tile),
                        len: 0,
                        etag: None,
                        failed: false,
                    }
                })
                .collect();
            return Ok(Dataset { name: "microsoft-buildings".into(), files, client, min_zoom: 14.0, loaded: Default::default(), index: None });
        }
        if path.ends_with(".parquet") || path.ends_with(".geoparquet") {
            let file = spec.split(['?', '#']).next().unwrap_or(spec).rsplit('/').next().unwrap_or(spec);
            let name = file.split('.').next().unwrap_or(file).to_string();
            let f = DFile { item: None, unread: false, url: Some(spec.to_string()), bbox: world, meta: None, tile: None, len: 0, etag: None, failed: false };
            return Ok(Dataset { name, files: vec![f], client, min_zoom: 14.0, loaded: Default::default(), index: None });
        }
        // A collection read within the week: its saved index, without fetching anything.
        if let Some((name, rows)) = fresh_index(spec) {
            return Ok(Self::indexed(name, rows));
        }
        let doc = get_json(&client, spec).await?;
        if doc["type"] != "Collection" {
            bail!("{spec}: not a GeoParquet file or a STAC collection");
        }
        let items: Vec<String> = doc["links"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|l| l["rel"] == "item")
            .filter_map(|l| l["href"].as_str())
            .map(|h| resolve(spec, h))
            .take(MAX_ITEMS + 1)
            .collect();
        if items.is_empty() {
            bail!("{spec}: a STAC collection without item links");
        }
        if items.len() > MAX_ITEMS {
            bail!("{spec}: more than {MAX_ITEMS} items");
        }
        let name = doc["id"].as_str().unwrap_or("dataset").to_string();
        Ok(Self::listed(name, items, spec))
    }

    /// The jobs for a view (lon/lat box, with its center), nearest first. Empty below
    /// [`Dataset::min_zoom`]. Item jobs come first: until they're done, the files' boxes
    /// aren't known.
    pub fn wanted(&self, view: Bbox, zoom: f64) -> Vec<Job> {
        if zoom < self.min_zoom {
            return Vec::new();
        }
        let (cx, cy) = ((view[0] + view[2]) / 2.0, (view[1] + view[3]) / 2.0);
        let dist = |b: &Bbox| ((b[0] + b[2]) / 2.0 - cx).hypot((b[1] + b[3]) / 2.0 - cy);
        let unknown_items: Vec<Job> = self.files.iter().enumerate().filter(|(_, f)| f.unread && !f.failed).map(|(i, _)| Job::Item(i)).collect();
        let mut jobs: Vec<(f64, Job)> = Vec::new();
        for (i, f) in self.files.iter().enumerate() {
            if f.failed || f.unread || !overlaps(&f.bbox, &view) {
                continue;
            }
            match &f.meta {
                None => jobs.push((dist(&f.bbox), Job::Footer(i))),
                Some(m) => {
                    for (g, b) in m.chunks() {
                        if overlaps(b, &view) && !self.loaded.contains_key(&(i, g)) {
                            jobs.push((dist(b), Job::Chunk(i, g)));
                        }
                    }
                }
            }
        }
        jobs.sort_by(|a, b| a.0.total_cmp(&b.0));
        unknown_items.into_iter().chain(jobs.into_iter().map(|(_, j)| j)).collect()
    }

    /// A future that does `job`, independent of the dataset.
    pub fn run(&self, job: Job) -> impl std::future::Future<Output = Done> + Send + 'static {
        let client = self.client.clone();
        let f = self.files.get(match job {
            Job::Item(i) | Job::Footer(i) | Job::Chunk(i, _) => i,
        });
        let (item, url, len, meta, tile, etag) = match f {
            Some(f) => (f.item.clone(), f.url.clone(), f.len, f.meta.clone(), f.tile, f.etag.clone()),
            None => (None, None, 0, None, None, None),
        };
        async move {
            let out = async {
                match job {
                    Job::Item(_) => {
                        let item = item.context("no item")?;
                        // A file listed without a STAC item: its box is in the file.
                        if item.ends_with(".parquet") {
                            let bbox = tail_bbox(&client, &item).await?.unwrap_or([-180.0, -90.0, 180.0, 90.0]);
                            return Ok(Output::Item { url: item, bbox });
                        }
                        let doc = get_json(&client, &item).await?;
                        let url = parquet_asset(&doc).with_context(|| format!("{item}: no https Parquet asset"))?;
                        let b = &doc["bbox"];
                        let bbox = [0, 1, 2, 3].map(|k| b[k].as_f64().unwrap_or(f64::NAN));
                        let bbox = if bbox.iter().all(|v| v.is_finite()) { bbox } else { [-180.0, -90.0, 180.0, 90.0] };
                        Ok(Output::Item { url: resolve(&item, &url), bbox })
                    }
                    Job::Footer(_) if tile.is_some() => {
                        let (url, tile) = (url.context("no URL")?, tile.expect("checked"));
                        let dir = crate::msbuildings::tile_dir(&url);
                        let have = match crate::msbuildings::split_done(&dir) {
                            Some(h) => h,
                            None => {
                                let gz = dir.with_extension("download");
                                download(&client, &url, &gz).await?;
                                let (gz2, dir2) = (gz.clone(), dir.clone());
                                let have = tokio::task::spawn_blocking(move || {
                                    let have = crate::msbuildings::split(&gz2, &dir2, tile)?;
                                    // Keep the cache under its limit (not this tile).
                                    crate::msbuildings::trim_cache(&dir2)?;
                                    anyhow::Ok(have)
                                })
                                .await??;
                                let _ = std::fs::remove_file(&gz);
                                have
                            }
                        };
                        crate::msbuildings::touch(&dir);
                        let groups = crate::msbuildings::piece_boxes(tile.0, tile.1, tile.2);
                        Ok(Output::Footer { len: 0, etag: None, meta: Meta::Pieces { dir, groups, have }, bbox: None })
                    }
                    Job::Footer(_) => {
                        let url = url.context("no URL")?;
                        let mut reader = HttpReader::open(&url).await?;
                        let (len, etag) = (reader.len, reader.etag());
                        let arrow = parquet::arrow::arrow_reader::ArrowReaderMetadata::load_async(&mut reader, Default::default()).await?;
                        let (meta, bbox) = file_meta(arrow)?;
                        Ok(Output::Footer { len, etag, meta: Meta::Parquet(meta), bbox })
                    }
                    Job::Chunk(_, g) if matches!(meta, Some(Meta::Pieces { .. })) => {
                        let Some(Meta::Pieces { dir, .. }) = meta else { unreachable!() };
                        let features = tokio::task::spawn_blocking(move || {
                            crate::msbuildings::touch(&dir);
                            crate::msbuildings::read_piece(&dir, g)
                        })
                        .await??;
                        Ok(Output::Chunk(features))
                    }
                    Job::Chunk(_, g) => {
                        let (url, m) = (url.context("no URL")?, meta.context("footer not read")?);
                        let Meta::Parquet(m) = m else { bail!("not a GeoParquet file") };
                        let reader = HttpReader::known(client, &url, len, etag.as_deref());
                        let builder = ParquetRecordBatchStreamBuilder::new_with_metadata(reader, m.arrow.clone()).with_row_groups(vec![g]);
                        let (geo, _) = geo_metadata(builder.metadata().file_metadata())?;
                        let schema = builder.geoarrow_schema(&geo, false, Default::default()).map_err(|e| anyhow!("GeoParquet schema: {e}"))?;
                        let (mask, cols) = projection(builder.metadata(), &[g], &geo.primary_column, m.read.covering.as_deref());
                        let schema = Arc::new(schema.project(&cols)?);
                        let builder = builder.with_projection(mask);
                        let stream = GeoParquetRecordBatchStream::try_new(builder.build()?, schema)?;
                        let batches: Vec<RecordBatch> = stream.try_collect().await?;
                        let doc = collect(&batches, &m.read)?;
                        Ok(Output::Chunk(crate::geojson::features(&doc)?.0))
                    }
                }
            }
            .await;
            Done(job, out)
        }
    }

    /// Take a job's result in. A loaded chunk comes back as (its key for
    /// [`crate::Map::add_part`], its features); a failed job's error comes back so it can
    /// be shown (that file isn't asked for again).
    pub fn apply(&mut self, done: Done) -> Result<Option<(u64, Vec<crate::geojson::Feature>)>> {
        let Done(job, out) = done;
        let i = match job {
            Job::Item(i) | Job::Footer(i) | Job::Chunk(i, _) => i,
        };
        let Some(f) = self.files.get_mut(i) else { return Ok(None) };
        let out = match out {
            Ok(o) => o,
            // A tile's pieces were removed to keep the cache under its limit: split it again.
            Err(_) if matches!(&f.meta, Some(Meta::Pieces { dir, .. }) if crate::msbuildings::split_done(dir).is_none()) => {
                f.meta = None;
                self.loaded.retain(|(fi, _), _| *fi != i);
                return Ok(None);
            }
            Err(e) => {
                f.failed = true;
                return Err(e);
            }
        };
        match out {
            Output::Item { url, bbox } => {
                f.unread = false;
                f.url = Some(url);
                f.bbox = bbox;
                Ok(None)
            }
            Output::Footer { len, etag, meta, bbox } => {
                f.len = len;
                f.etag = etag;
                if let Some(b) = bbox {
                    f.bbox = b;
                }
                f.meta = Some(meta);
                Ok(None)
            }
            Output::Chunk(features) => {
                let Job::Chunk(_, g) = job else { return Ok(None) };
                self.loaded.insert((i, g), features.len());
                Ok(Some((key(i, g), features)))
            }
        }
    }

    /// Chunks to drop to stay under `budget` features: the farthest from `view` first, never
    /// one that overlaps it. Their keys, for [`crate::Map::remove_part`].
    pub fn evict(&mut self, view: Bbox, budget: usize) -> Vec<u64> {
        let mut total: usize = self.loaded.values().sum();
        if total <= budget {
            return Vec::new();
        }
        let (cx, cy) = ((view[0] + view[2]) / 2.0, (view[1] + view[3]) / 2.0);
        let mut far: Vec<(f64, (usize, usize), usize)> = self
            .loaded
            .iter()
            .filter_map(|(&(i, g), &n)| {
                let b = self.files[i].meta.as_ref()?.group(g)?;
                (!overlaps(b, &view)).then(|| (((b[0] + b[2]) / 2.0 - cx).hypot((b[1] + b[3]) / 2.0 - cy), (i, g), n))
            })
            .collect();
        far.sort_by(|a, b| b.0.total_cmp(&a.0));
        let mut out = Vec::new();
        for (_, (i, g), n) in far {
            if total <= budget {
                break;
            }
            self.loaded.remove(&(i, g));
            total -= n;
            out.push(key(i, g));
        }
        out
    }

    /// Features loaded now.
    pub fn features_loaded(&self) -> usize {
        self.loaded.values().sum()
    }

    /// STAC items still to be read.
    pub fn items_unread(&self) -> usize {
        self.files.iter().filter(|f| f.unread && !f.failed).count()
    }

    /// Save the item index (each item's Parquet URL and box) once every item is read, so the
    /// next start of this collection needn't read them again.
    pub fn save_index(&self, spec: &str) {
        // (One that failed is still unread: an index without it would hide it for a week.)
        if self.files.iter().all(|f| f.item.is_none()) || self.files.iter().any(|f| f.unread) {
            return;
        }
        let spec = self.index.as_deref().unwrap_or(spec);
        let rows: Vec<Json> =
            self.files.iter().filter(|f| !f.unread).filter_map(|f| Some(json!({"item": f.item.as_ref()?, "url": f.url.as_ref()?, "bbox": f.bbox}))).collect();
        let path = items_cache_path(spec);
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(path, serde_json::to_vec(&json!({"id": self.name, "files": rows})).unwrap_or_default());
    }
}

/// A chunk's key: file and row group in one number.
fn key(file: usize, group: usize) -> u64 {
    ((file as u64) << 24) | group as u64
}

/// A footer's metadata, the reading plan, each chunk's box, and the file's box.
fn file_meta(arrow: parquet::arrow::arrow_reader::ArrowReaderMetadata) -> Result<(FileMeta, Option<Bbox>)> {
    let (geo, raw) = geo_metadata(arrow.metadata().file_metadata())?;
    let gm = geoparquet::reader::GeoParquetReaderMetadata::new(arrow.clone(), geo);
    let geo = gm.geo_metadata();
    let col = &raw["columns"][&geo.primary_column];
    check_crs(&col["crs"], col.get("crs").is_some())?;
    let file_bbox = gm.file_bbox(None).ok().flatten().filter(|b| b.len() >= 4).map(|b| [b[0], b[1], b[2], b[3]]);
    let all = file_bbox.unwrap_or([-180.0, -90.0, 180.0, 90.0]);
    let groups = (0..gm.num_row_groups())
        .map(|g| match gm.row_group_bounds(g, None) {
            Ok(Some(r)) => [r.min().x, r.min().y, r.max().x, r.max().y],
            _ => all,
        })
        .collect();
    let covering = col["covering"]["bbox"]["xmin"][0].as_str().map(str::to_string);
    let read = Arc::new(Read { column: geo.primary_column.clone(), keep: None, covering });
    Ok((FileMeta { arrow, read, groups }, file_bbox))
}

/// How much of a file's end is read for its box: the file's own metadata comes last in the
/// footer, after that of its chunks (up to megabytes).
const TAIL: u64 = 16 << 10;

/// The lon/lat box a remote GeoParquet file gives for itself, from its last bytes alone (None:
/// not in them). Tried a few times, as one file missed leaves a hole in the map.
async fn tail_bbox(client: &reqwest::Client, url: &str) -> Result<Option<Bbox>> {
    let mut tries = 0;
    loop {
        let got = async {
            let r = client.get(url).header(reqwest::header::RANGE, format!("bytes=-{TAIL}")).send().await?.error_for_status()?;
            anyhow::ensure!(r.status() == reqwest::StatusCode::PARTIAL_CONTENT, "the server must support ranges");
            Ok(r.bytes().await?)
        };
        match got.await {
            Ok(b) => {
                FETCHED.fetch_add(b.len() as u64, std::sync::atomic::Ordering::Relaxed);
                return Ok(bbox_in(&b));
            }
            Err(e) if tries == 2 => return Err(e.context(url.to_string())),
            Err(_) => {
                tries += 1;
                tokio::time::sleep(std::time::Duration::from_millis(500 * tries)).await;
            }
        }
    }
}

/// The `bbox` of the `geo` metadata (JSON) somewhere in `bytes`: four numbers, or six with
/// heights. (A covering's `bbox` is an object, not a list.)
fn bbox_in(bytes: &[u8]) -> Option<Bbox> {
    let text = String::from_utf8_lossy(bytes);
    text.match_indices("\"bbox\"").find_map(|(at, key)| {
        let list = text[at + key.len()..].trim_start().strip_prefix(':')?.trim_start().strip_prefix('[')?;
        let n: Vec<f64> = list.split_once(']')?.0.split(',').map(|x| x.trim().parse().ok()).collect::<Option<_>>()?;
        let b = match n[..] {
            [w, s, e, n] => [w, s, e, n],
            [w, s, _, e, n, _] => [w, s, e, n],
            _ => return None,
        };
        b.iter().all(|v| v.is_finite()).then_some(b)
    })
}

/// The https URL of an item's Parquet asset (preferring the first listed).
fn parquet_asset(item: &Json) -> Option<String> {
    item["assets"].as_object()?.values().find_map(|a| {
        let h = a["href"].as_str()?;
        let parquet = a["type"].as_str().is_some_and(|t| t.contains("parquet")) || h.ends_with(".parquet");
        (parquet && h.starts_with("https://")).then(|| h.to_string())
    })
}

/// `href` relative to `base`.
fn resolve(base: &str, href: &str) -> String {
    if href.contains("://") {
        return href.to_string();
    }
    let dir = base.rsplit_once('/').map_or(base, |(d, _)| d);
    let mut parts: Vec<&str> = dir.split('/').collect();
    for seg in href.split('/') {
        match seg {
            "." | "" => {}
            ".." => {
                parts.pop();
            }
            s => parts.push(s),
        }
    }
    parts.join("/")
}

/// Download `url` to `path` (through a `.part` file, so a cut download is never taken for
/// a whole one).
async fn download(client: &reqwest::Client, url: &str, path: &std::path::Path) -> Result<()> {
    use std::io::Write;
    if let Some(d) = path.parent() {
        std::fs::create_dir_all(d)?;
    }
    let part = path.with_extension("part");
    let mut r = client.get(url).send().await.with_context(|| url.to_string())?;
    if !r.status().is_success() {
        bail!("{url}: HTTP {}", r.status());
    }
    let mut f = std::io::BufWriter::new(std::fs::File::create(&part)?);
    while let Some(chunk) = r.chunk().await.with_context(|| url.to_string())? {
        FETCHED.fetch_add(chunk.len() as u64, std::sync::atomic::Ordering::Relaxed);
        f.write_all(&chunk)?;
    }
    f.flush()?;
    drop(f);
    std::fs::rename(&part, path)?;
    Ok(())
}

/// A small JSON document (STAC) from `url`.
async fn get_json(client: &reqwest::Client, url: &str) -> Result<Json> {
    let r = client.get(url).send().await.with_context(|| url.to_string())?;
    if !r.status().is_success() {
        bail!("{url}: HTTP {}", r.status());
    }
    let b = r.bytes().await.with_context(|| url.to_string())?;
    if b.len() > 32 << 20 {
        bail!("{url}: over 32 MB");
    }
    serde_json::from_slice(&b).with_context(|| format!("{url}: not JSON"))
}

/// A collection index entry: STAC item, Parquet URL, lon/lat box.
type IndexRow = (String, String, Bbox);

/// How long a saved collection index is used without looking at the collection again
/// (catalogs that add files are seen within this; `--cache-clear stac` reads them now).
const INDEX_MAX_AGE: std::time::Duration = std::time::Duration::from_secs(7 * 24 * 3600);

/// A saved index of collection `spec` younger than [`INDEX_MAX_AGE`]: its name and
/// (item, Parquet URL, box) for every item, in order.
fn fresh_index(spec: &str) -> Option<(String, Vec<IndexRow>)> {
    let path = items_cache_path(spec);
    let age = std::fs::metadata(&path).ok()?.modified().ok()?.elapsed().ok()?;
    if age > INDEX_MAX_AGE {
        return None;
    }
    let doc: Json = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
    let name = doc["id"].as_str()?.to_string();
    let rows: Vec<IndexRow> = doc["files"]
        .as_array()?
        .iter()
        .filter_map(|r| {
            let bbox = [0, 1, 2, 3].map(|k| r["bbox"][k].as_f64().unwrap_or(f64::NAN));
            bbox.iter().all(|v| v.is_finite()).then_some((r["item"].as_str()?.to_string(), r["url"].as_str()?.to_string(), bbox))
        })
        .collect();
    (!rows.is_empty()).then_some((name, rows))
}

fn items_cache_path(spec: &str) -> std::path::PathBuf {
    crate::source::cache_root().join("stac").join(format!("{}.json", crate::source::hash(spec)))
}

/// Item URL -> (Parquet URL, box), from an earlier run's index of this collection URL.
fn load_items_cache(spec: &str) -> std::collections::HashMap<String, (String, Bbox)> {
    let Ok(b) = std::fs::read(items_cache_path(spec)) else { return Default::default() };
    let Ok(doc) = serde_json::from_slice::<Json>(&b) else { return Default::default() };
    doc["files"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|r| {
            let bbox = [0, 1, 2, 3].map(|k| r["bbox"][k].as_f64().unwrap_or(f64::NAN));
            bbox.iter().all(|v| v.is_finite()).then_some((r["item"].as_str()?.to_string(), (r["url"].as_str()?.to_string(), bbox)))
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use parquet::basic::{Repetition, Type as PhysicalType};
    use parquet::data_type::{ByteArray, ByteArrayType, DoubleType};
    use parquet::file::metadata::KeyValue;
    use parquet::file::properties::WriterProperties;
    use parquet::file::writer::SerializedFileWriter;
    use parquet::schema::types::Type;

    fn le_point(x: f64, y: f64) -> Vec<u8> {
        let mut v = vec![1, 1, 0, 0, 0];
        v.extend(x.to_le_bytes());
        v.extend(y.to_le_bytes());
        v
    }

    /// A small GeoParquet file: a WKB `geometry` column, a `name` and a `height`.
    fn sample(geo: &str) -> Vec<u8> {
        let schema = Type::group_type_builder("schema")
            .with_fields(vec![
                Arc::new(Type::primitive_type_builder("geometry", PhysicalType::BYTE_ARRAY).with_repetition(Repetition::REQUIRED).build().unwrap()),
                Arc::new(
                    Type::primitive_type_builder("name", PhysicalType::BYTE_ARRAY)
                        .with_repetition(Repetition::REQUIRED)
                        .with_logical_type(Some(parquet::basic::LogicalType::String))
                        .build()
                        .unwrap(),
                ),
                Arc::new(Type::primitive_type_builder("height", PhysicalType::DOUBLE).with_repetition(Repetition::REQUIRED).build().unwrap()),
            ])
            .build()
            .unwrap();
        let props = WriterProperties::builder().set_key_value_metadata(Some(vec![KeyValue::new("geo".into(), geo.to_string())])).build();
        let mut out = Vec::new();
        let mut w = SerializedFileWriter::new(&mut out, Arc::new(schema), Arc::new(props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let geoms: Vec<ByteArray> = vec![le_point(-77.03, 38.89).into(), le_point(2.29, 48.86).into()];
        let mut c = rg.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&geoms, None, None).unwrap();
        c.close().unwrap();
        let mut c = rg.next_column().unwrap().unwrap();
        c.typed::<ByteArrayType>().write_batch(&[ByteArray::from("Mall"), ByteArray::from("Tour")], None, None).unwrap();
        c.close().unwrap();
        let mut c = rg.next_column().unwrap().unwrap();
        c.typed::<DoubleType>().write_batch(&[0.0, 330.0], None, None).unwrap();
        c.close().unwrap();
        rg.close().unwrap();
        w.close().unwrap();
        out
    }

    const WKB_GEO: &str = r#"{"version": "1.1.0", "primary_column": "geometry", "columns": {"geometry": {"encoding": "WKB", "geometry_types": ["Point"]}}}"#;

    #[test]
    fn reads_geoparquet() {
        let bytes = sample(WKB_GEO);
        assert!(is_parquet(&bytes));
        assert_eq!(crate::formats::Format::detect("x.bin", &bytes), crate::formats::Format::GeoParquet);
        let doc = to_geojson(&bytes).unwrap();
        assert_eq!(extent(&json!({"type": "LineString", "coordinates": [[1.0, 5.0], [-2.0, 3.0]]})), Some([-2.0, 3.0, 1.0, 5.0]));
        let f = &doc["features"];
        assert_eq!(f.as_array().unwrap().len(), 2);
        assert_eq!(f[1]["geometry"], json!({"type": "Point", "coordinates": [2.29, 48.86]}));
        assert_eq!(f[1]["properties"], json!({"name": "Tour", "height": 330.0}));
        // Lon/lat by EPSG code is fine (also as a PROJJSON string, as before GeoParquet 1.0);
        // a projected crs is refused by name.
        assert!(check_crs(&json!(r#"{"name": "WGS 84", "id": {"authority": "EPSG", "code": 4326}}"#), true).is_ok());
        assert!(check_crs(&json!(r#"{"name": "NAD83 / UTM 18N", "id": {"authority": "EPSG", "code": 26918}}"#), true).is_err());
        // Geographic systems other than WGS84 are lon/lat too (the Census Bureau's NAD83).
        assert!(check_crs(&json!("GEOGCRS[\"NAD83\",DATUM[\"North American Datum 1983\"]]"), true).is_ok());
        assert!(check_crs(&json!({"type": "GeographicCRS", "name": "NAD83", "id": {"authority": "EPSG", "code": 4269}}), true).is_ok());
        assert!(check_crs(&json!({"type": "ProjectedCRS", "name": "NAD83 / UTM 18N"}), true).is_err());
        assert!(check_crs(&json!("PROJCRS[\"NAD83 / UTM zone 18N\"]"), true).is_err());
        let epsg = r#"{"version": "1.1.0", "primary_column": "geometry", "columns": {"geometry": {"encoding": "WKB", "geometry_types": [], "crs": {"id": {"authority": "EPSG", "code": 4326}}}}}"#;
        assert!(to_geojson(&sample(epsg)).is_ok());
        let utm = r#"{"version": "1.1.0", "primary_column": "geometry", "columns": {"geometry": {"encoding": "WKB", "geometry_types": [], "crs": {"name": "WGS 84 / UTM zone 18N", "id": {"authority": "EPSG", "code": 32618}}}}}"#;
        assert!(format!("{:#}", to_geojson(&sample(utm)).unwrap_err()).contains("UTM zone 18N"));
        assert!(to_geojson(b"PAR1 not really PAR1").is_err());
    }

    #[test]
    fn dataset_jobs_and_eviction() {
        // Two files: one with its footer read (one chunk, the sample's two points), one whose
        // footer isn't read yet, and a STAC item still unread.
        let bytes = Bytes::from(sample(WKB_GEO));
        let arrow = parquet::arrow::arrow_reader::ArrowReaderMetadata::load(&bytes, Default::default()).unwrap();
        let (mut meta, _) = file_meta(arrow).unwrap();
        assert_eq!(meta.groups, vec![[-180.0, -90.0, 180.0, 90.0]], "no bbox columns: a chunk is the whole file");
        meta.groups = vec![[-0.5, -0.5, 0.5, 0.5]];
        let file = |bbox: Bbox, meta: Option<FileMeta>, unread: bool| DFile {
            item: Some("item".into()),
            unread,
            url: (!unread).then(|| "https://x/f.parquet".into()),
            bbox,
            meta: meta.map(Meta::Parquet),
            tile: None,
            len: 0,
            etag: None,
            failed: false,
        };
        let mut ds = Dataset {
            name: "t".into(),
            files: vec![
                file([-180.0, -90.0, 180.0, 90.0], Some(meta), false),
                file([10.0, 10.0, 11.0, 11.0], None, false),
                file([-180.0, -90.0, 180.0, 90.0], None, true),
            ],
            client: crate::source::http_client(),
            min_zoom: 14.0,
            loaded: Default::default(),
            index: None,
        };
        let view = [-1.0, -1.0, 1.0, 1.0];
        assert!(ds.wanted(view, 13.0).is_empty(), "below the min zoom");
        assert_eq!(ds.wanted(view, 15.0), vec![Job::Item(2), Job::Chunk(0, 0)], "items first; file 1 is elsewhere");
        assert_eq!(ds.wanted([-0.4, -0.4, 10.4, 10.4], 15.0), vec![Job::Item(2), Job::Chunk(0, 0), Job::Footer(1)], "nearest the center first");
        assert_eq!(ds.wanted([0.4, 0.4, 10.8, 10.8], 15.0)[1..], [Job::Footer(1), Job::Chunk(0, 0)], "the file is nearer here");
        // Loaded chunks aren't asked for again; past the budget the far ones go, never one in view.
        ds.loaded.insert((0, 0), 1000);
        assert_eq!(ds.wanted(view, 15.0), vec![Job::Item(2)]);
        assert!(ds.evict(view, 10).is_empty(), "in view: kept");
        assert_eq!(ds.evict([100.0, 50.0, 101.0, 51.0], 10), vec![key(0, 0)]);
        assert_eq!(ds.features_loaded(), 0);
    }

    #[test]
    fn saved_index_is_used_for_a_week() {
        let spec = format!("https://example.invalid/test-{}/collection.json", std::process::id());
        let path = items_cache_path(&spec);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, br#"{"id": "things", "files": [{"item": "i0", "url": "https://x/a.parquet", "bbox": [1, 2, 3, 4]}]}"#).unwrap();
        let (name, rows) = fresh_index(&spec).expect("fresh");
        assert_eq!((name.as_str(), rows), ("things", vec![("i0".to_string(), "https://x/a.parquet".to_string(), [1.0, 2.0, 3.0, 4.0])]));
        let f = std::fs::File::options().append(true).open(&path).unwrap();
        f.set_modified(std::time::SystemTime::now() - INDEX_MAX_AGE - std::time::Duration::from_secs(60)).unwrap();
        assert!(fresh_index(&spec).is_none(), "over a week old: read the collection again");
        std::fs::write(&path, br#"{"files": [{"item": "i0", "url": "u", "bbox": [1, 2, 3, 4]}]}"#).unwrap();
        assert!(fresh_index(&spec).is_none(), "an index from before names were saved");
        std::fs::remove_file(&path).unwrap();
    }

    #[test]
    fn a_short_names_index_is_found_again() {
        let index = format!("https://example.invalid/release-{}/type=t", std::process::id());
        let items = ["https://x/a.parquet", "https://x/b.parquet"].map(str::to_string).to_vec();
        let mut ds = Dataset::listed("short".into(), items, &index);
        ds.index = Some(index.clone());
        let found = |i: usize| Done(Job::Item(i), Ok(Output::Item { url: format!("u{i}"), bbox: [1.0, 2.0, 3.0, 4.0] }));
        ds.apply(found(0)).unwrap();
        assert!(ds.apply(Done(Job::Item(1), Err(anyhow::anyhow!("lost")))).is_err());
        ds.save_index("short");
        assert!(fresh_index(&index).is_none(), "not saved without the file that failed");
        ds.apply(found(1)).unwrap();
        ds.save_index("short");
        let (_, rows) = fresh_index(&index).expect("saved as the release's, not the short name");
        std::fs::remove_file(items_cache_path(&index)).unwrap();
        assert_eq!(rows.len(), 2);
    }

    #[test]
    fn a_files_box_from_its_last_bytes() {
        let covering = r#""covering":{"bbox":{"xmin":["bbox","xmin"]}}"#;
        let tail = |b: &str| [&[0xffu8, 0, 0x15][..], format!(r#"geo{{"columns":{{"geometry":{{{covering},"bbox": {b}}}}}}}PAR1"#).as_bytes()].concat();
        assert_eq!(bbox_in(&tail("[-176.5, -44, 1e1, 21.5]")), Some([-176.5, -44.0, 10.0, 21.5]));
        assert_eq!(bbox_in(&tail("[1, 2, 0, 3, 4, 900]")), Some([1.0, 2.0, 3.0, 4.0]), "with heights");
        assert_eq!(bbox_in(&tail("[1, 2]")), None);
        assert_eq!(bbox_in(&tail("[1, 2, 3, 4")), None, "cut off");
        assert_eq!(bbox_in(b"no metadata"), None);
    }

    #[test]
    fn stac_links() {
        assert_eq!(resolve("https://s/r/b/collection.json", "./00000/00000.json"), "https://s/r/b/00000/00000.json");
        assert_eq!(resolve("https://s/r/b/collection.json", "../x.json"), "https://s/r/x.json");
        assert_eq!(resolve("https://s/a.json", "https://t/b.json"), "https://t/b.json");
        let item =
            json!({"assets": {"azure": {"href": "abfs://x.parquet"}, "aws": {"href": "https://s3/x.zstd.parquet", "type": "application/vnd.apache.parquet"}}});
        assert_eq!(parquet_asset(&item).as_deref(), Some("https://s3/x.zstd.parquet"));
        assert_eq!(parquet_asset(&json!({"assets": {"t": {"href": "https://x/thumb.png"}}})), None);
    }

    #[test]
    fn heavy_columns_are_skipped_past_a_megabyte() {
        // 20,000 points with a large, incompressible `id` and a small `name`.
        let schema = Type::group_type_builder("schema")
            .with_fields(
                ["geometry", "id", "name"]
                    .iter()
                    .map(|n| Arc::new(Type::primitive_type_builder(n, PhysicalType::BYTE_ARRAY).with_repetition(Repetition::REQUIRED).build().unwrap()))
                    .collect(),
            )
            .build()
            .unwrap();
        let props = WriterProperties::builder().set_key_value_metadata(Some(vec![KeyValue::new("geo".into(), WKB_GEO.to_string())])).build();
        let mut out = Vec::new();
        let mut w = SerializedFileWriter::new(&mut out, Arc::new(schema), Arc::new(props)).unwrap();
        let mut rg = w.next_row_group().unwrap();
        let n = 20_000u64;
        let geoms: Vec<ByteArray> = (0..n).map(|i| le_point(i as f64 * 1e-4, 0.0).into()).collect();
        let mut x = 0x9e3779b97f4a7c15u64;
        let ids: Vec<ByteArray> = (0..n)
            .map(|_| {
                (0..8)
                    .map(|_| {
                        x ^= x << 13;
                        x ^= x >> 7;
                        x ^= x << 17;
                        format!("{x:016x}")
                    })
                    .collect::<String>()
                    .into_bytes()
                    .into()
            })
            .collect();
        let names: Vec<ByteArray> = (0..n).map(|i| ByteArray::from(if i % 2 == 0 { "a" } else { "b" })).collect();
        for col in [&geoms, &ids, &names] {
            let mut c = rg.next_column().unwrap().unwrap();
            c.typed::<ByteArrayType>().write_batch(col, None, None).unwrap();
            c.close().unwrap();
        }
        rg.close().unwrap();
        w.close().unwrap();
        let meta = parquet::file::metadata::ParquetMetaDataReader::new().parse_and_finish(&Bytes::from(out)).unwrap();
        let (_, kept) = projection(&meta, &[0], "geometry", None);
        assert_eq!(kept, vec![0, 2], "geometry and name kept, the heavy id skipped");
        set_all_columns(true);
        let (_, kept) = projection(&meta, &[0], "geometry", None);
        set_all_columns(false);
        assert_eq!(kept, vec![0, 1, 2], "--all-columns keeps it");
    }

    /// A local server for `bytes` that answers HEAD and range GETs, with `etag` (if any), and
    /// counts GETs. Returns its URL and the counter.
    async fn serve(bytes: Vec<u8>, etag: Option<&'static str>) -> (String, Arc<std::sync::atomic::AtomicUsize>) {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/data.parquet", l.local_addr().unwrap());
        let gets = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let (bytes, g) = (Arc::new(bytes), gets.clone());
        tokio::spawn(async move {
            loop {
                let Ok((mut c, _)) = l.accept().await else { return };
                let (bytes, g) = (bytes.clone(), g.clone());
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = c.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    let tag = etag.map(|e| format!("ETag: {e}\r\n")).unwrap_or_default();
                    let reply = if req.starts_with("HEAD") {
                        format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n{tag}Connection: close\r\n\r\n", bytes.len()).into_bytes()
                    } else {
                        g.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        let r = req.lines().find_map(|l| l.to_ascii_lowercase().strip_prefix("range: bytes=").map(str::to_string)).unwrap();
                        let (a, b) = r.split_once('-').unwrap();
                        let (a, b): (usize, usize) = (a.trim().parse().unwrap(), b.trim().parse().unwrap());
                        let mut out = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\n{tag}Connection: close\r\n\r\n", b + 1 - a).into_bytes();
                        out.extend_from_slice(&bytes[a..=b]);
                        out
                    };
                    let _ = c.write_all(&reply).await;
                });
            }
        });
        (url, gets)
    }

    #[tokio::test]
    async fn remote_reads_are_cached_by_etag() {
        let root = std::env::temp_dir().join(format!("mapterm-gpq-cache-{}", std::process::id()));
        *CACHE_ROOT.get_or_init(Default::default).lock().unwrap() = Some(root.clone());
        let bytes = sample(WKB_GEO);
        // First read fetches; the second, from a new reader, is all from disk.
        let (url, gets) = serve(bytes.clone(), Some("\"v1\"")).await;
        let a = read_url(&url, None).await.unwrap();
        let first = gets.load(std::sync::atomic::Ordering::SeqCst);
        assert!(first > 0);
        let b = read_url(&url, None).await.unwrap();
        assert_eq!(gets.load(std::sync::atomic::Ordering::SeqCst), first, "the second read hit the disk");
        assert_eq!(a, b);
        // A new version (another ETag) of the same URL fetches again.
        let (url2, gets2) = serve(bytes.clone(), Some("\"v2\"")).await;
        read_url(&url2, None).await.unwrap();
        assert!(gets2.load(std::sync::atomic::Ordering::SeqCst) > 0);
        // No ETag: nothing kept, every read fetches.
        let (url3, gets3) = serve(bytes, None).await;
        read_url(&url3, None).await.unwrap();
        let n = gets3.load(std::sync::atomic::Ordering::SeqCst);
        read_url(&url3, None).await.unwrap();
        assert_eq!(gets3.load(std::sync::atomic::Ordering::SeqCst), 2 * n, "without an ETag every read fetches");
        // Remove what the test wrote (file by file).
        for f in std::fs::read_dir(&root).unwrap().flatten() {
            let _ = std::fs::remove_file(f.path());
        }
        let _ = std::fs::remove_dir(&root);
    }

    #[test]
    fn bbox_keeps_rows_inside() {
        // Rows outside the box are dropped (this file has no bbox statistics, so only rows).
        let dir = std::env::temp_dir().join(format!("mapterm-gpq-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("two.parquet");
        std::fs::write(&path, sample(WKB_GEO)).unwrap();
        let doc = read_file(path.to_str().unwrap(), Some([-80.0, 35.0, -70.0, 42.0])).unwrap();
        let names: Vec<&str> = doc["features"].as_array().unwrap().iter().map(|f| f["properties"]["name"].as_str().unwrap()).collect();
        assert_eq!(names, vec!["Mall"]);
        assert_eq!(read_file(path.to_str().unwrap(), None).unwrap()["features"].as_array().unwrap().len(), 2);
        let _ = std::fs::remove_file(&path);
        let _ = std::fs::remove_dir(&dir);
    }
}
