use extism_pdk::*;

#[host_fn]
extern "ExtismHost" {
    fn tick() -> u64;
    fn log(message: String);
}

fn read_u32(input: &[u8]) -> u32 {
    u32::from_le_bytes(input[0..4].try_into().unwrap())
}

#[plugin_fn]
pub fn noop() -> FnResult<()> {
    Ok(())
}

#[plugin_fn]
pub fn add(input: Vec<u8>) -> FnResult<Vec<u8>> {
    let a = read_u32(&input[0..4]);
    let b = read_u32(&input[4..8]);
    Ok(a.wrapping_add(b).to_le_bytes().to_vec())
}

#[plugin_fn]
pub fn call_host(input: Vec<u8>) -> FnResult<Vec<u8>> {
    let times = read_u32(&input);
    let mut sum = 0u64;
    for _ in 0..times {
        sum = sum.wrapping_add(unsafe { tick()? });
    }
    if times == 0 {
        unsafe { log("call_host with zero calls".to_string())? };
    }
    Ok(sum.to_le_bytes().to_vec())
}

#[plugin_fn]
pub fn echo(payload: Vec<u8>) -> FnResult<Vec<u8>> {
    Ok(payload)
}

fn fib_recursive(n: u32) -> u64 {
    if n < 2 {
        n as u64
    } else {
        fib_recursive(n - 1) + fib_recursive(n - 2)
    }
}

#[plugin_fn]
pub fn fib(input: Vec<u8>) -> FnResult<Vec<u8>> {
    Ok(fib_recursive(read_u32(&input)).to_le_bytes().to_vec())
}

#[plugin_fn]
pub fn spin() -> FnResult<()> {
    loop {
        core::hint::spin_loop();
    }
}

#[plugin_fn]
pub fn grow(input: Vec<u8>) -> FnResult<Vec<u8>> {
    let grown = core::arch::wasm32::memory_grow(0, read_u32(&input) as usize) != usize::MAX;
    Ok(vec![grown as u8])
}
