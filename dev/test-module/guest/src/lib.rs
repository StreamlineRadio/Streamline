#![cfg(target_family = "wasm")]

use std::hint::black_box;
use std::sync::atomic::{AtomicU32, Ordering};

use exports::test::module::commands::{Guest, Song};
use test::module::gate;

wit_bindgen::generate!({ path: "wit" });

struct Module;

impl Guest for Module {
    fn shout(song: Song) -> Result<Song, String> {
        if song.title.is_empty() {
            return Err(format!("song {} has no title", song.id));
        }
        Ok(Song {
            title: song.title.to_uppercase(),
            ..song
        })
    }

    fn count() -> u32 {
        static CALLS: AtomicU32 = AtomicU32::new(0);
        CALLS.fetch_add(1, Ordering::Relaxed) + 1
    }

    fn spin() {
        loop {
            std::hint::spin_loop();
        }
    }

    fn grow(pages: u32) -> bool {
        core::arch::wasm32::memory_grow(0, pages as usize) != usize::MAX
    }

    fn fill(bytes: u32) -> u32 {
        black_box(vec![1u8; bytes as usize])
            .iter()
            .map(|byte| u32::from(*byte))
            .sum()
    }

    fn recurse() -> u32 {
        deeper(0)
    }

    fn trap() {
        core::arch::wasm32::unreachable()
    }

    fn panic() {
        panic!("the module gives up")
    }

    fn wait() {
        gate::wait();
    }

    fn who_am_i() -> String {
        gate::who_am_i()
    }
}

#[expect(unconditional_recursion, reason = "the host has to stop it")]
fn deeper(depth: u32) -> u32 {
    let here = black_box([depth; 16]);
    deeper(depth + 1) + black_box(here)[0]
}

export!(Module);
