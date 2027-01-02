//! The web UI of modules in the windows of the app: the answers to `streamline-module://`, and what
//! every window has against a module that is up to no good (ADR 0005).

#[cfg(debug_assertions)]
use std::path::Path;
#[cfg(debug_assertions)]
use std::sync::Arc;

#[cfg(debug_assertions)]
use streamline_core::paths::AppPaths;
#[cfg(debug_assertions)]
use streamline_plugin_host::{InstalledPackage, ModuleLifecycle, Package, PackageError};
use streamline_plugin_host::{ModuleUis, ui_protocol};
use tauri::http::{Request, Response};
use tauri::{AppHandle, Runtime};
#[cfg(debug_assertions)]
use tauri::{Manager, WebviewUrl, WebviewWindowBuilder};
#[cfg(target_os = "linux")]
use tauri::{Url, WebviewWindow};

#[cfg(debug_assertions)]
use crate::module_commands::pop_out_label;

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

/// Takes the handler of wry away, which every frame can send messages to. They would wait in the
/// memory of the app, at 170 MB per second. Tauri has its own protocol for the commands of the app,
/// and only falls back to these messages where a webview has no such protocols.
#[cfg(target_os = "linux")]
pub fn take_no_messages<R: Runtime>(window: &WebviewWindow<R>) -> tauri::Result<()> {
    use webkit2gtk::{UserContentManagerExt, WebViewExt};

    window.with_webview(
        |platform_webview| match platform_webview.inner().user_content_manager() {
            Some(manager) => manager.unregister_script_message_handler("ipc"),
            None => tracing::error!("the webview has no manager, so modules can send messages"),
        },
    )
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
    let builder = WebviewWindowBuilder::new(app, pop_out_label(instance_id), WebviewUrl::default())
        .initialization_script(pop_out_script(instance_id, module_id))
        .title(module_id)
        .inner_size(480.0, 360.0)
        .data_directory(app.state::<AppPaths>().webview());
    crate::lifecycle::open(builder, crate::lifecycle::starts_in_background(), None).map(drop)
}

/// Tells the page which window and module it is for. It is not in the URL, or a link could make the
/// window of the app a pop-out.
#[cfg(debug_assertions)]
fn pop_out_script(instance_id: &str, module_id: &str) -> String {
    let pop_out = serde_json::json!({"windowId": instance_id, "moduleId": module_id});
    format!("window.popOut = {pop_out};")
}

/// Runs the package at `path` as if it is installed, until the app quits, and gives the id of its
/// module. Only dev-inspect does this until the user can install one (#266).
#[cfg(debug_assertions)]
pub fn load_package(modules: &Arc<ModuleLifecycle>, path: &Path) -> Result<String, PackageError> {
    let package = Package::read(path)?;
    let module_id = package.manifest().id.clone();
    modules.installed([InstalledPackage {
        id: module_id.clone(),
        version: package.manifest().version.to_string(),
        path: path.to_owned(),
        sha256: package.sha256().to_owned(),
    }]);
    Ok(module_id.to_string())
}

#[cfg(all(test, debug_assertions))]
mod tests {
    use tauri::plugin::Plugin;

    use super::*;

    #[test]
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
        assert!(
            crate::navigation::guard().on_navigation(pop_out.as_ref(), &page),
            "{page}"
        );
        assert_eq!(page.query(), None);
    }

    /// Whatever the name of the module is, it stays text.
    #[test]
    fn a_pop_out_says_which_module_it_is_for_outside_its_url() {
        assert_eq!(
            pop_out_script("a", r#"a";alert("b"#),
            r#"window.popOut = {"moduleId":"a\";alert(\"b","windowId":"a"};"#
        );
    }
}
