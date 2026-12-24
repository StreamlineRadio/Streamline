//! Keeps every webview on the app's own pages, whatever asks for another one: a dropped link, a
//! script, a link or a form. A webview that leaves them takes the app with it.

use tauri::plugin::{self, TauriPlugin};
use tauri::webview::{NewWindowFeatures, NewWindowResponse};
use tauri::{Manager, Runtime, Url};

/// Where the app's own pages are. Only the address of this platform counts: on Linux and macOS
/// `http://tauri.localhost` is whatever listens on port 80 of this computer.
#[cfg(target_os = "windows")]
const OWN_SCHEME_AND_HOST: (&str, &str) = ("http", "tauri.localhost");
#[cfg(not(target_os = "windows"))]
const OWN_SCHEME_AND_HOST: (&str, &str) = ("tauri", "localhost");

/// Holds for every webview of the app, so for a pop-out window as well.
pub fn guard<R: Runtime>() -> TauriPlugin<R> {
    plugin::Builder::new("navigation-guard")
        .on_navigation(|webview, address| {
            let is_own = is_own_page(address, webview.config().build.dev_url.as_ref());
            if !is_own {
                tracing::warn!(
                    webview = webview.label(),
                    scheme = address.scheme(),
                    host = address.host_str(),
                    "refused to leave the app's own pages"
                );
            }
            is_own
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

/// Compares the parts, as `Url::origin` is opaque for the `tauri` scheme.
fn is_own_page(address: &Url, dev_url: Option<&Url>) -> bool {
    let is_bundled = (address.scheme(), address.host_str(), address.port())
        == (OWN_SCHEME_AND_HOST.0, Some(OWN_SCHEME_AND_HOST.1), None);
    let is_dev_server = cfg!(all(dev, debug_assertions))
        && dev_url.is_some_and(|dev_url| dev_url.origin() == address.origin());
    is_bundled || is_dev_server
}

#[cfg(test)]
mod tests {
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

    fn may_open(address: &str) -> bool {
        let dev_url = DEV_URL.parse().unwrap();
        is_own_page(&address.parse().unwrap(), Some(&dev_url))
    }

    #[test]
    fn the_apps_own_pages_open() {
        for path in [
            "",
            "/",
            "/index.html",
            "/?locale=nl",
            "/#library",
            "/a/b.html?c=d#e",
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
            "https://localhost:1420/",
            "http://localhost:1421/",
            "http://localhost:1420@example.com/",
            "http://localhost.example.com:1420/",
            "http://tauri.localhost.example.com/",
            "https://tauri.localhost/",
            "tauri://localhost.example.com/",
            "tauri://example.com/",
            "streamline-media://localhost/",
            "file:///etc/hostname",
            "data:text/html,page",
            "blob:https://example.com/1",
            "about:blank",
            "javascript:void(0)",
            OWN_ELSEWHERE,
            &own_with_a_port,
        ] {
            assert!(!may_open(address), "{address}");
        }
    }

    #[test]
    fn the_dev_server_opens_only_in_a_debug_build_that_loads_it() {
        let loads_dev_server = cfg!(all(dev, debug_assertions));

        assert_eq!(may_open(DEV_URL), loads_dev_server);
        assert_eq!(
            may_open("http://localhost:1420/index.html#a"),
            loads_dev_server
        );
        assert!(!is_own_page(&DEV_URL.parse().unwrap(), None));
    }
}
