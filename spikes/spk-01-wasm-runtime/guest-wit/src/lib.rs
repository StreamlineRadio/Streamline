wit_bindgen::generate!({
    path: "../wit",
    world: "module",
});

use streamline::spike::host;

struct Module;

impl Guest for Module {
    fn noop() {}

    fn add(a: u32, b: u32) -> u32 {
        a.wrapping_add(b)
    }

    fn call_host(times: u32) -> u64 {
        let mut sum = 0u64;
        for _ in 0..times {
            sum = sum.wrapping_add(host::tick());
        }
        if times == 0 {
            host::log("call-host with zero calls");
        }
        sum
    }

    fn echo(payload: Vec<u8>) -> Vec<u8> {
        payload
    }

    fn fib(n: u32) -> u64 {
        if n < 2 {
            n as u64
        } else {
            Self::fib(n - 1) + Self::fib(n - 2)
        }
    }

    fn spin() {
        loop {
            core::hint::spin_loop();
        }
    }

    fn grow(pages: u32) -> bool {
        core::arch::wasm32::memory_grow(0, pages as usize) != usize::MAX
    }
}

export!(Module);
