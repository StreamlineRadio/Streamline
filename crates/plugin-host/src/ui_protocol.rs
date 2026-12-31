//! The read-only `streamline-module://` protocol, which gives a webview the web UI of a module. It
//! goes by the id of the module and a name that its package has, and never by a path on the disk.
//!
//! | Path | What it gives |
//! |---|---|
//! | `/<module id>/` | the page that a frame opens, which the host writes. Its script loads the module |
//! | `/<module id>/settings` | the same page, for the part of the settings dialog that the module draws |
//! | `/<module id>/dialog` | the same page, for a dialog that the module opens |
//! | `/<module id>/page.js` | that script |
//! | `/page.js` | the same script, for the page of an error |
//! | `/<module id>/<SHA-256 of the package>/<path in ui/>` | a file of the module |
//!
//! The page has an origin of its own that nothing else has, whoever opens it (ADR 0005): the
//! sandbox is in its Content-Security-Policy. No file of a module can be a page that runs a script.

use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Instant;

use http::{HeaderValue, Method, Request, Response, StatusCode, Uri, header};
use percent_encoding::percent_decode_str;
use streamline_plugin_api::ModuleId;

use crate::UiFiles;
use crate::ui_reader::{Budget, NotRead, UiReader};

pub const SCHEME: &str = "streamline-module";

/// Where the webview finds the protocol. WebView2 has no schemes of an app, so wry gives it an
/// `http:` address there, and turns it back before the request comes here.
const ORIGIN: &str = if cfg!(windows) {
    "http://streamline-module.localhost"
} else {
    "streamline-module://localhost"
};

const HOST: &str = "localhost";

const PAGE_SCRIPT: &str = "page.js";

/// How many requests a module gets an answer to at once. A UI can have 5,000 files, in a few
/// windows. A page in an endless loop asks for this many in a second or two.
const REQUESTS: u64 = 20_000;

/// How many more a module gets every second after that.
const REQUESTS_PER_SECOND: u64 = 200;

/// The same for the pages that frames open, for all modules together. Every window opens one.
const PAGES: u64 = 1_000;

const PAGES_PER_SECOND: u64 = 20;

const HTML: &str = "text/html; charset=utf-8";

const JAVASCRIPT: &str = "text/javascript; charset=utf-8";

/// For what is not the page: opened as one, it runs no script and loads nothing.
const NOT_A_PAGE: &str = "default-src 'none'; sandbox";

/// The modules whose UI a webview may load. A module that is not in it has no page and no files,
/// so whoever starts and stops modules puts them in and takes them out.
#[derive(Debug)]
pub struct ModuleUis {
    by_module: Mutex<HashMap<ModuleId, ModuleUi>>,
    /// What is not surely of a module: a frame can go to the page of another one.
    others: Mutex<Requests>,
}

#[derive(Debug)]
struct ModuleUi {
    reader: Arc<UiReader>,
    requests: Requests,
}

/// How many of them still get an answer, and whether there were more.
#[derive(Debug)]
struct Requests {
    left: Budget,
    is_flood: bool,
}

/// Who asked for more than they get. Refusing that is not enough: every request takes memory in the
/// webview and in the app before it gets here.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Flooding {
    /// The ids of the modules.
    pub modules: Vec<String>,
    /// A module that opens pages without end, and nothing tells which.
    pub is_any: bool,
}

impl Requests {
    fn full(size: u64, per_second: u64) -> Self {
        Requests {
            left: Budget::full(size, per_second, Instant::now()),
            is_flood: false,
        }
    }

    fn count(&mut self) -> Result<(), StatusCode> {
        if self.left.take(1, Instant::now()) {
            Ok(())
        } else {
            self.is_flood = true;
            Err(StatusCode::TOO_MANY_REQUESTS)
        }
    }
}

impl Default for ModuleUis {
    fn default() -> Self {
        ModuleUis {
            by_module: Mutex::default(),
            others: Mutex::new(Requests::full(PAGES, PAGES_PER_SECOND)),
        }
    }
}

impl ModuleUis {
    /// Webviews may load this UI from now on, in place of another version of the module.
    pub fn allow(&self, module_id: ModuleId, files: UiFiles) {
        let ui = ModuleUi {
            reader: Arc::new(UiReader::start(files)),
            requests: Requests::full(REQUESTS, REQUESTS_PER_SECOND),
        };
        self.lock().insert(module_id, ui);
    }

    /// Webviews get nothing of the module any more. A page that is open keeps what it has, and goes
    /// on until its frame is closed.
    pub fn revoke(&self, module_id: &ModuleId) {
        self.lock().remove(module_id);
    }

    /// Since the last call.
    pub fn take_flooding(&self) -> Flooding {
        let mut by_module = self.lock();
        let modules = by_module.iter_mut().filter_map(|(module_id, ui)| {
            std::mem::take(&mut ui.requests.is_flood).then(|| module_id.to_string())
        });
        Flooding {
            modules: modules.collect(),
            is_any: std::mem::take(&mut lock(&self.others).is_flood),
        }
    }

    #[cfg(test)]
    pub(crate) fn has(&self, module_id: &ModuleId) -> bool {
        self.lock().contains_key(module_id)
    }

    /// Counts a request, whatever it asks for, or refuses it.
    fn count(&self, request: &Request<Vec<u8>>) -> Result<(), StatusCode> {
        // A frame that opens a page sends the first and not the second, in WebKitGTK and in WebView2.
        // A script can add the first by itself, but then it can't leave out the second.
        let headers = request.headers();
        let is_page = headers.contains_key(header::UPGRADE_INSECURE_REQUESTS)
            && !headers.contains_key(header::ORIGIN);
        match asked_by(request.uri()).filter(|_| !is_page) {
            Some(module_id) => match self.lock().get_mut(&module_id) {
                Some(ui) => ui.requests.count(),
                // It gets nothing. It can be a module that was just turned off.
                None => Ok(()),
            },
            None => lock(&self.others).count(),
        }
    }

    fn reader(&self, module_id: &ModuleId) -> Option<Arc<UiReader>> {
        Some(Arc::clone(&self.lock().get(module_id)?.reader))
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<ModuleId, ModuleUi>> {
        lock(&self.by_module)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Answers one request, without waiting for a disk: a file comes from the thread of its module.
/// `page_script` gives the script of the page.
pub fn respond(
    uis: &ModuleUis,
    page_script: impl FnOnce() -> Option<Vec<u8>>,
    request: &Request<Vec<u8>>,
    answer: impl FnOnce(Response<Vec<u8>>) + Send + 'static,
) {
    // First, so that what a module asks for in another way counts as well.
    let asked = uis.count(request).and_then(|()| find(uis, request.uri()));
    if request.method() != Method::GET {
        let mut refusal = error(StatusCode::METHOD_NOT_ALLOWED);
        refusal
            .headers_mut()
            .insert(header::ALLOW, HeaderValue::from_static("GET"));
        return answer(refusal);
    }
    match asked {
        Err(status) => answer(error(status)),
        Ok(Asked::PageScript) => answer(match page_script() {
            Some(script) => response(JAVASCRIPT, NOT_A_PAGE, script),
            None => {
                tracing::error!("the app has no script for the page of a module");
                error(StatusCode::INTERNAL_SERVER_ERROR)
            }
        }),
        Ok(Asked::Page(module_id, ui, entry)) => {
            let page = page(&module_id, ui.files(), entry);
            answer(response(HTML, &page_policy(&module_id), page.into_bytes()));
        }
        Ok(Asked::File(module_id, ui, name)) => ui.read(name.clone(), move |file| {
            answer(match file {
                Ok(bytes) => response(content_type(&name), NOT_A_PAGE, bytes),
                Err(NotRead::Missing) => error(StatusCode::NOT_FOUND),
                Err(NotRead::TooMuch) => error(StatusCode::TOO_MANY_REQUESTS),
                Err(NotRead::Failed(err)) => {
                    tracing::warn!(%module_id, name, %err, "cannot read a file of the UI of a module");
                    error(StatusCode::INTERNAL_SERVER_ERROR)
                }
            });
        }),
    }
}

/// Whether a URL with this path asks for a page of a module, and not for a file.
pub fn is_page(path: &str) -> bool {
    path.strip_prefix('/')
        .and_then(|path| path.split_once('/'))
        .is_some_and(|(module_id, page)| !module_id.is_empty() && entry_of(page).is_some())
}

/// The file in `ui/` that a page of a module starts with: the one in its window, in the settings
/// dialog or in a dialog of its own.
fn entry_of(page: &str) -> Option<&'static str> {
    match page {
        "" => Some("index.js"),
        "settings" => Some("settings.js"),
        "dialog" => Some("dialog.js"),
        _ => None,
    }
}

enum Asked {
    PageScript,
    /// With the file that it starts with.
    Page(ModuleId, Arc<UiReader>, &'static str),
    File(ModuleId, Arc<UiReader>, String),
}

/// The module that a script or a style asks a file for. The policy of its page only lets it ask
/// under its own path. The webview decodes the path before it compares the two, and takes the host in
/// capitals as well.
fn asked_by(uri: &Uri) -> Option<ModuleId> {
    let path = percent_decode_str(uri.path()).decode_utf8_lossy();
    path.strip_prefix('/')?.split('/').next()?.parse().ok()
}

/// What the URL asks for, or why it gets nothing.
fn find(uis: &ModuleUis, uri: &Uri) -> Result<Asked, StatusCode> {
    if uri.host() != Some(HOST) {
        return Err(StatusCode::NOT_FOUND);
    }
    let path = uri.path().strip_prefix('/').unwrap_or_default();
    if path == PAGE_SCRIPT {
        return Ok(Asked::PageScript);
    }
    let (module_id, rest) = path.split_once('/').ok_or(StatusCode::NOT_FOUND)?;
    let module_id: ModuleId = module_id.parse().map_err(|_| StatusCode::NOT_FOUND)?;
    let ui = uis.reader(&module_id).ok_or(StatusCode::NOT_FOUND)?;
    if let Some(entry) = entry_of(rest) {
        return Ok(Asked::Page(module_id, ui, entry));
    }
    if rest == PAGE_SCRIPT {
        return Ok(Asked::PageScript);
    }
    let name = rest
        .split_once('/')
        .filter(|(sha256, _)| *sha256 == ui.files().package_sha256())
        .and_then(|(_, name)| percent_decode_str(name).decode_utf8().ok())
        .ok_or(StatusCode::NOT_FOUND)?;
    Ok(Asked::File(module_id, ui, name.into_owned()))
}

/// The script of the page mounts the module in `#module`. Before that it gets the variables of the
/// theme from the window around it.
fn page(module_id: &ModuleId, files: &UiFiles, entry: &str) -> String {
    let package_sha256 = files.package_sha256();
    let languages = files.message_languages().join(" ");
    format!(
        r#"<!doctype html>
<html>
<head>
<meta charset="utf-8">
<title>{module_id}</title>
<style>
html, body, #module {{ height: 100% }}
body {{ margin: 0; color: var(--color-primary-100); font: 14px system-ui, sans-serif }}
</style>
</head>
<body>
<div id="module"></div>
<script src="{PAGE_SCRIPT}" data-module="{module_id}" data-entry="{package_sha256}/{entry}" data-languages="{languages}"></script>
</body>
</html>
"#
    )
}

/// What the page of a module may do. `'self'` means nothing to a page without an origin, so the
/// sources are spelled out.
fn page_policy(module_id: &ModuleId) -> String {
    let own = format!("{ORIGIN}/{module_id}/");
    [
        "default-src 'none'",
        &format!("script-src {own}"),
        &format!("style-src {own} 'unsafe-inline'"),
        &format!("img-src {own} data: blob:"),
        &format!("font-src {own} data:"),
        &format!("connect-src {own}"),
        "worker-src 'none'",
        "base-uri 'none'",
        "form-action 'none'",
        "sandbox allow-scripts allow-forms",
    ]
    .join("; ")
}

/// By the extension of the name. Without a type the webview takes no script and no stylesheet.
fn content_type(name: &str) -> &'static str {
    let extension = name.rsplit_once('.').map(|(_, extension)| extension);
    match extension.unwrap_or_default().to_ascii_lowercase().as_str() {
        "js" | "mjs" => JAVASCRIPT,
        "css" => "text/css; charset=utf-8",
        "json" | "map" => "application/json; charset=utf-8",
        "html" => HTML,
        "txt" => "text/plain; charset=utf-8",
        "svg" => "image/svg+xml; charset=utf-8",
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "woff" => "font/woff",
        "woff2" => "font/woff2",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "wasm" => "application/wasm",
        _ => "application/octet-stream",
    }
}

fn response(content_type: &str, policy: &str, body: Vec<u8>) -> Response<Vec<u8>> {
    Response::builder()
        .header(header::CONTENT_TYPE, content_type)
        .header(header::CONTENT_SECURITY_POLICY, policy)
        .header(header::X_CONTENT_TYPE_OPTIONS, "nosniff")
        .header(header::CACHE_CONTROL, "no-store")
        // The page of a module has no origin that this could name.
        .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
        .body(body)
        .expect("a policy is made of a module id and fixed text")
}

/// A page with nothing to see. Without a type WebKitGTK shows none, and then the frame doesn't load
/// at all. The script of the page brings the app back when this is in its place.
fn error(status: StatusCode) -> Response<Vec<u8>> {
    let page = format!(r#"<!doctype html><script src="/{PAGE_SCRIPT}"></script>"#);
    let policy =
        format!("default-src 'none'; script-src {ORIGIN}/{PAGE_SCRIPT}; sandbox allow-scripts");
    let mut response = response(HTML, &policy, page.into_bytes());
    *response.status_mut() = status;
    response
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::sync::mpsc::channel;
    use std::time::Duration;

    use super::*;
    use crate::test_package::*;
    use crate::{Package, UnpackCache};

    const MODULE: &str = "com.alice.jingles";

    struct Test {
        directory: tempfile::TempDir,
        uis: ModuleUis,
        sha256: String,
    }

    impl Test {
        fn new(entries: &[TestEntry]) -> Self {
            let mut test = Test {
                directory: tempfile::tempdir().unwrap(),
                uis: ModuleUis::default(),
                sha256: String::new(),
            };
            test.allow(entries);
            test
        }

        fn allow(&mut self, entries: &[TestEntry]) {
            let package = Package::from_bytes(package(entries)).unwrap();
            let folder = UnpackCache::new(self.directory.path().join("cache"))
                .unpack(&package)
                .unwrap();
            self.sha256 = package.sha256().to_owned();
            self.uis
                .allow(package.manifest().id.clone(), package.ui_files(&folder));
        }

        fn get(&self, uri: &str) -> Response<Vec<u8>> {
            self.request(Method::GET, uri)
        }

        fn request(&self, method: Method, uri: &str) -> Response<Vec<u8>> {
            let request = Request::builder().method(method).uri(uri);
            self.respond(
                Some(b"the script".to_vec()),
                &request.body(b"overwritten".to_vec()).unwrap(),
            )
        }

        fn respond(
            &self,
            page_script: Option<Vec<u8>>,
            request: &Request<Vec<u8>>,
        ) -> Response<Vec<u8>> {
            let (answer, answered) = channel();
            respond(
                &self.uis,
                || page_script,
                request,
                move |response| answer.send(response).unwrap(),
            );
            answered.recv_timeout(Duration::from_secs(10)).unwrap()
        }

        fn get_file(&self, name: &str) -> Response<Vec<u8>> {
            self.get(&format!(
                "streamline-module://localhost/{MODULE}/{}/{name}",
                self.sha256
            ))
        }
    }

    fn floods(module_id: &str) -> Flooding {
        Flooding {
            modules: vec![module_id.to_owned()],
            is_any: false,
        }
    }

    fn header<'a>(response: &'a Response<Vec<u8>>, name: &str) -> &'a str {
        let value = response.headers().get(name);
        value.map_or("", |value| value.to_str().unwrap())
    }

    /// Whether it is the page that says so, and that only runs the script of the host.
    fn has_nothing(response: &Response<Vec<u8>>) -> bool {
        let policy =
            format!("default-src 'none'; script-src {ORIGIN}/page.js; sandbox allow-scripts");
        response.body() == br#"<!doctype html><script src="/page.js"></script>"#
            && header(response, "content-security-policy") == policy
    }

    /// The directives of the Content-Security-Policy, by name.
    fn policy(response: &Response<Vec<u8>>) -> HashMap<&str, &str> {
        let policy = header(response, "content-security-policy").split("; ");
        policy
            .map(|directive| directive.split_once(' ').unwrap_or((directive, "")))
            .collect()
    }

    #[test]
    fn a_frame_gets_the_page_of_the_host_and_its_script() {
        let test = Test::new(&window_module());

        let page = test.get("streamline-module://localhost/com.alice.jingles/");
        let script = test.get("streamline-module://localhost/com.alice.jingles/page.js");

        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(header(&page, "content-type"), "text/html; charset=utf-8");
        let html = String::from_utf8(page.into_body()).unwrap();
        assert!(html.contains(r#"src="page.js""#), "{html}");
        let entry = format!(r#"data-entry="{}/index.js""#, test.sha256);
        assert!(html.contains(&entry), "{html}");
        assert_eq!(script.status(), StatusCode::OK);
        assert_eq!(
            header(&script, "content-type"),
            "text/javascript; charset=utf-8"
        );
        assert_eq!(script.body(), b"the script");
    }

    #[test]
    fn the_page_in_a_dialog_has_the_same_limits_and_a_script_of_its_own() {
        let test = Test::new(&window_module());
        let html = |page: Response<Vec<u8>>| String::from_utf8(page.into_body()).unwrap();

        for name in ["settings", "dialog"] {
            let page = test.get("streamline-module://localhost/com.alice.jingles/");
            let in_dialog = test.get(&format!(
                "streamline-module://localhost/com.alice.jingles/{name}"
            ));

            assert_eq!(in_dialog.status(), StatusCode::OK, "{name}");
            assert_eq!(policy(&in_dialog), policy(&page));
            assert_eq!(
                html(in_dialog),
                html(page).replace("/index.js\"", &format!("/{name}.js\""))
            );
        }
    }

    #[test]
    fn the_page_names_the_languages_that_the_module_has_messages_in() {
        let mut entries = window_module();
        entries.extend(
            [
                "messages/nl.json",
                "messages/en.json",
                "messages/pt-BR.json",
                "messages/Dutch.json",
                "messages/fr &quot;.json",
                "messages/de.txt",
                "messages/more/es.json",
                "it.json",
            ]
            .map(|name| file(format!("ui/{name}"), "{}")),
        );

        let languages_of = |entries: &[TestEntry]| {
            let page = Test::new(entries).get("streamline-module://localhost/com.alice.jingles/");
            let html = String::from_utf8(page.into_body()).unwrap();
            let (_, rest) = html.split_once("data-languages=\"").unwrap();
            rest.split_once("\"></script>").unwrap().0.to_owned()
        };

        assert_eq!(languages_of(&entries), "en nl pt-BR");
        assert_eq!(languages_of(&window_module()), "");
    }

    #[test]
    fn a_file_of_the_module_comes_with_the_type_its_name_stands_for() {
        let types = [
            ("index.js", "text/javascript; charset=utf-8"),
            ("chunks/a.mjs", "text/javascript; charset=utf-8"),
            ("style.css", "text/css; charset=utf-8"),
            ("data.json", "application/json; charset=utf-8"),
            ("index.js.map", "application/json; charset=utf-8"),
            ("template.html", "text/html; charset=utf-8"),
            ("LICENSE.txt", "text/plain; charset=utf-8"),
            ("icon.svg", "image/svg+xml; charset=utf-8"),
            ("cover.png", "image/png"),
            ("cover.jpg", "image/jpeg"),
            ("cover.JPEG", "image/jpeg"),
            ("cover.gif", "image/gif"),
            ("cover.webp", "image/webp"),
            ("cover.avif", "image/avif"),
            ("font.woff", "font/woff"),
            ("font.woff2", "font/woff2"),
            ("font.ttf", "font/ttf"),
            ("font.otf", "font/otf"),
            ("more.wasm", "application/wasm"),
            ("LICENSE", "application/octet-stream"),
            ("evil.exe", "application/octet-stream"),
            ("html", "application/octet-stream"),
        ];
        let mut entries = vec![
            file("manifest.toml", WINDOW_MANIFEST),
            file("logic.wasm", "the logic"),
        ];
        entries.extend(types.map(|(name, _)| file(format!("ui/{name}"), name)));
        let test = Test::new(&entries);

        for (name, content_type) in types {
            let response = test.get_file(name);

            assert_eq!(response.status(), StatusCode::OK, "{name}");
            assert_eq!(response.body(), name.as_bytes());
            assert_eq!(header(&response, "content-type"), content_type, "{name}");
        }
    }

    #[test]
    fn a_name_with_a_space_or_a_percent_sign_comes_in_the_way_a_url_has_it() {
        let test = Test::new(&window_module_with(file("ui/50% off.txt", "cheap")));

        assert_eq!(test.get_file("50%25%20off.txt").body(), b"cheap");
        assert_eq!(
            test.get_file("50%2525%2520off.txt").status(),
            StatusCode::NOT_FOUND
        );
    }

    #[test]
    fn a_query_changes_nothing() {
        let test = Test::new(&window_module());

        assert_eq!(test.get_file("index.js?v=2").body(), b"the window");
    }

    #[test]
    fn no_path_leads_out_of_the_ui_of_the_module() {
        let test = Test::new(&window_module());
        fs::write(test.directory.path().join("secret.txt"), "secret").unwrap();
        let absolute = test.directory.path().join("secret.txt");
        let absolute = absolute.to_str().unwrap();

        for name in [
            "../manifest.toml",
            "../logic.wasm",
            "%2e%2e/logic.wasm",
            "..%2flogic.wasm",
            "%2e%2e%2flogic.wasm",
            "%252e%252e%252flogic.wasm",
            r"..%5clogic.wasm",
            "assets/../../logic.wasm",
            "../../../secret.txt",
            "..%2f..%2f..%2fsecret.txt",
            absolute,
            &absolute.replace('/', "%2f"),
            "%2fetc%2fpasswd",
            "C:%5cWindows%5cwin.ini",
            "file:%2f%2f%2fetc%2fpasswd",
            "index.js%00.svg",
            "index.js%00",
            "%ff",
            "INDEX.js",
            "index.js%2f",
            "index.js.",
            "index.js%20",
            "index.js::$DATA",
            "assets",
            "assets/",
            "",
            "missing.js",
        ] {
            let response = test.get_file(name);

            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{name:?}");
            assert!(has_nothing(&response), "{name:?}");
        }
    }

    #[test]
    fn only_a_module_that_is_allowed_has_a_ui() {
        let test = Test::new(&window_module());
        let sha256 = &test.sha256;

        for path in [
            "",
            "com.alice.jingles",
            "com.alice.other/",
            "com.alice.jingles/settings/",
            "com.alice.jingles/dialog/",
            "com.alice.other/settings",
            "com.alice.other/page.js",
            "page.js/",
            "COM.ALICE.JINGLES/",
            "com.alice.jingles%2f",
            "%63om.alice.jingles/",
            "../com.alice.jingles/",
            "/com.alice.jingles/",
            &format!("com.alice.other/{sha256}/index.js"),
            &format!("com.alice.jingles/{}/index.js", "0".repeat(64)),
            &format!("com.alice.jingles/{}/index.js", sha256.to_uppercase()),
            &format!("com.alice.jingles/{sha256}"),
            "com.alice.jingles/index.js",
        ] {
            let response = test.get(&format!("streamline-module://localhost/{path}"));

            assert_eq!(response.status(), StatusCode::NOT_FOUND, "{path:?}");
            assert!(has_nothing(&response), "{path:?}");
        }
        let elsewhere = test.get("streamline-module://example.com/com.alice.jingles/");
        assert_eq!(elsewhere.status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_module_that_is_revoked_has_no_ui_any_more() {
        let test = Test::new(&window_module());

        test.uis.revoke(&MODULE.parse().unwrap());

        let page = test.get("streamline-module://localhost/com.alice.jingles/");
        assert_eq!(page.status(), StatusCode::NOT_FOUND);
        assert_eq!(test.get_file("index.js").status(), StatusCode::NOT_FOUND);
    }

    /// The page names the files of one version, so a frame never mixes two.
    #[test]
    fn another_version_has_other_urls_and_takes_the_place_of_the_one_before() {
        let mut test = Test::new(&window_module());
        let before = test.sha256.clone();

        test.allow(&window_module_with(file("ui/index.js", "a newer window")));

        assert_ne!(test.sha256, before);
        assert_eq!(test.get_file("index.js").body(), b"a newer window");
        let old = format!("streamline-module://localhost/{MODULE}/{before}/index.js");
        assert_eq!(test.get(&old).status(), StatusCode::NOT_FOUND);
    }

    #[test]
    fn a_file_that_someone_changed_is_not_served() {
        let test = Test::new(&window_module());
        let folder = test.directory.path().join("cache").join(&test.sha256);
        fs::write(folder.join("ui/index.js"), "changed!!!").unwrap();

        let response = test.get_file("index.js");

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
        assert!(has_nothing(&response));
    }

    /// WebKitGTK tells the frame nothing of an answer without a type.
    #[test]
    fn an_error_is_a_page_so_the_frame_hears_of_it() {
        let test = Test::new(&window_module());

        let missing = test.get("streamline-module://localhost/com.alice.other/");

        assert_eq!(missing.status(), StatusCode::NOT_FOUND);
        assert_eq!(header(&missing, "content-type"), HTML);
        assert!(has_nothing(&missing));
    }

    #[test]
    fn a_module_that_asks_for_its_files_without_end_gets_no_more() {
        let large = "x".repeat(50 * 1024 * 1024);
        let test = Test::new(&window_module_with(file("ui/large.txt", large)));

        let statuses: Vec<_> = (0..6)
            .map(|_| test.get_file("large.txt").status())
            .collect();

        let (ok, too_many) = (StatusCode::OK, StatusCode::TOO_MANY_REQUESTS);
        assert_eq!(statuses, [ok, ok, ok, ok, too_many, too_many]);
        assert_eq!(test.get_file("missing.js").status(), StatusCode::NOT_FOUND);
    }

    /// Whatever it asks for, and however. Another module has nothing to do with it.
    #[test]
    fn a_module_that_asks_without_end_is_refused_and_named_once() {
        let test = Test::new(&window_module());
        let flood = |method: &Method, path: &str| {
            let uri = format!("streamline-module://localhost/{MODULE}/{path}");
            test.request(method.clone(), &uri).status()
        };
        let file = format!("{}/index.js", test.sha256);
        let ways = [
            (Method::GET, "missing", StatusCode::NOT_FOUND),
            (Method::GET, "", StatusCode::OK),
            (Method::GET, "page.js", StatusCode::OK),
            (Method::POST, "", StatusCode::METHOD_NOT_ALLOWED),
        ];

        assert_eq!(flood(&Method::GET, &file), StatusCode::OK);
        for (method, path, status) in ways.iter().cycle().take(REQUESTS as usize - 1) {
            assert_eq!(flood(method, path), *status, "{method} {path}");
        }
        assert_eq!(test.uis.take_flooding(), Flooding::default());
        // It got some more while the test ran.
        let is_refused =
            (0..REQUESTS).any(|_| flood(&Method::GET, "missing") == StatusCode::TOO_MANY_REQUESTS);

        assert!(is_refused);
        assert_eq!(test.uis.take_flooding(), floods(MODULE));
        assert_eq!(test.uis.take_flooding(), Flooding::default());
        let other = test.get("streamline-module://localhost/com.alice.other/");
        assert_eq!(other.status(), StatusCode::NOT_FOUND);
    }

    /// The webview takes these for the path of the module, so its policy lets the page ask for them.
    #[test]
    fn another_way_to_write_the_address_of_a_module_counts_as_well() {
        for path in [
            "localhost/com%2ealice.jingles/missing",
            "localhost/%63om.alice%2Ejingles/",
            "LOCALHOST/com.alice.jingles/missing",
        ] {
            let test = Test::new(&window_module());
            let uri = format!("streamline-module://{path}");

            for _ in 0..REQUESTS {
                assert_eq!(test.get(&uri).status(), StatusCode::NOT_FOUND, "{path}");
            }
            let is_refused =
                (0..REQUESTS).any(|_| test.get(&uri).status() == StatusCode::TOO_MANY_REQUESTS);

            assert!(is_refused, "{path}");
            assert_eq!(test.uis.take_flooding(), floods(MODULE), "{path}");
        }
    }

    /// The webview lets a script send the header that comes with a page.
    #[test]
    fn a_script_that_asks_for_a_file_like_a_page_counts_for_its_module() {
        let test = Test::new(&window_module());
        let get = || {
            let request = Request::get("streamline-module://localhost/com.alice.jingles/missing")
                .header("upgrade-insecure-requests", "1")
                .header("origin", "null");
            let request = request.body(Vec::new()).unwrap();
            test.respond(Some(Vec::new()), &request).status()
        };

        let answered = (0..2 * REQUESTS)
            .take_while(|_| get() != StatusCode::TOO_MANY_REQUESTS)
            .count();

        assert!(answered >= REQUESTS as usize, "{answered}");
        assert_eq!(test.uis.take_flooding(), floods(MODULE));
    }

    /// What it had asked is still in the queue, and no other module has anything to do with that.
    #[test]
    fn the_requests_of_a_module_that_is_turned_off_count_for_nobody() {
        let test = Test::new(&window_module());
        test.uis.revoke(&MODULE.parse().unwrap());

        for _ in 0..3 * PAGES {
            assert_eq!(test.get_file("index.js").status(), StatusCode::NOT_FOUND);
        }

        assert_eq!(test.uis.take_flooding(), Flooding::default());
    }

    /// A module can take its frame to the page of another one, and stop that before it happens.
    #[test]
    fn a_page_that_a_frame_goes_to_counts_for_no_module() {
        let test = Test::new(&window_module());
        let open = |path: &str| {
            let request = Request::get(format!("streamline-module://localhost/{path}"))
                .header("upgrade-insecure-requests", "1");
            let request = request.body(Vec::new()).unwrap();
            test.respond(Some(Vec::new()), &request).status()
        };

        for path in ["com.alice.jingles/", "com.alice.jingles/page.js", "nothing"] {
            assert_ne!(open(path), StatusCode::TOO_MANY_REQUESTS, "{path}");
        }
        let is_refused =
            (0..REQUESTS).any(|_| open("com.alice.jingles/") == StatusCode::TOO_MANY_REQUESTS);

        assert!(is_refused);
        let any = Flooding {
            modules: Vec::new(),
            is_any: true,
        };
        assert_eq!(test.uis.take_flooding(), any);
        assert_eq!(test.uis.take_flooding(), Flooding::default());
        assert_eq!(test.get_file("index.js").status(), StatusCode::OK);
    }

    #[test]
    fn a_page_without_its_script_is_an_error_of_the_app() {
        let test = Test::new(&window_module());
        let request = Request::get("streamline-module://localhost/page.js");

        let response = test.respond(None, &request.body(Vec::new()).unwrap());

        assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
    }

    #[test]
    fn it_only_reads() {
        let test = Test::new(&window_module());

        for method in [Method::POST, Method::PUT, Method::DELETE, Method::OPTIONS] {
            let uri = "streamline-module://localhost/com.alice.jingles/";
            let response = test.request(method.clone(), uri);

            assert_eq!(response.status(), StatusCode::METHOD_NOT_ALLOWED);
            assert_eq!(header(&response, "allow"), "GET", "{method}");
        }
    }

    #[test]
    fn every_answer_keeps_its_type_stays_out_of_caches_and_says_who_may_read_it() {
        let test = Test::new(&window_module());

        for response in [
            test.get("streamline-module://localhost/com.alice.jingles/"),
            test.get("streamline-module://localhost/page.js"),
            test.get_file("index.js"),
            test.get_file("missing.js"),
        ] {
            assert_eq!(header(&response, "x-content-type-options"), "nosniff");
            assert_eq!(header(&response, "cache-control"), "no-store");
            // The page has no origin that a header could name.
            assert_eq!(header(&response, "access-control-allow-origin"), "*");
        }
    }

    #[test]
    fn the_page_may_load_the_files_of_its_own_module_and_nothing_else() {
        let test = Test::new(&window_module());
        let own = format!("{ORIGIN}/{MODULE}/");

        let page = test.get("streamline-module://localhost/com.alice.jingles/");

        let own_and = |more: &str| format!("{own}{more}");
        let expected = [
            ("default-src", "'none'".to_owned()),
            ("script-src", own_and("")),
            ("style-src", own_and(" 'unsafe-inline'")),
            ("img-src", own_and(" data: blob:")),
            ("font-src", own_and(" data:")),
            ("connect-src", own_and("")),
            ("worker-src", "'none'".to_owned()),
            ("base-uri", "'none'".to_owned()),
            ("form-action", "'none'".to_owned()),
            ("sandbox", "allow-scripts allow-forms".to_owned()),
        ];
        let policy = policy(&page);
        assert_eq!(policy.len(), expected.len(), "{policy:?}");
        for (directive, sources) in expected {
            assert_eq!(policy[directive], sources, "{directive}");
        }
    }

    /// The webview would run the scripts in an SVG or HTML file of the module that it opens as a page,
    /// and in the main window that page could call the commands of the app.
    #[test]
    fn no_file_can_be_a_page_that_runs_a_script() {
        let mut entries = window_module();
        entries.push(file("ui/evil.html", "<script src=index.js></script>"));
        let test = Test::new(&entries);

        for response in [
            test.get("streamline-module://localhost/page.js"),
            test.get_file("assets/icon.svg"),
            test.get_file("evil.html"),
        ] {
            let policy = policy(&response);
            assert_eq!(policy["default-src"], "'none'");
            assert_eq!(policy["sandbox"], "");
            assert_eq!(policy.len(), 2, "{policy:?}");
        }
    }
}
