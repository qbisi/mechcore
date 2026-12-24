//! In-process Mechabellum adapter.
//!
//! The `cdylib` is loaded into the game process. It exposes a Unix socket for
//! clients of `mechcore-protocol` and executes validated operations on Unity's
//! main thread.

#![cfg_attr(
    not(all(target_os = "macos", target_arch = "aarch64")),
    allow(dead_code, unused_imports)
)]

mod capture;
mod control;
mod exp_range;
mod headless;
mod il2cpp;
mod offline;
mod operations;
mod production;
mod reach;
mod rebirth;
mod runtime;
mod rvo;
mod scheduler;
mod selector;
mod siege;
mod statistics;
mod tournament;
mod watch;

use std::panic::{AssertUnwindSafe, catch_unwind};
use std::thread;

#[cfg(target_os = "macos")]
#[used]
#[unsafe(link_section = "__DATA,__mod_init_func")]
static INITIALIZER: extern "C" fn() = initialize;

extern "C" fn initialize() {
    // Never execute Rust initialization or IL2CPP work in dyld's loader lock.
    // The worker waits for runtime exports, then resolves metadata and executes
    // requests on Unity's already-attached main thread. Keeping a windowless
    // game out of the Dock is the exception, since it has to precede the
    // process's check-in, and it touches CoreFoundation alone.
    let _ = catch_unwind(AssertUnwindSafe(|| {
        #[cfg(target_os = "macos")]
        headless::keep_out_of_the_dock();
        if let Err(error) = thread::Builder::new()
            .name("mechcore-adapter".into())
            .spawn(runtime::worker)
        {
            eprintln!("cannot start mechcore adapter worker: {error}");
        }
    }));
}
