pub mod alloc;
pub mod deck;
pub mod media;
pub mod play;
pub mod scan;
pub mod simdisk;
pub mod stats;

pub type BenchError = Box<dyn std::error::Error + Send + Sync>;
pub type BenchResult<T> = Result<T, BenchError>;
