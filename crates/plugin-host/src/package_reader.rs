//! Reads the packages of the modules that are about to run, on threads of their own.
//!
//! The background pool can be busy with the library for an hour, and a disk that hangs keeps a
//! thread for as long as it likes. Here either only keeps other modules waiting, and never longer
//! than the limit.

use std::sync::Arc;
use std::thread;
use std::time::Duration;

use streamline_core::priority::lower_to_lowest;
use streamline_plugin_api::{Manifest, ManifestError};
use tokio::sync::{Semaphore, oneshot};
use tokio::time::timeout;

use crate::lifecycle::{InstalledPackage, StopReason, failed};
use crate::module_texts::ModuleTexts;
use crate::{Description, Package, PackageError, UiFiles, UnpackCache};

/// A read that hangs keeps its place, so this is also how many threads there can ever be.
const READS_AT_ONCE: usize = 4;

pub(crate) struct PackageReader {
    cache: Arc<UnpackCache>,
    /// Of the app, for the texts of the modules.
    language: Arc<str>,
    places: Arc<Semaphore>,
    limit: Duration,
}

/// What reading a package gives.
pub(crate) struct ReadPackage {
    pub manifest: Manifest,
    pub descriptions: Vec<Arc<Description>>,
    pub logic: Vec<u8>,
    pub ui_files: UiFiles,
    pub texts: ModuleTexts,
}

impl PackageReader {
    /// `limit` is for a read and the wait for its place together.
    pub fn new(cache: Arc<UnpackCache>, language: &str, limit: Duration) -> Self {
        PackageReader {
            cache,
            language: language.into(),
            places: Arc::new(Semaphore::new(READS_AT_ONCE)),
            limit,
        }
    }

    /// Reads the package that the user installed, and no other.
    pub async fn read(&self, installed: InstalledPackage) -> Result<ReadPackage, StopReason> {
        let module_id = installed.id.clone();
        let cache = Arc::clone(&self.cache);
        let language = Arc::clone(&self.language);
        self.run(move || read(&cache, &installed, &language))
            .await
            .unwrap_or_else(|| {
                tracing::warn!(module = %module_id, "the package of a module was not read in time");
                Err(StopReason::Failed)
            })
    }

    /// `None` when there is no answer within the limit. A thread can't be stopped, so the work goes
    /// on by itself then.
    async fn run<T: Send + 'static>(&self, work: impl FnOnce() -> T + Send + 'static) -> Option<T> {
        let answer = async {
            let place = Arc::clone(&self.places).acquire_owned().await.ok()?;
            let (done, answer) = oneshot::channel();
            thread::Builder::new()
                .name("module-reader".to_owned())
                .spawn(move || {
                    let _place = place;
                    lower_to_lowest("module-reader");
                    let _ = done.send(work());
                })
                .inspect_err(|err| tracing::warn!(%err, "the module-reader thread did not start"))
                .ok()?;
            answer.await.ok()
        };
        timeout(self.limit, answer).await.ok().flatten()
    }

    /// Takes the places of all reads, as when each of them hangs.
    #[cfg(test)]
    pub fn hang(&self) -> tokio::sync::OwnedSemaphorePermit {
        Arc::clone(&self.places)
            .try_acquire_many_owned(READS_AT_ONCE as u32)
            .expect("nothing is read now")
    }
}

/// What runs comes from the bytes that were compared, whatever happens to the file after that.
fn read(
    cache: &UnpackCache,
    installed: &InstalledPackage,
    language: &str,
) -> Result<ReadPackage, StopReason> {
    let failed = |err: PackageError| failed(&installed.id, &err);
    let package = Package::read(&installed.path).map_err(|err| match err {
        PackageError::Manifest(ManifestError::NeverTested { .. }) => {
            failed(err);
            StopReason::Untested
        }
        err => failed(err),
    })?;
    if package.sha256() != installed.sha256 || package.manifest().id != installed.id {
        tracing::warn!(module = %installed.id, sha256 = package.sha256(), "the package of a module is not the one that was installed");
        return Err(StopReason::Changed);
    }
    let logic = package.logic().map_err(failed)?;
    let folder = cache.unpack(&package).map_err(failed)?;
    let ui_files = package.ui_files(&folder);
    Ok(ReadPackage {
        manifest: package.manifest().clone(),
        descriptions: package.descriptions().to_vec(),
        logic,
        texts: ModuleTexts::read(&installed.id, &ui_files, language),
        ui_files,
    })
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;

    use super::*;

    const LIMIT: Duration = Duration::from_millis(300);

    fn reader(folder: &tempfile::TempDir, limit: Duration) -> PackageReader {
        PackageReader::new(Arc::new(UnpackCache::new(folder.path())), "en", limit)
    }

    #[tokio::test]
    async fn a_read_that_hangs_ends_at_the_limit_and_the_next_one_goes_on() {
        let folder = tempfile::tempdir().unwrap();
        let reader = reader(&folder, LIMIT);
        let (end, ends) = mpsc::channel::<()>();

        let hung = reader.run(move || ends.recv()).await;

        assert!(hung.is_none());
        assert_eq!(reader.places.available_permits(), READS_AT_ONCE - 1);
        let patient = PackageReader {
            limit: Duration::from_secs(10),
            ..reader
        };
        assert_eq!(patient.run(|| 5).await, Some(5));
        drop(end);
        assert!(
            timeout(
                patient.limit,
                patient.places.acquire_many(READS_AT_ONCE as u32)
            )
            .await
            .is_ok()
        );
    }

    #[tokio::test]
    async fn no_thread_starts_while_every_read_hangs() {
        let folder = tempfile::tempdir().unwrap();
        let reader = reader(&folder, LIMIT);
        let all_places = reader.hang();
        let (starts, started) = mpsc::channel();

        let refused = reader.run(move || starts.send(()).unwrap()).await;

        assert_eq!(refused, None);
        drop(all_places);
        assert!(started.recv().is_err(), "it started after all");
    }

    #[tokio::test]
    async fn work_that_panics_gives_nothing_and_its_place_is_free_again() {
        let folder = tempfile::tempdir().unwrap();
        let reader = reader(&folder, Duration::from_secs(10));

        assert_eq!(reader.run(|| panic!("it breaks")).await, None::<()>);

        let places = reader.places.acquire_many(READS_AT_ONCE as u32);
        assert!(timeout(reader.limit, places).await.is_ok());
    }
}
