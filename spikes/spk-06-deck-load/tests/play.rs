use std::path::{Path, PathBuf};
use std::sync::Arc;

use deck_load_bench::deck::codec_registry;
use deck_load_bench::media::Storage;
use deck_load_bench::play::{PlayConfig, run_rounds};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../fixtures/audio")
        .join(name)
}

#[test]
fn two_decks_play_load_and_seek_without_xruns() {
    let config = PlayConfig {
        files: vec![fixture("mp3-cbr.mp3"), fixture("opus.opus")],
        decks: 2,
        round_secs: 1.6,
        seeks: vec![(0.6, 0.5), (1.0, 0.2)],
        ready_ms: 100.0,
    };
    let report = run_rounds(&config, &Storage::Disk, &Arc::new(codec_registry()), None);
    assert_eq!(report.loads_ms.len(), 2);
    assert_eq!(report.seeks_ms.len(), 4);
    assert_eq!(report.xruns, 0);
    assert!(
        report.blocks > 200,
        "only {} engine blocks ran",
        report.blocks
    );
}
