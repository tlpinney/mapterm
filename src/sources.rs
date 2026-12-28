//! How the data sources are doing. A source is anything that brings features (a plugin), as
//! opposed to a base map or an imagery overlay.
//!
//! Each has a running [`Status`] that the viewer updates as data arrives or fails: when it last
//! updated, how many features came, the last error, and how often it updates (learned from the
//! gaps between updates, so a feed that backs off after errors shows it).

/// How a source is doing, as the viewer sees it.
#[derive(Clone, Debug, Default)]
pub struct Status {
    /// When its data last came (Unix seconds).
    pub updated: Option<f64>,
    /// How many features it has.
    pub features: Option<usize>,
    /// Its last error since data last came: when, and what.
    pub error: Option<(f64, String)>,
    /// Errors in a row.
    pub failures: u32,
    /// The gaps between its last few updates (seconds), to tell how often it updates.
    gaps: Vec<f64>,
}

/// Updates closer together than this (seconds) are parts of one.
const BURST: f64 = 10.0;

/// How many gaps between updates are kept.
const GAPS: usize = 5;

/// What a source's state is, in short.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum State {
    /// Nothing yet.
    Waiting,
    /// Up to date.
    Ok,
    /// Late: much longer since the last update than usual.
    Stale,
    /// Its last attempt failed.
    Failing,
}

impl Status {
    /// Data came at `now`, with `features` features (if known).
    pub fn ok(&mut self, now: f64, features: Option<usize>) {
        // Parts of one update come close together (a source of several feeds): one burst.
        if let Some(t) = self.updated.filter(|t| now - t >= BURST) {
            self.gaps.push(now - t);
            if self.gaps.len() > GAPS {
                self.gaps.remove(0);
            }
        }
        self.updated = Some(now);
        if features.is_some() {
            self.features = features;
        }
        self.error = None;
        self.failures = 0;
    }

    /// A report came on a stream at `now`: up to date, though it has no rhythm to learn.
    pub fn heard(&mut self, now: f64, features: Option<usize>) {
        self.updated = Some(now);
        if features.is_some() {
            self.features = features;
        }
        self.error = None;
        self.failures = 0;
    }

    /// An attempt failed at `now`.
    pub fn fail(&mut self, now: f64, error: impl Into<String>) {
        self.error = Some((now, error.into()));
        self.failures += 1;
    }

    /// How often it updates, in seconds: the median gap between its updates (None before
    /// two updates).
    pub fn every(&self) -> Option<f64> {
        if self.gaps.is_empty() {
            return None;
        }
        let mut g = self.gaps.clone();
        g.sort_by(f64::total_cmp);
        Some(g[g.len() / 2])
    }

    /// Its state at `now`.
    pub fn state(&self, now: f64) -> State {
        if self.error.is_some() {
            return State::Failing;
        }
        match (self.updated, self.every()) {
            (None, _) => State::Waiting,
            // Three updates missed (and over two minutes): late.
            (Some(t), Some(e)) if now - t > (3.0 * e).max(120.0) => State::Stale,
            _ => State::Ok,
        }
    }

    /// In a few words: `updated 2 min ago · every 5 min · 143`, or what failed.
    pub fn describe(&self, now: f64) -> String {
        let ago = |t: f64| crate::sessions::ago(t, now);
        let mut parts = Vec::new();
        match self.state(now) {
            State::Waiting => parts.push(match &self.error {
                Some((_, e)) => format!("failing: {e}"),
                None => "waiting for data".into(),
            }),
            State::Failing => {
                let (t, e) = self.error.as_ref().expect("failing has an error");
                let n = if self.failures > 1 { format!(" ({}×)", self.failures) } else { String::new() };
                parts.push(format!("failed {}{n}: {e}", ago(*t)));
                if let Some(u) = self.updated {
                    parts.push(format!("data from {}", ago(u)));
                }
            }
            State::Ok | State::Stale => {
                let late = if self.state(now) == State::Stale { "late: " } else { "" };
                parts.push(format!("{late}updated {}", ago(self.updated.unwrap_or(now))));
            }
        }
        if let Some(e) = self.every() {
            parts.push(format!("every {}", span(e)));
        }
        parts.join(" · ")
    }
}

/// A span of seconds in words: `30 s`, `5 min`, `2 h`.
pub fn span(s: f64) -> String {
    match s {
        s if s < 90.0 => format!("{:.0} s", s.max(0.0)),
        s if s < 5400.0 => format!("{:.0} min", s / 60.0),
        s => format!("{:.0} h", s / 3600.0),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn status_learns_how_often_and_goes_late() {
        let mut s = Status::default();
        assert_eq!(s.state(0.0), State::Waiting);
        assert_eq!(s.describe(0.0), "waiting for data");
        s.ok(1000.0, Some(10));
        assert_eq!(s.every(), None);
        s.ok(1300.0, None);
        s.ok(1600.0, Some(12));
        assert_eq!(s.every(), Some(300.0));
        assert_eq!(s.features, Some(12));
        assert_eq!(s.state(1700.0), State::Ok);
        assert_eq!(s.describe(1720.0), "updated 2 min ago · every 5 min");
        assert_eq!(s.state(2600.0), State::Stale, "over three updates missed");
        assert!(s.describe(2600.0).starts_with("late: updated"));
        s.fail(2610.0, "HTTP 503");
        s.fail(2700.0, "HTTP 503");
        assert_eq!(s.state(2700.0), State::Failing);
        assert_eq!(s.describe(2700.0), "failed just now (2×): HTTP 503 · data from 18 min ago · every 5 min");
        s.ok(2800.0, None);
        assert_eq!(s.state(2800.0), State::Ok);
        let mut b = Status::default();
        for t in [0.0, 1.0, 2.0, 300.0, 301.0, 600.0] {
            b.ok(t, None);
        }
        assert_eq!(b.every(), Some(299.0), "bursts of feeds count once");
        let mut st = Status::default();
        st.heard(10.0, Some(3));
        st.heard(10.5, None);
        assert_eq!(st.every(), None, "a stream has no rhythm");
        assert_eq!(st.describe(12.0), "updated just now");
        assert_eq!(s.failures, 0);
    }

    #[test]
    fn spans() {
        assert_eq!(span(30.0), "30 s");
        assert_eq!(span(300.0), "5 min");
        assert_eq!(span(7200.0), "2 h");
    }
}
