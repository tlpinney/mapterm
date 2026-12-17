//! Weather satellites' pictures of the whole Earth from NASA's [GIBS](https://nasa-gibs.github.io/gibs-api-docs/)
//! (Global Imagery Browse Services; public domain, no key), as time layers that follow the
//! clock: the geostationary satellites (GOES-East over the Americas and the Atlantic,
//! GOES-West over the Pacific and western North America, Himawari over Asia and Australia)
//! every 10 minutes, and the polar orbiters' daily true color (VIIRS on NOAA-20) worldwide.
//!
//! The frames are worked out here, not fetched: GIBS publishes an image every 10 minutes
//! (geostationary) or every day (VIIRS) and its tile URLs take the time in the path. The
//! newest geostationary image is 45 to 60 minutes behind real time, so the frames stop
//! [`Sky::lag`] back. Tiles say `no-store`: they're kept in memory only, never on disk.

use std::sync::Arc;

use anyhow::Result;

use crate::raster::RasterSource;

/// Credit to show.
pub const CREDIT: &str = "NASA EOSDIS GIBS";

/// Which satellite's pictures.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Sky {
    /// GOES-East GeoColor (true color by day, infrared and city lights by night).
    GoesEast,
    /// GOES-West GeoColor.
    GoesWest,
    /// Himawari visible red (1 km).
    Himawari,
    /// VIIRS (NOAA-20) daily true color, worldwide.
    Viirs,
}

/// The names `--sky` takes.
pub const NAMES: &[(&str, Sky)] = &[("goes-east", Sky::GoesEast), ("goes-west", Sky::GoesWest), ("himawari", Sky::Himawari), ("viirs", Sky::Viirs)];

impl Sky {
    /// The one named `name`.
    pub fn named(name: &str) -> Option<Sky> {
        NAMES.iter().find(|(n, _)| *n == name).map(|(_, s)| *s)
    }

    /// The one that sees longitude `lon` best: the geostationary satellite over it, else VIIRS.
    pub fn for_view(lon: f64) -> Sky {
        match ((lon + 180.0).rem_euclid(360.0)) - 180.0 {
            l if (-110.0..=-15.0).contains(&l) => Sky::GoesEast,
            l if (-180.0..-110.0).contains(&l) => Sky::GoesWest,
            l if (80.0..=180.0).contains(&l) => Sky::Himawari,
            _ => Sky::Viirs,
        }
    }

    /// Its name, as `--sky` takes it.
    pub fn name(self) -> &'static str {
        NAMES.iter().find(|(_, s)| *s == self).map_or("", |(n, _)| n)
    }

    /// What it shows, for the status line and legends.
    pub fn label(self) -> &'static str {
        match self {
            Sky::GoesEast => "GOES-East",
            Sky::GoesWest => "GOES-West",
            Sky::Himawari => "Himawari",
            Sky::Viirs => "VIIRS daily",
        }
    }

    /// GIBS's layer.
    fn layer(self) -> &'static str {
        match self {
            Sky::GoesEast => "GOES-East_ABI_GeoColor",
            Sky::GoesWest => "GOES-West_ABI_GeoColor",
            Sky::Himawari => "Himawari_AHI_Band3_Red_Visible_1km",
            Sky::Viirs => "VIIRS_NOAA20_CorrectedReflectance_TrueColor",
        }
    }

    /// Its deepest zoom (the tile matrix set's level).
    pub fn max_zoom(self) -> u8 {
        match self {
            Sky::Viirs => 9,
            _ => 7,
        }
    }

    /// Seconds between images.
    pub fn step(self) -> f64 {
        match self {
            Sky::Viirs => 86400.0,
            _ => 600.0,
        }
    }

    /// How far behind real time the newest image is.
    pub fn lag(self) -> f64 {
        match self {
            // Yesterday's is the newest complete day.
            Sky::Viirs => 86400.0,
            // GIBS publishes them 45 to 60 minutes after they're taken.
            _ => 3600.0,
        }
    }

    /// How many frames back from the newest.
    pub fn frames_back(self) -> usize {
        match self {
            // Three hours.
            Sky::GoesEast | Sky::GoesWest | Sky::Himawari => 18,
            // Two weeks.
            Sky::Viirs => 14,
        }
    }

    /// The time in GIBS's URLs for an image at `t`.
    fn time(self, t: f64) -> String {
        let (date, h, m) = civil(t);
        match self {
            Sky::Viirs => date,
            _ => format!("{date}T{h:02}:{m:02}:00Z"),
        }
    }

    /// The tile URL template for the image at `t`.
    pub fn template(self, t: f64) -> String {
        let ext = if self == Sky::Viirs { "jpg" } else { "png" };
        format!(
            "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/{}/default/{}/GoogleMapsCompatible_Level{}/{{z}}/{{y}}/{{x}}.{ext}",
            self.layer(),
            self.time(t),
            self.max_zoom()
        )
    }

    /// The times of its images, oldest first, the newest at least [`Sky::lag`] before `now`.
    pub fn times(self, now: f64) -> Vec<f64> {
        let step = self.step();
        let newest = ((now - self.lag()) / step).floor() * step;
        (0..self.frames_back()).rev().map(|i| newest - i as f64 * step).collect()
    }

    /// Its frames (each image's time and source) up to `now`, oldest first.
    pub fn frames(self, now: f64) -> Result<Vec<(f64, Arc<RasterSource>)>> {
        self.times(now).into_iter().map(|t| Ok((t, self.source(t)?))).collect()
    }

    /// The source for the image at `t`.
    pub fn source(self, t: f64) -> Result<Arc<RasterSource>> {
        let mut s = RasterSource::new(&self.template(t), false, self.max_zoom())?;
        s.overlay = true;
        // GIBS says no-store.
        s.cache = false;
        s.name = format!("{} {}", self.label(), self.time(t));
        s.attribution = CREDIT.into();
        Ok(Arc::new(s))
    }
}

/// The day of a daily picture taken at `t`, as `Nov 26`.
pub fn day(t: f64) -> String {
    let (date, ..) = civil(t);
    let m: usize = date[5..7].parse().unwrap_or(1);
    let mon = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"][m.clamp(1, 12) - 1];
    format!("{mon} {}", date[8..].trim_start_matches('0'))
}

/// `t` (Unix seconds) as a UTC date, `2026-11-26`.
pub fn day_iso(t: f64) -> String {
    civil(t).0
}

/// `t` (Unix seconds) as a UTC date, hour and minute.
fn civil(t: f64) -> (String, i64, i64) {
    let days = (t / 86400.0).floor() as i64;
    let secs = t.rem_euclid(86400.0) as i64;
    // Civil date from days since 1970-01-01 (Howard Hinnant's algorithm).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    (format!("{y:04}-{m:02}-{d:02}"), secs / 3600, secs / 60 % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_and_urls() {
        // 2026-11-27 22:18:22 UTC.
        let now = 1_795_817_902.0;
        let t = Sky::GoesEast.times(now);
        assert_eq!(t.len(), 18);
        assert_eq!(t[17] % 600.0, 0.0);
        assert!(now - t[17] >= 3600.0 && now - t[17] < 4200.0);
        assert_eq!(
            Sky::GoesEast.template(t[17]),
            "https://gibs.earthdata.nasa.gov/wmts/epsg3857/best/GOES-East_ABI_GeoColor/default/2026-11-27T21:10:00Z/GoogleMapsCompatible_Level7/{z}/{y}/{x}.png"
        );
        let v = Sky::Viirs.times(now);
        assert_eq!(Sky::Viirs.time(v[13]), "2026-11-26");
        assert_eq!(Sky::for_view(-77.4), Sky::GoesEast);
        assert_eq!(Sky::for_view(-122.0), Sky::GoesWest);
        assert_eq!(Sky::for_view(139.7), Sky::Himawari);
        assert_eq!(Sky::for_view(10.0), Sky::Viirs);
        assert_eq!(Sky::named("viirs"), Some(Sky::Viirs));
    }
}
