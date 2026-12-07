//! Runs the Rust blocks of each `docs/guide/` page as doctests.
//!
//! Each page is attached to a private item that exists only under
//! `cfg(doctest)` and only when every Cargo feature its blocks use is on, so
//! the zero-feature and all-features doctest runs both pass.

#[doc = include_str!("../docs/guide/SUMMARY.md")]
struct Summary;

#[doc = include_str!("../docs/guide/index.md")]
struct Index;

#[doc = include_str!("../docs/guide/rust-api.md")]
struct RustApi;

#[cfg(all(feature = "modules", feature = "macros"))]
#[doc = include_str!("../docs/guide/language.md")]
struct Language;

#[cfg(all(feature = "io", feature = "modules"))]
#[doc = include_str!("../docs/guide/io.md")]
struct Io;

#[cfg(feature = "pipe")]
#[doc = include_str!("../docs/guide/pipes.md")]
struct Pipes;

#[cfg(all(feature = "macros", feature = "modules"))]
#[doc = include_str!("../docs/guide/macros.md")]
struct Macros;

#[cfg(all(
    feature = "modules",
    feature = "include",
    feature = "macros",
    feature = "io"
))]
#[doc = include_str!("../docs/guide/modules.md")]
struct Modules;
