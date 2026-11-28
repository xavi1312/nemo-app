//! Core library for `nemo`: detection, substitution, map and report.
//!
//! This crate performs no terminal I/O, reads no environment variables and
//! never opens network connections.

pub mod detect;
pub mod validate;

pub use detect::{Category, Confidence, DetectError, Hit, RuleSet, resolve_overlaps};
