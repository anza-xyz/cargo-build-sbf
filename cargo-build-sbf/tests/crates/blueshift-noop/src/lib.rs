//! A noop program for the Blueshift toolchain.
//!
//! The toolchain builds for `bpfel-unknown-none` with `-Z build-std=core,alloc`,
//! so the program is `no_std` and brings its own panic handler.

#![cfg_attr(target_arch = "bpf", no_std)]

#[cfg(target_arch = "bpf")]
#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    loop {}
}

#[unsafe(no_mangle)]
pub extern "C" fn entrypoint(_input: *mut u8) -> u64 {
    0
}
