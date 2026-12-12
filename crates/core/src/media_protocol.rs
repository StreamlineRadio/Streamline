//! The read-only `streamline-media://` protocol: cover art thumbnails and waveform peaks from
//! `<appData>/cache/`, by song id. The URL never names a file. The handler checks the id and the
//! size or level against a fixed shape and builds the path itself, so nothing outside the cache
//! can be asked for.
//!
//! The cache layout is `art/<size>/<songId>.jpg` and `peaks/<level>/<songId>.bin`. `art_path` and
//! `peaks_path` are its one definition, for this handler and for whatever writes the files.

use std::fmt::Display;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use http::response::Builder;
use http::{Method, Request, Response, StatusCode, Uri, header};

pub const SCHEME: &str = "streamline-media";

/// Linux and macOS webviews send `streamline-media://localhost/...`, WebView2 sends
/// `http://streamline-media.localhost/...`. A URL written as `streamline-media://art/<songId>`
/// has the kind in the host instead.
const LOCAL_HOSTS: [&str; 2] = ["localhost", "streamline-media.localhost"];

const ART_SIZES: [u32; 2] = [64, 256];
const PEAK_LEVELS: [u8; 3] = [0, 1, 2];

/// `songs.id`: 32 lowercase hex digits.
const SONG_ID_LENGTH: usize = 32;

/// Answers one request from the cache. It reads a file, so call it off the main thread.
pub fn respond(cache_dir: &Path, request: &Request<Vec<u8>>) -> Response<Vec<u8>> {
    if request.method() != Method::GET {
        return builder(StatusCode::METHOD_NOT_ALLOWED)
            .header(header::ALLOW, "GET")
            .body(Vec::new())
            .expect("a response with valid headers builds");
    }
    let (path, content_type) = match locate(cache_dir, request.uri()) {
        Ok(found) => found,
        Err(status) => return empty(status),
    };
    match std::fs::read(&path) {
        Ok(bytes) => builder(StatusCode::OK)
            .header(header::CONTENT_TYPE, content_type)
            .body(bytes)
            .expect("a response with valid headers builds"),
        Err(err) if err.kind() == ErrorKind::NotFound => empty(StatusCode::NOT_FOUND),
        Err(err) => {
            tracing::warn!(path = %path.display(), %err, "cannot read a media cache entry");
            empty(StatusCode::INTERNAL_SERVER_ERROR)
        }
    }
}

pub fn art_path(cache_dir: &Path, song_id: &str, size: u32) -> PathBuf {
    cache_dir
        .join("art")
        .join(size.to_string())
        .join(format!("{song_id}.jpg"))
}

pub fn peaks_path(cache_dir: &Path, song_id: &str, level: u8) -> PathBuf {
    cache_dir
        .join("peaks")
        .join(level.to_string())
        .join(format!("{song_id}.bin"))
}

/// The cache file a URL asks for and its content type. The path comes from the checked pieces
/// only, never from the URL text.
fn locate(cache_dir: &Path, uri: &Uri) -> Result<(PathBuf, &'static str), StatusCode> {
    let host = uri.host().filter(|host| !LOCAL_HOSTS.contains(host));
    let path = uri.path().strip_prefix('/').unwrap_or(uri.path());
    let segments: Vec<&str> = host.into_iter().chain(path.split('/')).collect();
    let [kind, song_id] = segments[..] else {
        return Err(StatusCode::NOT_FOUND);
    };
    match kind {
        "art" => {
            let size = fixed_value(&ART_SIZES, query_value(uri, "size"));
            match (size, is_song_id(song_id)) {
                (Some(size), true) => Ok((art_path(cache_dir, song_id, size), "image/jpeg")),
                _ => Err(StatusCode::BAD_REQUEST),
            }
        }
        "peaks" => {
            let level = fixed_value(&PEAK_LEVELS, query_value(uri, "level"));
            match (level, is_song_id(song_id)) {
                (Some(level), true) => Ok((
                    peaks_path(cache_dir, song_id, level),
                    "application/octet-stream",
                )),
                _ => Err(StatusCode::BAD_REQUEST),
            }
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

fn is_song_id(text: &str) -> bool {
    text.len() == SONG_ID_LENGTH
        && text
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
}

fn query_value<'a>(uri: &'a Uri, key: &str) -> Option<&'a str> {
    uri.query()?
        .split('&')
        .find_map(|pair| pair.strip_prefix(key)?.strip_prefix('='))
}

/// The candidate whose plain decimal form is exactly `given`.
fn fixed_value<T: Copy + Display>(candidates: &[T], given: Option<&str>) -> Option<T> {
    let given = given?;
    candidates
        .iter()
        .copied()
        .find(|candidate| candidate.to_string() == given)
}

/// Every answer, errors included, is readable by the webview's `fetch`, so the UI can tell a 404
/// from a network failure and show a placeholder.
fn builder(status: StatusCode) -> Builder {
    Response::builder()
        .status(status)
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
}

fn empty(status: StatusCode) -> Response<Vec<u8>> {
    builder(status)
        .body(Vec::new())
        .expect("a response with a status builds")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const SONG_ID: &str = "d2cb26a4358f79c069d3542f5dfec22b";

    fn get(cache_dir: &Path, uri: &str) -> Response<Vec<u8>> {
        request(cache_dir, Method::GET, uri)
    }

    fn request(cache_dir: &Path, method: Method, uri: &str) -> Response<Vec<u8>> {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .body(b"overwritten".to_vec())
            .expect("a valid request");
        respond(cache_dir, &request)
    }

    fn content_type(response: &Response<Vec<u8>>) -> &str {
        response.headers()[header::CONTENT_TYPE].to_str().unwrap()
    }

    fn store(path: PathBuf, bytes: &[u8]) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, bytes).unwrap();
    }

    #[test]
    fn serves_each_art_size_by_song_id() {
        let cache = tempfile::tempdir().unwrap();
        store(art_path(cache.path(), SONG_ID, 64), b"small");
        store(art_path(cache.path(), SONG_ID, 256), b"large");

        let small = get(
            cache.path(),
            &format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
        );
        let large = get(
            cache.path(),
            &format!("streamline-media://localhost/art/{SONG_ID}?size=256"),
        );

        assert_eq!(small.status(), StatusCode::OK);
        assert_eq!(content_type(&small), "image/jpeg");
        assert_eq!(small.body(), b"small");
        assert_eq!(large.status(), StatusCode::OK);
        assert_eq!(large.body(), b"large");
    }

    #[test]
    fn serves_all_three_peak_levels_by_song_id() {
        let cache = tempfile::tempdir().unwrap();
        for level in 0..=2u8 {
            store(peaks_path(cache.path(), SONG_ID, level), &[level; 4]);
        }

        for level in 0..=2u8 {
            let response = get(
                cache.path(),
                &format!("streamline-media://localhost/peaks/{SONG_ID}?level={level}"),
            );

            assert_eq!(response.status(), StatusCode::OK, "level {level}");
            assert_eq!(content_type(&response), "application/octet-stream");
            assert_eq!(response.body(), &[level; 4], "level {level}");
        }
    }

    #[test]
    fn answers_to_the_url_form_of_every_platform() {
        let cache = tempfile::tempdir().unwrap();
        store(art_path(cache.path(), SONG_ID, 64), b"small");

        for uri in [
            format!("http://streamline-media.localhost/art/{SONG_ID}?size=64"),
            format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
            format!("streamline-media://art/{SONG_ID}?size=64"),
        ] {
            let response = get(cache.path(), &uri);

            assert_eq!(response.status(), StatusCode::OK, "{uri}");
            assert_eq!(response.body(), b"small", "{uri}");
        }
    }

    #[test]
    fn unknown_art_and_peaks_are_not_found() {
        let cache = tempfile::tempdir().unwrap();
        store(art_path(cache.path(), SONG_ID, 64), b"small");
        store(peaks_path(cache.path(), SONG_ID, 0), b"coarse");

        for uri in [
            format!("streamline-media://localhost/art/{SONG_ID}?size=256"),
            format!("streamline-media://localhost/peaks/{SONG_ID}?level=2"),
            "streamline-media://localhost/art/00000000000000000000000000000000?size=64".to_owned(),
            "streamline-media://localhost/peaks/00000000000000000000000000000000?level=0"
                .to_owned(),
        ] {
            let response = get(cache.path(), &uri);

            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{uri}");
            assert!(response.body().is_empty(), "{uri}");
        }
    }

    #[test]
    fn unknown_kinds_and_other_routes_are_not_found() {
        let cache = tempfile::tempdir().unwrap();

        for uri in [
            "streamline-media://localhost/",
            "streamline-media://localhost/art",
            "streamline-media://localhost/audio/d2cb26a4358f79c069d3542f5dfec22b",
            "streamline-media://localhost/art/d2cb26a4358f79c069d3542f5dfec22b/extra?size=64",
        ] {
            assert_eq!(
                get(cache.path(), uri).status(),
                StatusCode::NOT_FOUND,
                "{uri}"
            );
        }
    }

    #[test]
    fn size_and_level_must_be_one_of_the_fixed_values() {
        let cache = tempfile::tempdir().unwrap();
        for size in [64, 128, 256] {
            store(art_path(cache.path(), SONG_ID, size), b"art");
        }
        for level in 0..=3u8 {
            store(peaks_path(cache.path(), SONG_ID, level), b"peaks");
        }

        for query in [
            "art/{id}",
            "art/{id}?size=",
            "art/{id}?size=128",
            "art/{id}?size=064",
            "art/{id}?size=64/../../x",
            "art/{id}?size=-64",
            "art/{id}?sizes=64",
            "peaks/{id}",
            "peaks/{id}?level=3",
            "peaks/{id}?level=00",
            "peaks/{id}?level=-1",
            "peaks/{id}?size=64",
        ] {
            let uri = format!(
                "streamline-media://localhost/{}",
                query.replace("{id}", SONG_ID)
            );

            assert_eq!(
                get(cache.path(), &uri).status(),
                StatusCode::BAD_REQUEST,
                "{uri}"
            );
        }
    }

    #[test]
    fn other_query_parameters_are_ignored() {
        let cache = tempfile::tempdir().unwrap();
        store(art_path(cache.path(), SONG_ID, 64), b"small");

        let response = get(
            cache.path(),
            &format!("streamline-media://localhost/art/{SONG_ID}?v=3&size=64&x=1"),
        );

        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(response.body(), b"small");
    }

    #[test]
    fn refuses_path_traversal_and_never_leaves_the_cache() {
        let root = tempfile::tempdir().unwrap();
        let cache_dir = root.path().join("cache");
        fs::create_dir_all(&cache_dir).unwrap();
        for secret in ["secret.jpg", "secret.bin", "secret"] {
            fs::write(root.path().join(secret), b"outside the cache").unwrap();
        }
        store(art_path(&cache_dir, SONG_ID, 64), b"small");

        let attempts = [
            ("art/..?size=64", StatusCode::BAD_REQUEST),
            ("art/%2e%2e?size=64", StatusCode::BAD_REQUEST),
            ("art/..%2f..%2fsecret?size=64", StatusCode::BAD_REQUEST),
            ("art/..%5c..%5csecret?size=64", StatusCode::BAD_REQUEST),
            ("peaks/..%2f..%2fsecret?level=0", StatusCode::BAD_REQUEST),
            ("art/../../secret?size=64", StatusCode::NOT_FOUND),
            ("art/../../../secret.jpg?size=64", StatusCode::NOT_FOUND),
            ("peaks/../../secret.bin?level=0", StatusCode::NOT_FOUND),
            ("art//secret?size=64", StatusCode::NOT_FOUND),
            ("art/%2Fetc%2Fpasswd?size=64", StatusCode::BAD_REQUEST),
            (
                "art/D2CB26A4358F79C069D3542F5DFEC22B?size=64",
                StatusCode::BAD_REQUEST,
            ),
            (
                "art/d2cb26a4358f79c069d3542f5dfec22b.jpg?size=64",
                StatusCode::BAD_REQUEST,
            ),
            (
                "art/d2cb26a4358f79c069d3542f5dfec22?size=64",
                StatusCode::BAD_REQUEST,
            ),
            (
                "art/d2cb26a4358f79c069d3542f5dfec22bb?size=64",
                StatusCode::BAD_REQUEST,
            ),
            (
                "art/d2cb26a4358f79c069d3542f5dfec2%00?size=64",
                StatusCode::BAD_REQUEST,
            ),
            ("art/%00?size=64", StatusCode::BAD_REQUEST),
            ("art/?size=64", StatusCode::BAD_REQUEST),
        ];

        for (route, expected) in attempts {
            for origin in [
                "streamline-media://localhost/",
                "http://streamline-media.localhost/",
            ] {
                let uri = format!("{origin}{route}");
                let response = get(&cache_dir, &uri);

                assert_eq!(response.status(), expected, "{uri}");
                assert!(response.body().is_empty(), "{uri}");
            }
        }
    }

    #[test]
    fn the_only_way_to_a_file_is_its_song_id() {
        let cache = tempfile::tempdir().unwrap();
        store(cache.path().join("art").join("64").join("cover.jpg"), b"x");
        store(cache.path().join("streamline.db"), b"x");
        store(
            cache.path().join("plugins").join(format!("{SONG_ID}.jpg")),
            b"x",
        );

        for route in [
            "art/cover?size=64",
            "art/cover.jpg?size=64",
            "plugins/d2cb26a4358f79c069d3542f5dfec22b.jpg",
            "streamline.db",
        ] {
            let uri = format!("streamline-media://localhost/{route}");
            assert!(!get(cache.path(), &uri).status().is_success(), "{uri}");
        }
    }

    #[test]
    fn refuses_every_method_but_get_and_changes_nothing() {
        let cache = tempfile::tempdir().unwrap();
        let art = art_path(cache.path(), SONG_ID, 64);
        store(art.clone(), b"small");
        let uri = format!("streamline-media://localhost/art/{SONG_ID}?size=64");

        for method in [
            Method::POST,
            Method::PUT,
            Method::PATCH,
            Method::DELETE,
            Method::HEAD,
            Method::OPTIONS,
        ] {
            let response = request(cache.path(), method.clone(), &uri);

            assert_eq!(
                response.status(),
                StatusCode::METHOD_NOT_ALLOWED,
                "{method}"
            );
            assert_eq!(response.headers()[header::ALLOW], "GET", "{method}");
            assert!(response.body().is_empty(), "{method}");
        }
        assert_eq!(fs::read(art).unwrap(), b"small");
    }

    #[test]
    fn a_write_to_an_unknown_song_creates_nothing() {
        let cache = tempfile::tempdir().unwrap();

        request(
            cache.path(),
            Method::PUT,
            &format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
        );

        assert_eq!(fs::read_dir(cache.path()).unwrap().count(), 0);
    }

    #[test]
    fn every_response_lets_the_webview_read_it() {
        let cache = tempfile::tempdir().unwrap();
        store(art_path(cache.path(), SONG_ID, 64), b"small");

        for uri in [
            format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
            format!("streamline-media://localhost/art/{SONG_ID}?size=256"),
            "streamline-media://localhost/art/nope".to_owned(),
        ] {
            let response = get(cache.path(), &uri);

            assert_eq!(
                response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                "*",
                "{uri}"
            );
        }
    }

    #[test]
    fn a_cache_entry_that_cannot_be_read_is_a_server_error() {
        let cache = tempfile::tempdir().unwrap();
        fs::create_dir_all(art_path(cache.path(), SONG_ID, 64)).unwrap();

        let response = get(
            cache.path(),
            &format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
        );

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }
}
