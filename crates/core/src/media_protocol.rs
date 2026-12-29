//! The read-only `streamline-media://` protocol: cover art thumbnails and waveform peaks from
//! `<appData>/cache/`, by song id. The URL never names a file. The handler checks the id and the
//! size or level against a fixed shape and builds the path itself, so nothing outside the cache
//! can be asked for.
//!
//! The cache layout is `art/<size>/<songId>.jpg` or `.png`, and `peaks/<level>/<songId>.bin`.
//! `art_path` and `peaks_path` are its one definition, for this handler and for whatever writes the
//! files.

use std::fmt::Display;
use std::fs::{self, File};
use std::io::{self, ErrorKind, Read};
#[cfg(unix)]
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use http::response::Builder;
use http::{HeaderValue, Method, Request, Response, StatusCode, Uri, header};

pub const SCHEME: &str = "streamline-media";

/// The webview's URLs are `streamline-media://localhost/...` (Linux and macOS) and
/// `http://streamline-media.localhost/...` (Windows), which wry turns into the first form before
/// the handler runs. A URL written as `streamline-media://art/<songId>` has the kind in the host
/// instead.
const LOCAL_HOST: &str = "localhost";

/// The thumbnails of a cover, by the length of their longest side in pixels.
pub const ART_SIZES: [u32; 2] = [64, 256];
const PEAK_LEVELS: [u8; 3] = [0, 1, 2];

/// What the thumbnails of a cover are. A song has all of them in one format.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArtFormat {
    Jpeg,
    /// For a cover that is see-through somewhere, which a JPEG can't be.
    Png,
}

impl ArtFormat {
    pub const ALL: [ArtFormat; 2] = [ArtFormat::Jpeg, ArtFormat::Png];

    fn extension(self) -> &'static str {
        match self {
            ArtFormat::Jpeg => "jpg",
            ArtFormat::Png => "png",
        }
    }

    fn content_type(self) -> &'static str {
        match self {
            ArtFormat::Jpeg => "image/jpeg",
            ArtFormat::Png => "image/png",
        }
    }
}

/// `songs.id`: 32 lowercase hex digits.
const SONG_ID_LENGTH: usize = 32;

/// A cache file bigger than this is not served. Art thumbnails and peaks stay far below it.
const MAX_FILE_BYTES: u64 = 64 * 1024 * 1024;

/// Answers one request from the cache. It reads a file, so call it off the main thread.
///
/// Only a webview page whose `Origin` is in `app_origins` may read the answer through `fetch`.
pub fn respond(
    cache_dir: &Path,
    app_origins: &[String],
    request: &Request<Vec<u8>>,
) -> Response<Vec<u8>> {
    let origin = request
        .headers()
        .get(header::ORIGIN)
        .filter(|origin| app_origins.iter().any(|allowed| allowed == *origin));
    if request.method() != Method::GET {
        return builder(StatusCode::METHOD_NOT_ALLOWED, origin)
            .header(header::ALLOW, "GET")
            .body(Vec::new())
            .expect("a response with valid headers builds");
    }
    let candidates = match locate(cache_dir, request.uri()) {
        Ok(candidates) => candidates,
        Err(status) => return empty(status, origin),
    };
    for (path, content_type) in candidates {
        match read_cache_file(&path) {
            Ok(bytes) => {
                return builder(StatusCode::OK, origin)
                    .header(header::CONTENT_TYPE, content_type)
                    .body(bytes)
                    .expect("a response with valid headers builds");
            }
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => {
                tracing::warn!(path = %path.display(), %err, "cannot serve a media cache entry");
                return empty(StatusCode::INTERNAL_SERVER_ERROR, origin);
            }
        }
    }
    empty(StatusCode::NOT_FOUND, origin)
}

/// Reads a regular file of a sane size. It opens the path once and checks the open handle, so
/// nothing swapped into the cache after a check can slip through. On Unix the open refuses a
/// symlink and never waits on a pipe, so a link can't lead out of the cache and a pipe can't
/// block the thread.
fn read_cache_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut options = fs::OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK);
    #[cfg(not(unix))]
    {
        if fs::symlink_metadata(path)?.is_symlink() {
            return Err(io::Error::other("a symlink"));
        }
    }
    read_regular_file(options.open(path)?)
}

/// Reads the whole file, or fails without reading when it is not a regular file or is too big.
fn read_regular_file(file: File) -> io::Result<Vec<u8>> {
    let metadata = file.metadata()?;
    if !metadata.is_file() {
        return Err(io::Error::other("not a regular file"));
    }
    if metadata.len() > MAX_FILE_BYTES {
        return Err(io::Error::from(ErrorKind::FileTooLarge));
    }
    let mut bytes = Vec::with_capacity(metadata.len() as usize);
    file.take(MAX_FILE_BYTES + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > MAX_FILE_BYTES {
        return Err(io::Error::from(ErrorKind::FileTooLarge));
    }
    Ok(bytes)
}

pub fn art_path(cache_dir: &Path, song_id: &str, size: u32, format: ArtFormat) -> PathBuf {
    cache_dir
        .join("art")
        .join(size.to_string())
        .join(format!("{song_id}.{}", format.extension()))
}

pub fn peaks_path(cache_dir: &Path, song_id: &str, level: u8) -> PathBuf {
    cache_dir
        .join("peaks")
        .join(level.to_string())
        .join(format!("{song_id}.bin"))
}

/// The cache files that a URL can ask for, each with its content type. The cache has at most one of
/// them. The paths come from the checked pieces only, never from the URL text.
fn locate(cache_dir: &Path, uri: &Uri) -> Result<Vec<(PathBuf, &'static str)>, StatusCode> {
    let host = uri.host().filter(|host| *host != LOCAL_HOST);
    let path = uri.path().strip_prefix('/').unwrap_or(uri.path());
    let segments: Vec<&str> = host.into_iter().chain(path.split('/')).collect();
    let [kind, song_id] = segments[..] else {
        return Err(StatusCode::NOT_FOUND);
    };
    match kind {
        "art" => {
            let size = fixed_value(&ART_SIZES, query_value(uri, "size"));
            match (size, is_song_id(song_id)) {
                (Some(size), true) => Ok(ArtFormat::ALL
                    .map(|format| {
                        let path = art_path(cache_dir, song_id, size, format);
                        (path, format.content_type())
                    })
                    .into()),
                _ => Err(StatusCode::BAD_REQUEST),
            }
        }
        "peaks" => {
            let level = fixed_value(&PEAK_LEVELS, query_value(uri, "level"));
            match (level, is_song_id(song_id)) {
                (Some(level), true) => Ok(vec![(
                    peaks_path(cache_dir, song_id, level),
                    "application/octet-stream",
                )]),
                _ => Err(StatusCode::BAD_REQUEST),
            }
        }
        _ => Err(StatusCode::NOT_FOUND),
    }
}

/// Whether `text` has the shape of a `songs.id`, the only name the cache files go by.
pub fn is_song_id(text: &str) -> bool {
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

/// Every answer, errors included, is readable by the app's own pages through `fetch`, so the UI
/// can tell a 404 from a network failure and show a placeholder. `Vary` is always there, so a
/// cached answer for an image is not reused for a `fetch` that then fails CORS.
fn builder(status: StatusCode, app_origin: Option<&HeaderValue>) -> Builder {
    let builder = Response::builder()
        .status(status)
        .header(header::VARY, "Origin");
    match app_origin {
        Some(origin) => builder.header(header::ACCESS_CONTROL_ALLOW_ORIGIN, origin),
        None => builder,
    }
}

fn empty(status: StatusCode, app_origin: Option<&HeaderValue>) -> Response<Vec<u8>> {
    builder(status, app_origin)
        .body(Vec::new())
        .expect("a response with a status builds")
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    const SONG_ID: &str = "d2cb26a4358f79c069d3542f5dfec22b";

    fn app_origins() -> Vec<String> {
        vec![
            "tauri://localhost".to_owned(),
            "http://tauri.localhost".to_owned(),
        ]
    }

    fn get(cache_dir: &Path, uri: &str) -> Response<Vec<u8>> {
        request(cache_dir, Method::GET, uri)
    }

    fn request(cache_dir: &Path, method: Method, uri: &str) -> Response<Vec<u8>> {
        send(cache_dir, method, None, uri)
    }

    fn get_from(cache_dir: &Path, origin: &str, uri: &str) -> Response<Vec<u8>> {
        send(cache_dir, Method::GET, Some(origin), uri)
    }

    fn send(
        cache_dir: &Path,
        method: Method,
        origin: Option<&str>,
        uri: &str,
    ) -> Response<Vec<u8>> {
        let mut request = Request::builder().method(method).uri(uri);
        if let Some(origin) = origin {
            request = request.header(header::ORIGIN, origin);
        }
        let request = request
            .body(b"overwritten".to_vec())
            .expect("a valid request");
        respond(cache_dir, &app_origins(), &request)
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
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );
        store(
            art_path(cache.path(), SONG_ID, 256, ArtFormat::Jpeg),
            b"large",
        );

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
    fn serves_a_see_through_cover_as_a_png() {
        let cache = tempfile::tempdir().unwrap();
        for size in ART_SIZES {
            let path = art_path(cache.path(), SONG_ID, size, ArtFormat::Png);
            store(path, &size.to_le_bytes());
        }

        for size in ART_SIZES {
            for host in ["localhost/", ""] {
                let uri = format!("streamline-media://{host}art/{SONG_ID}?size={size}");
                let response = get(cache.path(), &uri);

                assert_eq!(response.status(), StatusCode::OK, "{uri}");
                assert_eq!(content_type(&response), "image/png", "{uri}");
                assert_eq!(response.body(), &size.to_le_bytes(), "{uri}");
            }
        }
        let by_name = format!("streamline-media://localhost/art/{SONG_ID}.png?size=64");
        assert_eq!(
            get(cache.path(), &by_name).status(),
            StatusCode::BAD_REQUEST
        );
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
    fn answers_to_the_url_forms_a_webview_sends() {
        let cache = tempfile::tempdir().unwrap();
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );

        for uri in [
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
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );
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
            store(
                art_path(cache.path(), SONG_ID, size, ArtFormat::Jpeg),
                b"art",
            );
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
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );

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
        store(art_path(&cache_dir, SONG_ID, 64, ArtFormat::Jpeg), b"small");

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
            let uri = format!("streamline-media://localhost/{route}");
            let response = get(&cache_dir, &uri);

            assert_eq!(response.status(), expected, "{uri}");
            assert!(response.body().is_empty(), "{uri}");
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
        let art = art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg);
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
    fn the_apps_own_origins_can_read_every_answer() {
        let cache = tempfile::tempdir().unwrap();
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );

        for origin in app_origins() {
            for (uri, status) in [
                (
                    format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
                    StatusCode::OK,
                ),
                (
                    format!("streamline-media://localhost/art/{SONG_ID}?size=256"),
                    StatusCode::NOT_FOUND,
                ),
                (
                    "streamline-media://localhost/art/nope".to_owned(),
                    StatusCode::BAD_REQUEST,
                ),
            ] {
                let response = get_from(cache.path(), &origin, &uri);

                assert_eq!(response.status(), status, "{origin} {uri}");
                assert_eq!(
                    response.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
                    origin.as_str(),
                    "{origin} {uri}"
                );
                assert_eq!(response.headers()[header::VARY], "Origin", "{origin} {uri}");
            }
        }
    }

    #[test]
    fn other_origins_cannot_read_an_answer() {
        let cache = tempfile::tempdir().unwrap();
        store(
            art_path(cache.path(), SONG_ID, 64, ArtFormat::Jpeg),
            b"small",
        );
        let uri = format!("streamline-media://localhost/art/{SONG_ID}?size=64");

        for origin in [
            "http://plugin.localhost",
            "https://example.com",
            "null",
            "tauri://localhost.example.com",
            "http://tauri.localhost:1420",
            "*",
            "",
        ] {
            let response = get_from(cache.path(), origin, &uri);

            assert_eq!(response.status(), StatusCode::OK, "{origin}");
            assert!(
                !response
                    .headers()
                    .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN),
                "{origin}"
            );
            assert_eq!(response.headers()[header::VARY], "Origin", "{origin}");
        }
        let without_origin = get(cache.path(), &uri);
        assert!(
            !without_origin
                .headers()
                .contains_key(header::ACCESS_CONTROL_ALLOW_ORIGIN)
        );
        assert_eq!(without_origin.headers()[header::VARY], "Origin");
    }

    #[test]
    fn a_cache_entry_that_cannot_be_read_is_a_server_error() {
        for format in ArtFormat::ALL {
            let cache = tempfile::tempdir().unwrap();
            fs::create_dir_all(art_path(cache.path(), SONG_ID, 64, format)).unwrap();

            let response = get(
                cache.path(),
                &format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
            );

            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        }
    }

    #[test]
    #[cfg(unix)]
    fn a_symlink_in_the_cache_is_not_followed() {
        for format in ArtFormat::ALL {
            let root = tempfile::tempdir().unwrap();
            let cache_dir = root.path().join("cache");
            let secret = root.path().join("secret");
            fs::write(&secret, b"outside the cache").unwrap();
            let art = art_path(&cache_dir, SONG_ID, 64, format);
            fs::create_dir_all(art.parent().unwrap()).unwrap();
            std::os::unix::fs::symlink(&secret, &art).unwrap();

            let response = get(
                &cache_dir,
                &format!("streamline-media://localhost/art/{SONG_ID}?size=64"),
            );

            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert!(response.body().is_empty());
        }
    }

    #[test]
    fn a_cache_file_over_the_size_limit_is_not_read() {
        let cache = tempfile::tempdir().unwrap();
        let peaks = peaks_path(cache.path(), SONG_ID, 2);
        fs::create_dir_all(peaks.parent().unwrap()).unwrap();
        fs::File::create(&peaks)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();

        let response = get(
            cache.path(),
            &format!("streamline-media://localhost/peaks/{SONG_ID}?level=2"),
        );

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(response.body().is_empty());
    }

    #[test]
    #[cfg(unix)]
    fn a_pipe_in_the_cache_is_refused_without_blocking() {
        let cache = tempfile::tempdir().unwrap();
        let peaks = peaks_path(cache.path(), SONG_ID, 0);
        fs::create_dir_all(peaks.parent().unwrap()).unwrap();
        let made = std::process::Command::new("mkfifo")
            .arg(&peaks)
            .status()
            .unwrap();
        assert!(made.success());

        let response = get(
            cache.path(),
            &format!("streamline-media://localhost/peaks/{SONG_ID}?level=0"),
        );

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    #[cfg(unix)]
    fn an_opened_device_or_directory_is_refused_unread() {
        for path in ["/dev/zero", "/"] {
            let err = read_regular_file(fs::File::open(path).unwrap()).unwrap_err();

            assert_eq!(err.to_string(), "not a regular file", "{path}");
        }
    }

    #[test]
    fn an_opened_file_over_the_size_limit_is_refused_unread() {
        let cache = tempfile::tempdir().unwrap();
        let big = cache.path().join("big");
        fs::File::create(&big)
            .unwrap()
            .set_len(MAX_FILE_BYTES + 1)
            .unwrap();

        let err = read_regular_file(fs::File::open(big).unwrap()).unwrap_err();

        assert_eq!(err.kind(), ErrorKind::FileTooLarge);
    }

    #[test]
    fn an_opened_regular_file_is_read_whole() {
        let cache = tempfile::tempdir().unwrap();
        let small = cache.path().join("small");
        fs::write(&small, b"small").unwrap();

        assert_eq!(
            read_regular_file(fs::File::open(small).unwrap()).unwrap(),
            b"small"
        );
    }
}
