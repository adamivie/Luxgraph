//! Serving the Studio web build (07 §2.3, 01 §11 `GET /` and static files).
//!
//! The engine serves the built Studio (`apps/studio/dist`) on the same origin as `/ws` and
//! the REST API, so a browser opening `http://127.0.0.1:7700/` gets the app and connects to
//! the engine that served it. Two sources ([`StudioSource`]):
//!
//! * [`StudioSource::Dir`]: a directory on disk (`--studio-dir`, development);
//! * [`StudioSource::Embedded`]: files compiled into the binary (release builds with the
//!   `embed-studio` feature of `lux-engine`).
//!
//! Rules:
//!
//! * Only `GET` and `HEAD`; other methods get `405`.
//! * The request path is percent-decoded and split into segments; a segment that is empty,
//!   `.`/`..`, starts with a dot (hidden files), or contains `\`, `:`, a NUL or another
//!   control character is refused (`404`), so no request can leave the root. Directory
//!   sources additionally canonicalize the resolved file and check it is still below the
//!   canonical root (symlinks cannot escape either).
//! * SPA fallback: a path that names no file and whose last segment has no extension
//!   (`/perform`, `/design`) is answered with `index.html`; a missing file with an extension
//!   (`/assets/x.js`) is a `404`, so a stale hashed asset never comes back as HTML.
//!   API prefixes (`/api/`, `/ws`, `/mcp`, `/metrics`) never fall back.
//! * Caching: Vite's content-hashed files under `assets/` are `immutable` for a year;
//!   everything else (`index.html` above all) is `no-cache` with a strong `ETag`, so a new
//!   build is picked up on the next load.
//! * Every response carries the cross-origin isolation headers the Studio needs for
//!   `SharedArrayBuffer` (the same values as `apps/studio/vite.config.ts`):
//!   `Cross-Origin-Opener-Policy: same-origin` and
//!   `Cross-Origin-Embedder-Policy: require-corp`, plus `Cross-Origin-Resource-Policy:
//!   same-origin`, `X-Content-Type-Options: nosniff` and `Referrer-Policy: no-referrer`.
//!   HTML additionally gets a Content Security Policy ([`CONTENT_SECURITY_POLICY`]) and
//!   `X-Frame-Options: DENY`.

use std::path::{Component, Path, PathBuf};

use axum::body::Body;
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use sha2::{Digest as _, Sha256};

/// One file of an embedded Studio build. Paths are relative to the build root, use `/`
/// separators and never start with `/` (e.g. `index.html`, `assets/index-Bx1.js`).
#[derive(Debug, PartialEq, Eq)]
pub struct EmbeddedFile {
    /// Path relative to the build root.
    pub path: &'static str,
    /// Contents.
    pub bytes: &'static [u8],
}

/// Where the Studio web build comes from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StudioSource {
    /// A directory holding `index.html` (canonical path).
    Dir(PathBuf),
    /// Files compiled into the binary.
    Embedded(&'static [EmbeddedFile]),
}

/// A Studio source could not be used.
#[derive(Debug, thiserror::Error)]
#[non_exhaustive]
pub enum StudioError {
    /// The directory does not exist or cannot be read.
    #[error("Studio directory {path}: {source}")]
    Io {
        /// Directory.
        path: PathBuf,
        /// Cause.
        #[source]
        source: std::io::Error,
    },
    /// The directory has no `index.html` (not a built Studio).
    #[error(
        "{0} has no index.html; build the Studio first (`pnpm -C apps/studio build`) and pass its dist directory"
    )]
    NoIndex(PathBuf),
    /// The embedded file list has no `index.html`.
    #[error("the embedded Studio build has no index.html")]
    EmbeddedWithoutIndex,
}

/// Name of the entry document.
pub const INDEX_HTML: &str = "index.html";

/// Content Security Policy of the Studio's HTML: scripts, styles, workers and fonts from
/// the engine's own origin only; `connect-src` also allows `ws:`/`wss:` and `http(s):` so
/// the Studio can talk to a remote engine the user chose; no framing, no plugins, no
/// `<base>` rewriting. `wasm-unsafe-eval` lets the decode worker instantiate WebAssembly
/// (07 §5.4); `style-src 'unsafe-inline'` covers React `style` attributes used for
/// engine-driven custom properties (07 §7.4).
pub const CONTENT_SECURITY_POLICY: &str = "default-src 'self'; \
script-src 'self' 'wasm-unsafe-eval'; \
style-src 'self' 'unsafe-inline'; \
img-src 'self' data: blob:; \
font-src 'self' data:; \
worker-src 'self' blob:; \
connect-src 'self' ws: wss: http: https:; \
object-src 'none'; \
base-uri 'none'; \
form-action 'none'; \
frame-ancestors 'none'";

const IMMUTABLE: &str = "public, max-age=31536000, immutable";
const NO_CACHE: &str = "no-cache";

impl StudioSource {
    /// A directory source; checks that `dir/index.html` exists.
    ///
    /// # Errors
    /// [`StudioError::Io`] when the directory cannot be resolved, [`StudioError::NoIndex`]
    /// when it holds no `index.html`.
    pub fn dir(dir: impl AsRef<Path>) -> Result<Self, StudioError> {
        let dir = dir.as_ref();
        let canonical = dir.canonicalize().map_err(|source| StudioError::Io {
            path: dir.to_owned(),
            source,
        })?;
        if !canonical.join(INDEX_HTML).is_file() {
            return Err(StudioError::NoIndex(canonical));
        }
        Ok(Self::Dir(canonical))
    }

    /// An embedded source; checks that it holds `index.html`.
    ///
    /// # Errors
    /// [`StudioError::EmbeddedWithoutIndex`].
    pub fn embedded(files: &'static [EmbeddedFile]) -> Result<Self, StudioError> {
        if files.iter().any(|f| f.path == INDEX_HTML) {
            Ok(Self::Embedded(files))
        } else {
            Err(StudioError::EmbeddedWithoutIndex)
        }
    }

    /// Human-readable description (`directory /x/dist`, `embedded (42 files)`).
    #[must_use]
    pub fn describe(&self) -> String {
        match self {
            Self::Dir(d) => format!("directory {}", d.display()),
            Self::Embedded(f) => format!("embedded ({} files)", f.len()),
        }
    }

    /// Reads one sanitized relative file. `Ok(None)` when it does not exist (or is not a
    /// regular file below the root).
    async fn read(&self, rel: &str) -> std::io::Result<Option<Vec<u8>>> {
        match self {
            Self::Embedded(files) => Ok(files
                .iter()
                .find(|f| f.path == rel)
                .map(|f| f.bytes.to_vec())),
            Self::Dir(root) => {
                let candidate = root.join(rel);
                let resolved = match tokio::fs::canonicalize(&candidate).await {
                    Ok(p) => p,
                    Err(e) if is_missing(&e) => return Ok(None),
                    Err(e) => return Err(e),
                };
                if !resolved.starts_with(root) {
                    return Ok(None);
                }
                match tokio::fs::metadata(&resolved).await {
                    Ok(m) if m.is_file() => {}
                    Ok(_) => return Ok(None),
                    Err(e) if is_missing(&e) => return Ok(None),
                    Err(e) => return Err(e),
                }
                match tokio::fs::read(&resolved).await {
                    Ok(b) => Ok(Some(b)),
                    Err(e) if is_missing(&e) => Ok(None),
                    Err(e) => Err(e),
                }
            }
        }
    }
}

fn is_missing(e: &std::io::Error) -> bool {
    matches!(
        e.kind(),
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory
    )
}

/// Paths that belong to the API and never fall back to the Studio.
#[must_use]
pub fn is_api_path(path: &str) -> bool {
    let p = path.trim_start_matches('/');
    let first = p.split('/').next().unwrap_or("");
    matches!(first, "api" | "ws" | "mcp" | "metrics")
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Strict percent-decoding of one path segment (invalid escapes and non-UTF-8 → `None`).
fn percent_decode(seg: &str) -> Option<String> {
    let bytes = seg.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hi = hex_val(*bytes.get(i + 1)?)?;
            let lo = hex_val(*bytes.get(i + 2)?)?;
            out.push(hi << 4 | lo);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// Turns a request path into a safe relative file path (`a/b.js`), or `None` if any segment
/// could name something outside the build root or a hidden file. An empty result (`/`)
/// means the index.
#[must_use]
pub fn sanitize_path(path: &str) -> Option<String> {
    let path = path.split(['?', '#']).next().unwrap_or("");
    let mut segs: Vec<String> = Vec::new();
    for raw in path.split('/') {
        if raw.is_empty() {
            // Leading `/`, trailing `/` and `//` collapse.
            continue;
        }
        let seg = percent_decode(raw)?;
        let bad = seg.is_empty()
            || seg.starts_with('.')
            || seg
                .chars()
                .any(|c| c == '/' || c == '\\' || c == ':' || c.is_control());
        if bad {
            return None;
        }
        // Belt and braces: the segment must be one plain path component on this OS.
        let mut comps = Path::new(&seg).components();
        if !matches!(
            (comps.next(), comps.next()),
            (Some(Component::Normal(_)), None)
        ) {
            return None;
        }
        segs.push(seg);
    }
    Some(segs.join("/"))
}

/// Content type by file extension (the types a Vite build emits, plus common web assets).
#[must_use]
pub fn content_type(path: &str) -> &'static str {
    let ext = path
        .rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default();
    match ext.as_str() {
        "html" | "htm" => "text/html; charset=utf-8",
        "js" | "mjs" | "cjs" => "text/javascript; charset=utf-8",
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json",
        "webmanifest" => "application/manifest+json",
        "wasm" => "application/wasm",
        "svg" => "image/svg+xml",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "txt" => "text/plain; charset=utf-8",
        "xml" => "application/xml",
        _ => "application/octet-stream",
    }
}

/// `true` for Vite's content-hashed output (`assets/…`), which never changes under a name.
#[must_use]
pub fn is_immutable(rel: &str) -> bool {
    rel.starts_with("assets/")
}

fn etag(bytes: &[u8]) -> String {
    let digest = Sha256::digest(bytes);
    let mut s = String::with_capacity(34);
    s.push('"');
    for b in &digest[..16] {
        s.push(char::from(b"0123456789abcdef"[usize::from(b >> 4)]));
        s.push(char::from(b"0123456789abcdef"[usize::from(b & 15)]));
    }
    s.push('"');
    s
}

/// Headers every Studio response carries (cross-origin isolation and hardening).
pub fn isolation_headers(h: &mut HeaderMap) {
    h.insert(
        "cross-origin-opener-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        "cross-origin-embedder-policy",
        HeaderValue::from_static("require-corp"),
    );
    h.insert(
        "cross-origin-resource-policy",
        HeaderValue::from_static("same-origin"),
    );
    h.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );
    h.insert(
        header::REFERRER_POLICY,
        HeaderValue::from_static("no-referrer"),
    );
}

fn plain(status: StatusCode, text: &'static str) -> Response {
    let mut r = (status, text).into_response();
    isolation_headers(r.headers_mut());
    r
}

fn if_none_match(req: &HeaderMap, tag: &str) -> bool {
    req.get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| {
            v.split(',')
                .map(|t| t.trim().trim_start_matches("W/"))
                .any(|t| t == tag || t == "*")
        })
}

/// Answers one static request. `source` is `None` when the engine serves no Studio.
pub async fn serve(
    source: Option<&StudioSource>,
    method: &Method,
    path: &str,
    req_headers: &HeaderMap,
) -> Response {
    if is_api_path(path) {
        return plain(StatusCode::NOT_FOUND, "not found");
    }
    let Some(source) = source else {
        return plain(
            StatusCode::NOT_FOUND,
            "This engine serves no Studio web build. Start it with `lux-engine studio`, or \
             pass --studio-dir apps/studio/dist (after `pnpm -C apps/studio build`).",
        );
    };
    if method != Method::GET && method != Method::HEAD {
        let mut r = plain(StatusCode::METHOD_NOT_ALLOWED, "method not allowed");
        r.headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET, HEAD"));
        return r;
    }
    let Some(rel) = sanitize_path(path) else {
        return plain(StatusCode::NOT_FOUND, "not found");
    };
    let rel = if rel.is_empty() {
        INDEX_HTML.to_owned()
    } else {
        rel
    };
    let (rel, bytes) = match source.read(&rel).await {
        Ok(Some(b)) => (rel, b),
        Ok(None) => {
            let last = rel.rsplit('/').next().unwrap_or("");
            if last.contains('.') {
                return plain(StatusCode::NOT_FOUND, "not found");
            }
            // SPA route (`/perform`): the app's router takes over.
            match source.read(INDEX_HTML).await {
                Ok(Some(b)) => (INDEX_HTML.to_owned(), b),
                Ok(None) => return plain(StatusCode::NOT_FOUND, "index.html is missing"),
                Err(e) => {
                    tracing::warn!(error = %e, "reading the Studio index failed");
                    return plain(StatusCode::INTERNAL_SERVER_ERROR, "read error");
                }
            }
        }
        Err(e) => {
            tracing::warn!(path = %rel, error = %e, "reading a Studio file failed");
            return plain(StatusCode::INTERNAL_SERVER_ERROR, "read error");
        }
    };
    let tag = etag(&bytes);
    let ctype = content_type(&rel);
    let mut builder = Response::builder()
        .header(header::CONTENT_TYPE, ctype)
        .header(
            header::CACHE_CONTROL,
            if is_immutable(&rel) {
                IMMUTABLE
            } else {
                NO_CACHE
            },
        )
        .header(header::ETAG, tag.as_str());
    if ctype.starts_with("text/html") {
        builder = builder
            .header(header::CONTENT_SECURITY_POLICY, CONTENT_SECURITY_POLICY)
            .header(header::X_FRAME_OPTIONS, "DENY");
    }
    let not_modified = if_none_match(req_headers, &tag);
    let response = if not_modified {
        builder.status(StatusCode::NOT_MODIFIED).body(Body::empty())
    } else if method == Method::HEAD {
        builder
            .header(header::CONTENT_LENGTH, bytes.len())
            .body(Body::empty())
    } else {
        builder.body(Body::from(bytes))
    };
    match response {
        Ok(mut r) => {
            isolation_headers(r.headers_mut());
            r
        }
        Err(e) => {
            tracing::warn!(error = %e, "building a static response failed");
            plain(StatusCode::INTERNAL_SERVER_ERROR, "internal error")
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;

    #[test]
    fn sanitize_refuses_escapes_and_hidden_files() {
        assert_eq!(sanitize_path("/").as_deref(), Some(""));
        assert_eq!(sanitize_path("").as_deref(), Some(""));
        assert_eq!(
            sanitize_path("/assets/index-Ab1.js").as_deref(),
            Some("assets/index-Ab1.js")
        );
        assert_eq!(sanitize_path("//a///b/").as_deref(), Some("a/b"));
        assert_eq!(sanitize_path("/a%20b.txt").as_deref(), Some("a b.txt"));
        assert_eq!(sanitize_path("/perform?x=1").as_deref(), Some("perform"));
        for bad in [
            "/../etc/passwd",
            "/assets/../../x",
            "/%2e%2e/x",
            "/%2E%2E%2Fx",
            "/a%2fb",
            "/a%5cb",
            "/..%5c..%5cwin.ini",
            "/.env",
            "/.git/config",
            "/./x",
            "/a/%00",
            "/C:/Windows",
            "/a%zz",
            "/a%",
            "/%ff%fe",
            "/a\\b",
        ] {
            assert_eq!(sanitize_path(bad), None, "{bad}");
        }
    }

    #[test]
    fn content_types_and_caching() {
        assert_eq!(content_type("index.html"), "text/html; charset=utf-8");
        assert_eq!(
            content_type("assets/x.JS"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(content_type("assets/a.css"), "text/css; charset=utf-8");
        assert_eq!(content_type("assets/f.woff2"), "font/woff2");
        assert_eq!(content_type("assets/m.wasm"), "application/wasm");
        assert_eq!(content_type("x.js.map"), "application/json");
        assert_eq!(content_type("README"), "application/octet-stream");
        assert!(is_immutable("assets/index-abc.js"));
        assert!(!is_immutable("index.html"));
        assert!(is_api_path("/api/v1/x"));
        assert!(is_api_path("/ws"));
        assert!(is_api_path("/metrics"));
        assert!(!is_api_path("/apis"));
        assert!(!is_api_path("/perform"));
    }

    static FILES: &[EmbeddedFile] = &[
        EmbeddedFile {
            path: "index.html",
            bytes: b"<!doctype html><div id=root></div>",
        },
        EmbeddedFile {
            path: "assets/app-1.js",
            bytes: b"console.log(1)",
        },
    ];

    async fn body(r: Response) -> Vec<u8> {
        use http_body_util::BodyExt as _;
        r.into_body().collect().await.unwrap().to_bytes().to_vec()
    }

    #[tokio::test]
    async fn serves_embedded_files_with_spa_fallback() {
        let src = StudioSource::embedded(FILES).unwrap();
        let h = HeaderMap::new();
        let r = serve(Some(&src), &Method::GET, "/", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()["cross-origin-embedder-policy"],
            HeaderValue::from_static("require-corp")
        );
        assert_eq!(
            r.headers()["cross-origin-opener-policy"],
            HeaderValue::from_static("same-origin")
        );
        assert_eq!(r.headers()[header::CACHE_CONTROL], "no-cache");
        assert!(r.headers().contains_key(header::CONTENT_SECURITY_POLICY));
        let tag = r.headers()[header::ETAG].clone();
        assert_eq!(body(r).await, FILES[0].bytes);

        let r = serve(Some(&src), &Method::GET, "/assets/app-1.js", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers()[header::CACHE_CONTROL], IMMUTABLE);
        assert!(!r.headers().contains_key(header::CONTENT_SECURITY_POLICY));
        assert_eq!(
            r.headers()[header::CONTENT_TYPE],
            "text/javascript; charset=utf-8"
        );

        // SPA routes fall back to the index; missing assets do not.
        let r = serve(Some(&src), &Method::GET, "/perform/mixer", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body(r).await, FILES[0].bytes);
        let r = serve(Some(&src), &Method::GET, "/assets/gone-2.js", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = serve(Some(&src), &Method::GET, "/api/v1/nope", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        let r = serve(Some(&src), &Method::GET, "/../x", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);

        // Conditional GET, HEAD, other methods.
        let mut cond = HeaderMap::new();
        cond.insert(header::IF_NONE_MATCH, tag);
        let r = serve(Some(&src), &Method::GET, "/index.html", &cond).await;
        assert_eq!(r.status(), StatusCode::NOT_MODIFIED);
        let r = serve(Some(&src), &Method::HEAD, "/", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(
            r.headers()[header::CONTENT_LENGTH],
            FILES[0].bytes.len().to_string().as_str()
        );
        assert!(body(r).await.is_empty());
        let r = serve(Some(&src), &Method::POST, "/", &h).await;
        assert_eq!(r.status(), StatusCode::METHOD_NOT_ALLOWED);

        // No Studio configured.
        let r = serve(None, &Method::GET, "/", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn directory_source_stays_below_its_root() {
        let tmp = tempfile::tempdir().unwrap();
        let root = tmp.path().join("dist");
        std::fs::create_dir_all(root.join("assets")).unwrap();
        std::fs::write(root.join("index.html"), "<html>").unwrap();
        std::fs::write(root.join("assets/a-1.css"), "body{}").unwrap();
        std::fs::write(tmp.path().join("secret.txt"), "secret").unwrap();
        #[cfg(unix)]
        std::os::unix::fs::symlink(tmp.path().join("secret.txt"), root.join("leak.txt")).unwrap();
        let src = StudioSource::dir(&root).unwrap();
        let h = HeaderMap::new();
        let r = serve(Some(&src), &Method::GET, "/assets/a-1.css", &h).await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(body(r).await, b"body{}");
        let r = serve(Some(&src), &Method::GET, "/../secret.txt", &h).await;
        assert_eq!(r.status(), StatusCode::NOT_FOUND);
        #[cfg(unix)]
        {
            let r = serve(Some(&src), &Method::GET, "/leak.txt", &h).await;
            assert_eq!(r.status(), StatusCode::NOT_FOUND, "symlink out of the root");
        }
        // A directory is not a file; its name has no extension, so it falls back.
        let r = serve(Some(&src), &Method::GET, "/assets", &h).await;
        assert_eq!(body(r).await, b"<html>");

        assert!(matches!(
            StudioSource::dir(tmp.path()),
            Err(StudioError::NoIndex(_))
        ));
        assert!(matches!(
            StudioSource::dir(tmp.path().join("missing")),
            Err(StudioError::Io { .. })
        ));
        static NO_INDEX: &[EmbeddedFile] = &[EmbeddedFile {
            path: "a.js",
            bytes: b"",
        }];
        assert!(StudioSource::embedded(NO_INDEX).is_err());
    }
}
