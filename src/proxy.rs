//! A proxy for everything mapterm fetches (map tiles, imagery), and plugins with it. Set it with [`set`] (the viewer's `--proxy URL`) or `MAPTERM_PROXY`,
//! before the first request:
//!
//! - `socks5h://HOST:PORT`: SOCKS5, the proxy looks up host names (nothing about where
//!   you're going leaves this machine except to the proxy). The one to use, usually.
//! - `socks5://HOST:PORT`: SOCKS5, host names looked up here.
//! - `http://HOST:PORT`: an HTTP proxy (`CONNECT` for TLS).
//!
//! A user name and password go in the URL (`socks5h://user:pass@host:1080`). Local
//! addresses (localhost, 127.0.0.1, ::1) never go through it.

use std::sync::OnceLock;

use anyhow::{Context, Result, bail};

/// A proxy: its URL, checked.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proxy {
    url: reqwest::Url,
}

impl Proxy {
    /// A proxy from its URL: `socks5h://`, `socks5://` or `http://` with a host and port.
    pub fn parse(url: &str) -> Result<Proxy> {
        let u = reqwest::Url::parse(url.trim()).with_context(|| format!("proxy URL {:?}", redact(url)))?;
        if !matches!(u.scheme(), "socks5h" | "socks5" | "http") {
            bail!("a proxy is socks5h://, socks5:// or http://, not {}://", u.scheme());
        }
        if u.host_str().is_none_or(str::is_empty) {
            bail!("the proxy URL needs a host");
        }
        Ok(Proxy { url: u })
    }

    /// The URL without its password, for logs and messages.
    pub fn display(&self) -> String {
        redact(self.url.as_str())
    }

    /// The environment that has another program (a plugin) use it too: `MAPTERM_PROXY`, and
    /// the variables most programs read, local addresses excepted.
    pub fn env(&self) -> Vec<(&'static str, String)> {
        let url = self.url.as_str().trim_end_matches('/');
        let mut v: Vec<(&str, String)> =
            ["MAPTERM_PROXY", "ALL_PROXY", "all_proxy", "HTTPS_PROXY", "https_proxy", "HTTP_PROXY", "http_proxy"].map(|k| (k, url.to_string())).into();
        v.extend(["NO_PROXY", "no_proxy"].map(|k| (k, "localhost,127.0.0.1,::1".to_string())));
        v
    }

    /// The same proxy for reqwest, local addresses excepted.
    fn for_reqwest(&self) -> Result<reqwest::Proxy> {
        Ok(reqwest::Proxy::all(self.url.as_str())?.no_proxy(reqwest::NoProxy::from_string("localhost,127.0.0.1,::1")))
    }
}

static PROXY: OnceLock<Option<Proxy>> = OnceLock::new();

/// Send everything through `url` from now on. Call it before the first request: the HTTP
/// clients are made once and keep what they were made with.
pub fn set(url: &str) -> Result<()> {
    let p = Proxy::parse(url)?;
    if PROXY.set(Some(p.clone())).is_err() && get() != Some(&p) {
        bail!("set the proxy before the first request");
    }
    Ok(())
}

/// The proxy in use: the one [`set`] gave, else `MAPTERM_PROXY`'s, else none. A
/// `MAPTERM_PROXY` that doesn't parse is an error the first time, not silently ignored:
/// going direct when someone asked for a proxy is the wrong way to fail.
pub fn get() -> Option<&'static Proxy> {
    PROXY
        .get_or_init(|| {
            let v = std::env::var("MAPTERM_PROXY").ok().filter(|v| !v.trim().is_empty())?;
            Some(Proxy::parse(&v).unwrap_or_else(|e| panic!("MAPTERM_PROXY: {e:#}")))
        })
        .as_ref()
}

/// `b` with the proxy in use, if any.
pub(crate) fn apply(b: reqwest::ClientBuilder) -> reqwest::ClientBuilder {
    match get() {
        Some(p) => apply_to(b, p),
        None => b,
    }
}

fn apply_to(b: reqwest::ClientBuilder, p: &Proxy) -> reqwest::ClientBuilder {
    match p.for_reqwest() {
        Ok(rp) => b.proxy(rp),
        // parse() checked it; reqwest refusing it anyway must not mean going direct.
        Err(e) => panic!("proxy {}: {e}", p.display()),
    }
}

/// A URL with any password replaced by `***`.
fn redact(url: &str) -> String {
    match reqwest::Url::parse(url.trim()) {
        Ok(mut u) if u.password().is_some() => {
            let _ = u.set_password(Some("***"));
            u.to_string()
        }
        Ok(u) => u.to_string(),
        Err(_) => "(not a URL)".to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passed_on_to_plugins() {
        let env = Proxy::parse("socks5h://user:p%40ss@host:1080").unwrap().env();
        let get = |k: &str| env.iter().find(|e| e.0 == k).map(|e| e.1.as_str());
        assert_eq!(get("MAPTERM_PROXY"), Some("socks5h://user:p%40ss@host:1080"));
        assert_eq!((get("https_proxy"), get("NO_PROXY")), (get("MAPTERM_PROXY"), Some("localhost,127.0.0.1,::1")));
    }
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    #[test]
    fn parses_and_redacts() {
        let p = Proxy::parse("socks5h://me:p%40ss@proxy.example:9050").unwrap();
        assert!(!p.display().contains("p%40ss") && p.display().contains("***"), "{}", p.display());
        assert!(Proxy::parse("http://proxy.example").is_ok());
        assert!(Proxy::parse("ftp://x:1").is_err());
        assert!(Proxy::parse("socks5h://").is_err());
        // An error never shows the password.
        let e = format!("{:#}", Proxy::parse("socks5h://me:secret@[bad").unwrap_err());
        assert!(!e.contains("secret"), "{e}");
    }

    #[tokio::test]
    async fn reqwest_goes_through_it() {
        // An HTTP request through a SOCKS5 proxy: the proxy sees the host name and the
        // request reaches it.
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = l.local_addr().unwrap().port();
        let h = tokio::spawn(async move {
            let (mut c, _) = l.accept().await.unwrap();
            let mut g = [0u8; 2];
            c.read_exact(&mut g).await.unwrap();
            let mut m = vec![0u8; g[1] as usize];
            c.read_exact(&mut m).await.unwrap();
            c.write_all(&[5, 0]).await.unwrap();
            let mut req = [0u8; 5];
            c.read_exact(&mut req).await.unwrap();
            let mut name = vec![0u8; req[4] as usize + 2];
            c.read_exact(&mut name).await.unwrap();
            c.write_all(&[5, 0, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap();
            let mut head = Vec::new();
            while !head.ends_with(b"\r\n\r\n") {
                head.push(c.read_u8().await.unwrap());
            }
            c.write_all(b"HTTP/1.1 200 OK\r\ncontent-length: 2\r\nconnection: close\r\n\r\nok").await.unwrap();
            (String::from_utf8_lossy(&name[..name.len() - 2]).into_owned(), String::from_utf8(head).unwrap())
        });
        let p = Proxy::parse(&format!("socks5h://127.0.0.1:{port}")).unwrap();
        let client = apply_to(reqwest::Client::builder(), &p).build().unwrap();
        let body = client.get("http://tiles.example.org/0/0/0.pbf").send().await.unwrap().text().await.unwrap();
        assert_eq!(body, "ok");
        let (name, head) = h.await.unwrap();
        assert_eq!(name, "tiles.example.org");
        assert!(head.starts_with("GET /0/0/0.pbf HTTP/1.1"), "{head}");
    }
}
