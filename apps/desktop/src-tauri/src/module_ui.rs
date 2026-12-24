//! The web UI of modules in the windows of the app: the answers to `streamline-module://`, and what
//! every window has against a module that is up to no good (ADR 0005).

#[cfg(debug_assertions)]
use std::path::Path;

#[cfg(debug_assertions)]
use streamline_core::paths::AppPaths;
use streamline_plugin_host::{ModuleUis, ui_protocol};
#[cfg(debug_assertions)]
use streamline_plugin_host::{Package, PackageError, UnpackCache};
#[cfg(debug_assertions)]
use tauri::WebviewUrl;
#[cfg(target_os = "linux")]
use tauri::WebviewWindow;
use tauri::http::{Request, Response};
use tauri::webview::NewWindowResponse;
use tauri::{AppHandle, Manager, Runtime, Url, WebviewWindowBuilder};

/// The script of the page of a module, which `vite.module-page.config.ts` builds.
const PAGE_SCRIPT: &str = "module-page.js";

/// Answers a webview. The script of the page is in the program, so only a dev build reads a file for
/// it here.
pub fn respond<R: Runtime>(
    app: &AppHandle<R>,
    module_uis: &ModuleUis,
    request: &Request<Vec<u8>>,
    answer: impl FnOnce(Response<Vec<u8>>) + Send + 'static,
) {
    let page_script = || Some(app.asset_resolver().get(PAGE_SCRIPT.to_owned())?.bytes);
    ui_protocol::respond(module_uis, page_script, request, answer);
}

/// Keeps a window on the page of the app, and opens no other window for what is in it. The sandbox
/// of a module already does both. This is for what the user drops on a window, such as a link that
/// is dragged out of a module.
pub fn keep_on_the_app<'a, R: Runtime, M: Manager<R>>(
    builder: WebviewWindowBuilder<'a, R, M>,
    app_origins: Vec<String>,
) -> WebviewWindowBuilder<'a, R, M> {
    builder
        .on_navigation(move |url| may_open(&app_origins, url))
        .on_new_window(|_, _| NewWindowResponse::Deny)
}

/// On Linux and macOS this is asked for the frames in the window as well, without a word on which
/// it is about. So the page of a module can take the place of the app there, but no file of one: a
/// picture could look like the app. Its script brings the app back, and on Linux it doesn't even
/// get that far (`keep_modules_in_frames`).
fn may_open(app_origins: &[String], url: &Url) -> bool {
    let origin = format!("{}://{}", url.scheme(), url.authority());
    let is_the_app =
        app_origins.contains(&origin) && matches!(url.path(), "" | "/" | "/index.html");
    let is_for_a_frame = cfg!(not(windows))
        && url.scheme() == ui_protocol::SCHEME
        && url
            .path()
            .strip_prefix('/')
            .and_then(|path| path.strip_suffix('/'))
            .is_some_and(|module_id| !module_id.is_empty() && !module_id.contains('/'));
    is_the_app || is_for_a_frame
}

/// Refuses the page of a module that opens in the place of the app, and the app stays where it is.
/// Only WebKitGTK tells that from one in a frame, and only once the answer is there.
#[cfg(target_os = "linux")]
pub fn keep_modules_in_frames<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    use gtk::prelude::Cast;
    use webkit2gtk::{
        PolicyDecisionExt, ResponsePolicyDecision, ResponsePolicyDecisionExt, URIResponseExt,
        WebViewExt,
    };

    window.with_webview(|platform_webview| {
        platform_webview
            .inner()
            .connect_decide_policy(|_, decision, _| {
                let Some(response) = decision.downcast_ref::<ResponsePolicyDecision>() else {
                    return false;
                };
                let is_from_a_module = response
                    .response()
                    .and_then(|response| response.uri())
                    .and_then(|uri| uri.parse::<Url>().ok())
                    .is_some_and(|url| url.scheme() == ui_protocol::SCHEME);
                let is_refused = is_from_a_module && response.is_main_frame_main_resource();
                if is_refused {
                    decision.ignore();
                }
                is_refused
            });
    })
}

/// `preconnect` and `dns-prefetch` links make the network look a name up that a module has made up
/// itself, and no Content-Security-Policy covers them. Off, WebKitGTK does nothing with them.
#[cfg(target_os = "linux")]
pub fn turn_off_link_hints<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    window.with_webview(|platform_webview| {
        use webkit2gtk::WebViewExt;

        let Some(settings) = platform_webview.inner().settings() else {
            tracing::error!("the webview has no settings, so modules can use link hints");
            return;
        };
        let mut left = Vec::from(LINK_HINT_FEATURES);
        turn_off_features(&settings, &mut left);
        if !left.is_empty() {
            tracing::error!(
                ?left,
                "WebKitGTK does not know these, so modules can use link hints"
            );
        }
    })
}

#[cfg(target_os = "linux")]
const LINK_HINT_FEATURES: [&str; 2] = ["LinkPreconnect", "LinkDNSPrefetch"];

/// Takes the features that WebKitGTK has out of `names`. The `webkit2gtk` crate has no function for
/// this.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn turn_off_features(settings: &webkit2gtk::Settings, names: &mut Vec<&str>) {
    use std::ffi::CStr;

    use gtk::glib::translate::ToGlibPtr;
    use webkit2gtk_sys as ffi;

    let settings = settings.to_glib_none().0;
    // SAFETY: the settings live as long as this call, and so does the list, which is this
    // function's to release. A feature and its identifier, which is never null, belong to the list,
    // and the index stays below the length.
    unsafe {
        let features = ffi::webkit_settings_get_all_features();
        for index in 0..ffi::webkit_feature_list_get_length(features) {
            let feature = ffi::webkit_feature_list_get(features, index);
            let identifier = CStr::from_ptr(ffi::webkit_feature_get_identifier(feature));
            let count = names.len();
            names.retain(|name| identifier.to_bytes() != name.as_bytes());
            if names.len() < count {
                ffi::webkit_settings_set_feature_enabled(settings, feature, 0);
            }
        }
        ffi::webkit_feature_list_unref(features);
    }
}

/// Opens a module in a window of its own. Only dev-inspect does this until the app has a way for
/// the user to (SHL-13).
#[cfg(debug_assertions)]
pub fn open_pop_out<R: Runtime>(
    app: &AppHandle<R>,
    instance_id: &str,
    module_id: &str,
) -> tauri::Result<()> {
    let builder =
        WebviewWindowBuilder::new(app, format!("module-{instance_id}"), WebviewUrl::default())
            .initialization_script(pop_out_script(module_id))
            .title(module_id)
            .inner_size(480.0, 360.0)
            .data_directory(app.state::<AppPaths>().webview());
    crate::lifecycle::open(
        builder,
        crate::app_origins(app.config().build.dev_url.as_ref()),
        crate::lifecycle::starts_in_background(),
    )
    .map(drop)
}

/// Tells the page which module it is for. It is not in the URL, or a link could make the window of
/// the app a pop-out.
#[cfg(debug_assertions)]
fn pop_out_script(module_id: &str) -> String {
    format!(
        "window.popOutModuleId = {};",
        serde_json::Value::from(module_id)
    )
}

/// Lets the webviews load the UI of the package at `path`, and gives the id of its module. Only
/// dev-inspect does this until the app starts modules (#261).
#[cfg(debug_assertions)]
pub fn load_package(
    module_uis: &ModuleUis,
    cache: &UnpackCache,
    path: &Path,
) -> Result<String, PackageError> {
    let package = Package::read(path)?;
    let folder = cache.unpack(&package)?;
    let module_id = &package.manifest().id;
    module_uis.allow(module_id.clone(), package.ui_files(&folder));
    Ok(module_id.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn may_open_url(url: &str) -> bool {
        let app_origins = crate::app_origins(Some(&"http://localhost:1420".parse().unwrap()));
        may_open(&app_origins, &url.parse().unwrap())
    }

    #[test]
    fn a_window_opens_the_page_of_the_app() {
        for page in [
            "tauri://localhost",
            "tauri://localhost/",
            "tauri://localhost/index.html",
            "http://tauri.localhost/",
        ] {
            assert!(may_open_url(page), "{page}");
        }
        assert_eq!(may_open_url("http://localhost:1420/"), cfg!(dev));
    }

    #[test]
    fn a_window_opens_nothing_else() {
        for page in [
            "https://example.com/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost@example.com/",
            "http://tauri.localhost:81/",
            "https://tauri.localhost/",
            "tauri://example.com/",
            "http://localhost:8000/",
            "file:///etc/passwd",
            "data:text/html,<h1>hello</h1>",
            "about:blank",
            "about:srcdoc",
            "streamline-media://localhost/art/1",
            // The other files of the app are no pages. One would stay there for good.
            "tauri://localhost/module-page.js",
            "tauri://localhost/assets/index.css",
            "tauri://localhost/index.html/",
            "http://tauri.localhost/module-page.js",
            // Neither are the files of a module, and a picture can look like the app.
            "streamline-module://localhost/com.alice.jingles/abc123/page.html",
            "streamline-module://localhost/com.alice.jingles/abc123/",
            "streamline-module://localhost/com.alice.jingles",
            "streamline-module://localhost/page.js",
            "streamline-module://localhost/",
        ] {
            assert!(!may_open_url(page), "{page}");
        }
    }

    #[test]
    #[cfg(debug_assertions)]
    fn a_pop_out_shows_one_module_with_the_rights_of_a_pop_out() {
        let data_dir = tempfile::tempdir().unwrap();
        let app = tauri::test::mock_builder()
            .manage(AppPaths::under(data_dir.path()))
            .build(tauri::generate_context!(test = true))
            .unwrap();

        open_pop_out(app.handle(), "jingles-1", "com.alice.jingles").unwrap();

        // `capabilities/module-popout.json` goes by the label.
        let pop_out = app.get_webview_window("module-jingles-1").unwrap();
        let page = pop_out.url().unwrap();
        assert!(may_open_url(page.as_str()), "{page}");
        assert_eq!(page.query(), None);
    }

    /// Whatever the name of the module is, it stays text.
    #[test]
    #[cfg(debug_assertions)]
    fn a_pop_out_says_which_module_it_is_for_outside_its_url() {
        assert_eq!(
            pop_out_script(r#"a";alert("b"#),
            r#"window.popOutModuleId = "a\";alert(\"b";"#
        );
    }

    #[test]
    fn only_where_it_is_asked_for_frames_a_module_may_open() {
        for page in [
            "streamline-module://localhost/com.alice.jingles/",
            "http://streamline-module.localhost/com.alice.jingles/",
        ] {
            let is_for_a_frame = page.starts_with("streamline-module:") && cfg!(not(windows));
            assert_eq!(may_open_url(page), is_for_a_frame, "{page}");
        }
    }
}
