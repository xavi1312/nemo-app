//! Core library for `nemo`: detection, substitution, map and report.
//!
//! This crate performs no terminal I/O, reads no environment variables and
//! never opens network connections.

pub mod detect;
pub mod text;
pub mod validate;

pub use detect::{
    Category, Confidence, DetectError, Detector, Hit, NAME_THRESHOLD, RuleSet, resolve_overlaps,
};
