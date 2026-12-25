//! Looks for plugins on the background pool, so the start of the app never waits for a disk. It
//! scans once at start. Whoever needs a fresh look calls [`PluginDiscovery::scan`] again.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_core::paths::AppPaths;
use streamline_core::pool::{BackgroundPool, JobHandle, Lane, QueueFull};
use streamline_db::{Connection, plugins};
use streamline_plugin_host::{Bundled, Discovery, discover};

const JOB_KEY: &str = "plugin-discovery";

/// The built-in modules of this build.
pub fn bundled() -> Bundled {
    Bundled::parse(include_str!("../../../../modules/bundled.toml"))
        .expect("modules/bundled.toml is valid")
}

pub struct PluginDiscovery {
    paths: AppPaths,
    bundled: Bundled,
    database: Mutex<Connection>,
    pool: BackgroundPool,
}

impl PluginDiscovery {
    pub fn new(
        paths: AppPaths,
        bundled: Bundled,
        database: Connection,
        pool: BackgroundPool,
    ) -> Arc<Self> {
        Arc::new(PluginDiscovery {
            paths,
            bundled,
            database: Mutex::new(database),
            pool,
        })
    }

    /// Starts a scan and returns at once. The handle gives what it found, or `None` when the scan
    /// was cancelled or couldn't read the installed plugins.
    pub fn scan(self: &Arc<Self>) -> Result<JobHandle<Option<Discovery>>, QueueFull> {
        let discovery = Arc::clone(self);
        self.pool.submit(Lane::Bulk, JOB_KEY, move |cancel| {
            let installed = plugins::list(&discovery.database())
                .inspect_err(|err| tracing::warn!(%err, "can't read the installed plugins"))
                .ok()?;
            let found = discover(
                &discovery.paths.plugin_drop_in(),
                &discovery.paths.plugins(),
                installed,
                &discovery.bundled,
                || cancel.is_cancelled(),
            )?;
            tracing::info!(
                candidates = found.candidates.len(),
                installed = found.installed.len(),
                bundled = found.bundled.len(),
                "looked for plugins"
            );
            Some(found)
        })
    }

    fn database(&self) -> MutexGuard<'_, Connection> {
        self.database.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use streamline_db::Writer;
    use streamline_db::plugins::{Plugin, PluginSource};
    use streamline_plugin_host::{PackageFile, Refusal};

    use super::*;

    fn plugin(module_id: &str) -> Plugin {
        Plugin {
            module_id: module_id.to_owned(),
            version: "1.0.0".to_owned(),
            sha256: "ab".repeat(32),
            package_file: format!("{module_id}.slplugin"),
            source: PluginSource::File,
            installed_at: 0,
        }
    }

    fn app() -> (tempfile::TempDir, Arc<PluginDiscovery>, Arc<Writer>) {
        let dir = tempfile::tempdir().unwrap();
        let paths = AppPaths::under(dir.path());
        let writer = Arc::new(Writer::spawn(streamline_db::open(&paths.db()).unwrap()));
        let discovery = PluginDiscovery::new(
            paths.clone(),
            Bundled::parse(r#"modules = ["streamline.deck"]"#).unwrap(),
            streamline_db::open(&paths.db()).unwrap(),
            BackgroundPool::new(),
        );
        fs::create_dir_all(paths.plugin_drop_in()).unwrap();
        (dir, discovery, writer)
    }

    #[tokio::test]
    async fn a_scan_finds_the_drop_in_folder_the_installed_plugins_and_the_built_ins() {
        let (_dir, discovery, writer) = app();
        fs::write(
            discovery.paths.plugin_drop_in().join("broken.slplugin"),
            "no",
        )
        .unwrap();
        fs::write(
            discovery.paths.plugins().join("com.alice.here.slplugin"),
            "a package",
        )
        .unwrap();
        for module_id in ["com.alice.gone", "com.alice.here"] {
            let row = plugin(module_id);
            writer
                .write(move |conn| plugins::save(conn, &row))
                .unwrap()
                .await
                .unwrap()
                .unwrap();
        }

        let found = discovery.scan().unwrap().join().await.unwrap().unwrap();

        let [candidate] = &found.candidates[..] else {
            panic!("{:?}", found.candidates);
        };
        assert!(matches!(candidate.outcome, Err(Refusal::Package(_))));
        let files: Vec<_> = found
            .installed
            .iter()
            .map(|plugin| (plugin.id.as_str(), plugin.file))
            .collect();
        assert_eq!(
            files,
            [
                ("com.alice.gone", PackageFile::Gone),
                ("com.alice.here", PackageFile::Present)
            ]
        );
        assert_eq!(found.bundled[0].as_str(), "streamline.deck");
    }

    #[tokio::test]
    async fn starting_a_scan_does_not_wait_for_the_scan() {
        let (_dir, discovery, _writer) = app();
        let busy_database = discovery.database();

        let handle = discovery.scan().unwrap();
        std::thread::sleep(Duration::from_millis(50));
        drop(busy_database);

        assert!(handle.join().await.unwrap().is_some());
    }

    #[test]
    fn the_built_in_modules_of_this_build_are_listed() {
        assert!(bundled().contains(&"streamline.deck".parse().unwrap()));
    }
}
