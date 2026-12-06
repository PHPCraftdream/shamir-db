//! SCALE-ENVELOPE-1M (#2134) bench crate root — a tiny tracked wrapper so
//! the bench entry path `benches/durability/scale_envelope.rs` stays within
//! the layout ceiling for `benches/durability/` (the real implementation is
//! split into modules under `benches/scale_envelope/`, whose `main.rs` holds
//! the full phase documentation, including the one-shot rationale for not
//! using `bench_scale_tool::Harness`).

// `entry`'s own submodules (`build`, `fixture`, `model`, `reopen`,
// `writer`) resolve relative to the directory of the file named here.
#[path = "../scale_envelope/main.rs"]
mod entry;

use shamir_bench_utils::install_peak_alloc;

install_peak_alloc!();

#[tokio::main]
async fn main() {
    entry::run().await;
}
