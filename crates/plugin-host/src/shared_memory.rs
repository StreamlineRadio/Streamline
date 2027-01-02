use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use wasmtime::{ResourceLimiter, StoreLimits, StoreLimitsBuilder};

// A module in Rust has one memory, two tables and three parts (core WASM instances). The memory
// limit is for each memory, so a second one would double it. The others take memory of the host
// that no limit counts, so there are only as many as other toolchains could need.
const MEMORIES: usize = 1;
const TABLES: usize = 10;
const TABLE_ELEMENTS: usize = 100_000;
const PARTS: usize = 10;

/// The memory of one copy of a module. An instance and the copies for its background work have one limit
/// together.
pub(crate) struct SharedMemory {
    limits: StoreLimits,
    most_bytes: usize,
    used_by_all: Arc<AtomicUsize>,
    used: usize,
    /// What the module has before it asks for more.
    at_start: usize,
}

impl SharedMemory {
    pub(crate) fn new(most_bytes: usize) -> Self {
        SharedMemory {
            limits: limits(most_bytes),
            most_bytes,
            used_by_all: Arc::default(),
            used: 0,
            at_start: 0,
        }
    }

    /// For one more copy of the module. It has what a copy starts with and so much more from the
    /// beginning. `None` when there isn't that much left.
    pub(crate) fn for_a_copy(&self, more_bytes: usize) -> Option<Self> {
        let mut memory = SharedMemory {
            limits: limits(self.most_bytes),
            most_bytes: self.most_bytes,
            used_by_all: Arc::clone(&self.used_by_all),
            used: 0,
            at_start: 0,
        };
        memory
            .use_bytes(self.at_start + more_bytes)
            .then_some(memory)
    }

    /// All of them run on one thread, so nothing comes in between.
    fn use_bytes(&mut self, bytes: usize) -> bool {
        let used_by_all = self.used_by_all.load(Ordering::Relaxed) - self.used + bytes;
        let fits = used_by_all <= self.most_bytes;
        if fits {
            self.used_by_all.store(used_by_all, Ordering::Relaxed);
            self.used = bytes;
        }
        fits
    }
}

impl Drop for SharedMemory {
    fn drop(&mut self) {
        self.used_by_all.fetch_sub(self.used, Ordering::Relaxed);
    }
}

impl ResourceLimiter for SharedMemory {
    fn memory_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        if current == 0 {
            self.at_start = desired;
        }
        let may = self.limits.memory_growing(current, desired, maximum)?;
        Ok(may && self.use_bytes(desired.max(self.used)))
    }

    fn table_growing(
        &mut self,
        current: usize,
        desired: usize,
        maximum: Option<usize>,
    ) -> wasmtime::Result<bool> {
        self.limits.table_growing(current, desired, maximum)
    }

    fn instances(&self) -> usize {
        self.limits.instances()
    }

    fn tables(&self) -> usize {
        self.limits.tables()
    }

    fn memories(&self) -> usize {
        self.limits.memories()
    }
}

fn limits(memory_bytes: usize) -> StoreLimits {
    StoreLimitsBuilder::new()
        .memory_size(memory_bytes)
        .memories(MEMORIES)
        .tables(TABLES)
        .table_elements(TABLE_ELEMENTS)
        .instances(PARTS)
        .build()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_instance_and_its_copies_have_one_limit() {
        let mut plugin = SharedMemory::new(100);
        assert!(plugin.memory_growing(0, 20, None).unwrap());
        assert!(plugin.memory_growing(20, 50, None).unwrap());

        let mut copy = plugin.for_a_copy(5).unwrap();
        assert!(copy.memory_growing(0, 20, None).unwrap());
        assert!(!plugin.memory_growing(50, 76, None).unwrap());
        assert!(plugin.memory_growing(50, 75, None).unwrap());
        assert!(copy.memory_growing(20, 25, None).unwrap(), "it has that");
        assert!(!copy.memory_growing(25, 26, None).unwrap());
        assert!(plugin.for_a_copy(0).is_none());

        drop(copy);
        assert!(plugin.for_a_copy(5).is_some());
        assert!(plugin.for_a_copy(6).is_none());
    }
}
