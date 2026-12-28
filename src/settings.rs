//! Your default options: `$XDG_CONFIG_HOME/mapterm/config` (else `~/.config/mapterm/config`),
//! command-line options as you'd type them, any number a line, `#` starting a comment:
//!
//! ```text
//! # mapterm's defaults
//! --raster esri-dark
//! --no-labels
//! --overlay none
//! ```
//!
//! They go before a session's options and the command line's, which win over them;
//! `--no-config` leaves the file out for a run.

use std::path::PathBuf;

/// The settings file.
pub fn file() -> PathBuf {
    crate::sessions::dir().parent().map_or_else(|| PathBuf::from("config"), |d| d.join("config"))
}

/// The options in the settings file (none if there isn't one).
pub fn options() -> Vec<String> {
    std::fs::read_to_string(file()).map(|t| split(&t)).unwrap_or_default()
}

/// Text split into options as a shell would, for what a settings file holds: words apart at
/// white space, '…' and "…" keeping spaces, `#` to the end of the line a comment (outside
/// quotes, at the start of a word).
pub fn split(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    for line in text.lines() {
        let (mut word, mut quote, mut started) = (String::new(), None::<char>, false);
        for c in line.chars() {
            match (quote, c) {
                (Some(q), c) if c == q => quote = None,
                (Some(_), c) => word.push(c),
                (None, '\'' | '"') => {
                    quote = Some(c);
                    started = true;
                }
                (None, '#') if !started => break,
                (None, c) if c.is_whitespace() => {
                    if started {
                        out.push(std::mem::take(&mut word));
                        started = false;
                    }
                }
                (None, c) => {
                    word.push(c);
                    started = true;
                }
            }
        }
        if started {
            out.push(word);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn splits_like_a_shell() {
        let t = "# defaults\n--raster esri-dark   --no-labels\n--plugin-key CENSUS_API_KEY 'pass census/key' # mine\n--at \"38.9, -77.3\"\n";
        assert_eq!(split(t), vec!["--raster", "esri-dark", "--no-labels", "--plugin-key", "CENSUS_API_KEY", "pass census/key", "--at", "38.9, -77.3"]);
        assert!(file().ends_with("mapterm/config"));
    }
}
