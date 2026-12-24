//! What a module keeps for itself: keys with values, in the database, apart from the keys of
//! every other module.
//!
//! Every call takes the id of the module it is for. The host passes the id of the instance that
//! made the call and never one the module gave, and the check that the module has the `storage`
//! capability goes in front of these calls.

use std::sync::{Arc, Mutex, MutexGuard, PoisonError};

use streamline_db::module_storage::{self, Refusal};
use streamline_db::{Connection, Error, Writer};
use streamline_plugin_api::ModuleId;

#[derive(Debug, thiserror::Error)]
pub enum StorageError {
    /// The limits say no. Asking again with the same key and value gets the same answer.
    #[error("{0}")]
    Refused(#[from] Refusal),
    /// The writer has too many writes waiting. Asking again a moment later may work.
    #[error("the database is too busy for this write")]
    Busy,
    #[error("the storage failed: {0}")]
    Failed(Error),
}

impl From<Error> for StorageError {
    fn from(err: Error) -> Self {
        match err {
            Error::ModuleStorage(refusal) => StorageError::Refused(refusal),
            Error::WriterFull => StorageError::Busy,
            other => StorageError::Failed(other),
        }
    }
}

/// The storage of all modules. Writes go through the writer thread and reads through a connection
/// of their own.
pub struct ModuleStorage {
    writer: Arc<Writer>,
    reader: Mutex<Connection>,
}

impl ModuleStorage {
    pub fn new(writer: Arc<Writer>, reader: Connection) -> Self {
        ModuleStorage {
            writer,
            reader: Mutex::new(reader),
        }
    }

    /// The value under the key of the module, if there is one.
    pub fn get(&self, module: &ModuleId, key: &str) -> Result<Option<Vec<u8>>, StorageError> {
        Ok(module_storage::get(&self.reader(), module.as_str(), key)?)
    }

    /// The keys of the module, in byte order.
    pub fn keys(&self, module: &ModuleId) -> Result<Vec<String>, StorageError> {
        Ok(module_storage::keys(&self.reader(), module.as_str())?)
    }

    /// Keeps the value under the key of the module, in place of the one that was there. It is
    /// done when the write has been committed. A key or a value that is over a limit is refused
    /// before it takes a place in the queue of the writer.
    pub async fn set(
        &self,
        module: &ModuleId,
        key: &str,
        value: Vec<u8>,
    ) -> Result<(), StorageError> {
        module_storage::check_entry(key, &value)?;
        let (module, key) = (module.to_string(), key.to_owned());
        self.write(move |conn| module_storage::set(conn, &module, &key, &value))
            .await
    }

    /// Forgets the key of the module. A key that is not there stays not there.
    pub async fn remove(&self, module: &ModuleId, key: &str) -> Result<(), StorageError> {
        let (module, key) = (module.to_string(), key.to_owned());
        self.write(move |conn| module_storage::remove(conn, &module, &key))
            .await
    }

    async fn write(
        &self,
        write: impl FnOnce(&Connection) -> Result<(), Error> + Send + 'static,
    ) -> Result<(), StorageError> {
        let committed = self.writer.write(write)?;
        committed.await.map_err(|_| Error::WriterStopped)??;
        Ok(())
    }

    fn reader(&self) -> MutexGuard<'_, Connection> {
        self.reader.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use streamline_db::module_storage::{MAX_KEY_BYTES, MAX_VALUE_BYTES};
    use tempfile::TempDir;
    use tokio::task::JoinSet;

    use super::*;

    fn id(text: &str) -> ModuleId {
        text.parse().unwrap()
    }

    fn storage() -> (TempDir, ModuleStorage, Arc<Writer>) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("streamline.db");
        let writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
        let storage = ModuleStorage::new(Arc::clone(&writer), streamline_db::open(&path).unwrap());
        (dir, storage, writer)
    }

    /// Holds the writer inside a write until the returned sender is dropped.
    fn stall(writer: &Writer) -> mpsc::Sender<()> {
        let (started, wait_for_start) = mpsc::channel();
        let (release, wait_for_release) = mpsc::channel::<()>();
        writer
            .write(move |_| {
                started.send(()).unwrap();
                let _ = wait_for_release.recv();
                Ok(())
            })
            .unwrap();
        wait_for_start.recv().unwrap();
        release
    }

    #[tokio::test]
    async fn a_module_sets_gets_lists_and_removes_its_keys() {
        let (_dir, storage, _writer) = storage();
        let jingles = id("com.alice.jingles");

        assert_eq!(storage.get(&jingles, "pads").unwrap(), None);

        storage
            .set(&jingles, "pads", b"[1,2]".to_vec())
            .await
            .unwrap();
        storage
            .set(&jingles, "volume", b"0.5".to_vec())
            .await
            .unwrap();
        assert_eq!(
            storage.get(&jingles, "pads").unwrap().as_deref(),
            Some(&b"[1,2]"[..])
        );
        assert_eq!(storage.keys(&jingles).unwrap(), ["pads", "volume"]);

        storage.remove(&jingles, "pads").await.unwrap();
        storage.remove(&jingles, "pads").await.unwrap();
        assert_eq!(storage.get(&jingles, "pads").unwrap(), None);
        assert_eq!(storage.keys(&jingles).unwrap(), ["volume"]);
    }

    #[tokio::test]
    async fn modules_do_not_see_each_others_keys() {
        let (_dir, storage, _writer) = storage();
        let jingles = id("com.alice.jingles");
        let mixer = id("com.alice.mixer");

        storage
            .set(&jingles, "volume", b"jingles".to_vec())
            .await
            .unwrap();
        storage
            .set(&mixer, "volume", b"mixer".to_vec())
            .await
            .unwrap();
        storage.set(&mixer, "pan", b"left".to_vec()).await.unwrap();
        storage.remove(&mixer, "volume").await.unwrap();

        assert_eq!(
            storage.get(&jingles, "volume").unwrap().as_deref(),
            Some(&b"jingles"[..])
        );
        assert_eq!(storage.get(&mixer, "volume").unwrap(), None);
        assert_eq!(storage.keys(&jingles).unwrap(), ["volume"]);
        assert_eq!(storage.keys(&mixer).unwrap(), ["pan"]);
    }

    #[tokio::test]
    async fn what_a_module_keeps_is_there_after_a_restart() {
        let (dir, storage, writer) = storage();
        let jingles = id("com.alice.jingles");
        storage
            .set(&jingles, "volume", b"0.5".to_vec())
            .await
            .unwrap();
        drop(storage);
        Arc::into_inner(writer).unwrap().shutdown();

        let path = dir.path().join("streamline.db");
        let writer = Arc::new(Writer::spawn(streamline_db::open(&path).unwrap()));
        let storage = ModuleStorage::new(writer, streamline_db::open(&path).unwrap());

        assert_eq!(
            storage.get(&jingles, "volume").unwrap().as_deref(),
            Some(&b"0.5"[..])
        );
    }

    #[tokio::test]
    async fn the_limits_refuse_a_write_and_leave_what_was_there() {
        let (_dir, storage, _writer) = storage();
        let jingles = id("com.alice.jingles");
        storage
            .set(&jingles, "volume", b"kept".to_vec())
            .await
            .unwrap();

        let empty_key = storage.set(&jingles, "", b"1".to_vec()).await;
        let long_key = storage
            .set(&jingles, &"k".repeat(MAX_KEY_BYTES + 1), b"1".to_vec())
            .await;
        let big_value = storage
            .set(&jingles, "volume", vec![0; MAX_VALUE_BYTES + 1])
            .await;

        assert!(matches!(
            empty_key,
            Err(StorageError::Refused(Refusal::KeyLength))
        ));
        assert!(matches!(
            long_key,
            Err(StorageError::Refused(Refusal::KeyLength))
        ));
        assert!(matches!(
            big_value,
            Err(StorageError::Refused(Refusal::ValueTooLarge))
        ));
        assert_eq!(
            storage.get(&jingles, "volume").unwrap().as_deref(),
            Some(&b"kept"[..])
        );
    }

    #[tokio::test]
    async fn writes_that_wait_together_cannot_get_past_the_total_of_a_module() {
        let (_dir, storage, writer) = storage();
        let storage = Arc::new(storage);
        let release = stall(&writer);
        let mut writes = JoinSet::new();
        for number in 0..11 {
            let storage = Arc::clone(&storage);
            writes.spawn(async move {
                let key = char::from(b'a' + number).to_string();
                let value = vec![1; MAX_VALUE_BYTES];
                storage.set(&id("com.alice.jingles"), &key, value).await
            });
        }
        // Every write is in the queue before the writer takes the first.
        for _ in 0..20 {
            tokio::task::yield_now().await;
        }
        drop(release);

        let results = writes.join_all().await;

        let kept = results.iter().filter(|result| result.is_ok()).count();
        assert_eq!(kept, 9);
        for refused in results.iter().filter(|result| result.is_err()) {
            assert!(matches!(
                refused,
                Err(StorageError::Refused(Refusal::StorageFull))
            ));
        }
        assert_eq!(storage.keys(&id("com.alice.jingles")).unwrap().len(), 9);
        let other = id("com.alice.mixer");
        storage
            .set(&other, "volume", vec![1; MAX_VALUE_BYTES])
            .await
            .unwrap();
    }

    #[tokio::test]
    async fn a_write_over_a_limit_does_not_take_a_place_in_the_queue_of_the_writer() {
        let (_dir, storage, writer) = storage();
        let release = stall(&writer);

        let refused = tokio::time::timeout(
            Duration::from_secs(1),
            storage.set(&id("com.alice.jingles"), "", b"1".to_vec()),
        )
        .await
        .expect("the write waits for the writer");

        assert!(matches!(
            refused,
            Err(StorageError::Refused(Refusal::KeyLength))
        ));
        drop(release);
    }

    #[tokio::test]
    async fn a_writer_with_a_full_queue_says_busy_and_nothing_is_kept() {
        let (_dir, storage, writer) = storage();
        let release = stall(&writer);
        while writer.write(|_| Ok(())).is_ok() {}
        let jingles = id("com.alice.jingles");

        let busy = storage.set(&jingles, "volume", b"1".to_vec()).await;

        assert!(matches!(busy, Err(StorageError::Busy)));
        drop(release);
        assert_eq!(storage.get(&jingles, "volume").unwrap(), None);
    }
}
