//! `cargo upgrade`
#![warn(
    missing_docs,
    missing_debug_implementations,
    missing_copy_implementations,
    trivial_casts,
    trivial_numeric_casts,
    unsafe_code,
    unstable_features,
    unused_import_braces,
    unused_qualifications
)]

mod cli;

use std::process;

fn main() {
    if let Err(err) = cli::exec() {
        eprintln!("Error: {err:?}");

        process::exit(1);
    }
}
