//! Keeps every webview on the app's own page, whatever asks for another one: a dropped link, a
//! script, a link or a form. A webview that leaves it takes the app with it.

use streamline_plugin_host::ui_protocol;
use tauri::plugin::{self, TauriPlugin};
use tauri::webview::{NewWindowFeatures, NewWindowResponse};
use tauri::{Manager, Runtime, Url};

/// Where the app's own page is. Only the address of this platform counts: on Linux and macOS
/// `http://tauri.localhost` is whatever listens on port 80 of this computer.
#[cfg(target_os = "windows")]
const OWN_ORIGIN: &str = "http://tauri.localhost";
#[cfg(not(target_os = "windows"))]
const OWN_ORIGIN: &str = "tauri://localhost";

/// Holds for every webview of the app, so for a pop-out window as well. The sandbox of a module
/// already keeps it from opening a page in the place of the app, but not the user from dropping a
/// link of the module on the window.
pub fn guard<R: Runtime>() -> TauriPlugin<R> {
    plugin::Builder::new("navigation-guard")
        .on_navigation(|webview, address| {
            let may_open = is_own_page(address, webview.config().build.dev_url.as_ref())
                || is_page_of_a_module(address);
            if !may_open && !is_in_reach_of_a_module(address) {
                tracing::warn!(
                    webview = webview.label(),
                    scheme = address.scheme(),
                    host = address.host_str(),
                    "refused to leave the app's own pages"
                );
            }
            may_open
        })
        .build()
}

/// Tauri refuses new windows by default as well. This says so in the log.
pub fn refuse_new_window<R: Runtime>(
    address: Url,
    _features: NewWindowFeatures,
) -> NewWindowResponse<R> {
    tracing::warn!(
        scheme = address.scheme(),
        host = address.host_str(),
        "refused to open a new window"
    );
    NewWindowResponse::Deny
}

/// Only the page: a webview would stay on another file of the app for good. Compares the text, as
/// `Url::origin` is opaque for the `tauri` scheme.
fn is_own_page(address: &Url, dev_url: Option<&Url>) -> bool {
    let origin = format!("{}://{}", address.scheme(), address.authority());
    let is_dev_server = cfg!(dev)
        && dev_url.is_some_and(|dev_url| dev_url.origin().ascii_serialization() == origin);
    (origin == OWN_ORIGIN || is_dev_server) && matches!(address.path(), "" | "/" | "/index.html")
}

/// On Linux and macOS the guard is asked for the frames in the window as well, without a word on
/// which it is about. So the page of a module can take the place of the app there, but no file of
/// one: a picture could look like the app. Its script brings the app back, and on Linux it doesn't
/// even get that far (`module_ui::keep_modules_in_frames`).
fn is_page_of_a_module(address: &Url) -> bool {
    cfg!(not(target_os = "windows"))
        && address.scheme() == ui_protocol::SCHEME
        && ui_protocol::is_page(address.path())
}

/// The frame of a module can ask for these as often as it likes, and would fill the log. The policy
/// of the page (`frame-src`) stops it from asking for any other address.
fn is_in_reach_of_a_module(address: &Url) -> bool {
    matches!(address.scheme(), "about" | ui_protocol::SCHEME)
}

#[cfg(test)]
mod tests {
    use tauri::plugin::Plugin;
    use tauri::test::{mock_builder, mock_context, noop_assets};
    use tauri::{WebviewUrl, WebviewWindowBuilder};

    use super::*;

    const DEV_URL: &str = "http://localhost:1420";

    #[cfg(target_os = "windows")]
    const OWN: &str = "http://tauri.localhost";
    #[cfg(not(target_os = "windows"))]
    const OWN: &str = "tauri://localhost";

    /// The app's own address on the other platforms, where another server could answer it.
    #[cfg(target_os = "windows")]
    const OWN_ELSEWHERE: &str = "tauri://localhost";
    #[cfg(not(target_os = "windows"))]
    const OWN_ELSEWHERE: &str = "http://tauri.localhost";

    /// What the guard says to a webview of the main window, and to one of a pop-out. They have to
    /// agree.
    fn may_open(address: &str) -> bool {
        let mut context = mock_context(noop_assets());
        context.config_mut().build.dev_url = Some(DEV_URL.parse().unwrap());
        let app = mock_builder().build(context).unwrap();
        let address = address.parse().unwrap();
        let answers = ["main", "module-jingles-1"].map(|label| {
            let window = WebviewWindowBuilder::new(&app, label, WebviewUrl::default())
                .build()
                .unwrap();
            guard().on_navigation(window.as_ref(), &address)
        });
        assert_eq!(answers[0], answers[1], "{address}");
        answers[0]
    }

    #[test]
    fn the_apps_own_page_opens() {
        for path in [
            "",
            "/",
            "/index.html",
            "/?locale=nl",
            "/#library",
            "/index.html?c=d#e",
        ] {
            assert!(may_open(&format!("{OWN}{path}")), "{path}");
        }
    }

    #[test]
    fn every_other_address_is_refused() {
        let own_with_a_port = format!("{OWN}:8080/");
        for address in [
            "https://example.com/",
            "http://example.com/tauri://localhost",
            "http://127.0.0.1/",
            "http://localhost/",
            "http://localhost:8000/",
            "https://localhost:1420/",
            "http://localhost:1421/",
            "http://localhost:1420@example.com/",
            "http://localhost.example.com:1420/",
            "http://tauri.localhost.example.com/",
            "http://tauri.localhost@example.com/",
            "http://tauri.localhost:81/",
            "https://tauri.localhost/",
            "tauri://localhost.example.com/",
            "tauri://example.com/",
            "tauri://user@localhost/",
            "http://user@tauri.localhost/",
            "http://user@localhost:1420/",
            "streamline-media://localhost/",
            "streamline-media://localhost/art/1",
            "file:///etc/hostname",
            "data:text/html,page",
            "blob:https://example.com/1",
            "about:blank",
            "about:srcdoc",
            "javascript:void(0)",
            OWN_ELSEWHERE,
            &own_with_a_port,
        ] {
            assert!(!may_open(address), "{address}");
        }
    }

    /// They are no pages. A webview would stay there for good.
    #[test]
    fn the_other_files_of_the_app_are_refused() {
        for origin in [OWN, OWN_ELSEWHERE, DEV_URL] {
            for path in [
                "/module-page.js",
                "/assets/index.css",
                "/index.html/",
                "/a/b.html?c=d#e",
            ] {
                assert!(!may_open(&format!("{origin}{path}")), "{origin}{path}");
            }
        }
    }

    #[test]
    fn a_module_opens_its_pages_only_where_the_guard_is_asked_for_frames() {
        for path in [
            "/com.alice.jingles/",
            "/com.alice.jingles/settings",
            "/com.alice.jingles/dialog",
        ] {
            assert_eq!(
                may_open(&format!("streamline-module://localhost{path}")),
                cfg!(not(windows)),
                "{path}"
            );
            assert!(
                !may_open(&format!("http://streamline-module.localhost{path}")),
                "{path}"
            );
        }
    }

    /// A picture of a module can look like the app.
    #[test]
    fn a_module_opens_none_of_its_files_in_the_place_of_its_page() {
        for origin in [
            "streamline-module://localhost",
            "http://streamline-module.localhost",
        ] {
            for path in [
                "/com.alice.jingles/abc123/page.html",
                "/com.alice.jingles/abc123/",
                "/com.alice.jingles/abc123/settings",
                "/com.alice.jingles/settings/",
                "/com.alice.jingles/settings.js",
                "//settings",
                "/settings",
                "/com.alice.jingles",
                "/page.js",
                "//",
                "/",
                "",
            ] {
                assert!(!may_open(&format!("{origin}{path}")), "{origin}{path}");
            }
        }
    }

    #[test]
    fn the_dev_server_opens_only_in_a_build_that_loads_it() {
        let loads_dev_server = cfg!(dev);

        assert_eq!(may_open(DEV_URL), loads_dev_server);
        assert_eq!(
            may_open("http://localhost:1420/index.html#a"),
            loads_dev_server
        );
        assert!(!is_own_page(&DEV_URL.parse().unwrap(), None));
    }
}
