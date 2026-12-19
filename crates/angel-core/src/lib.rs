//! Shared domain and integration boundaries. Timestamps are Unix milliseconds UTC.
mod domain;
mod drivers;
pub mod protocol;
pub use domain::*;
pub use drivers::*;
