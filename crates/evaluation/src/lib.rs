//! Whether one agent version does better than another, and how sure
//! anyone can be of it.
//!
//! This package runs nothing and judges nothing. It is handed the
//! verdicts of evaluation runs that were made and judged elsewhere, and
//! says what they show:
//!
//! 1. which runs are held against each other, what counts and what does
//!    not: [`comparison`]
//! 2. whether a candidate is promoted: [`gate`]
//!
//! and under both, the arithmetic: [`chance`].
//!
//! The verdicts come in files (`contracts/evaluation.md`):
//!
//! 3. what is to be run, and every run with its pair: [`set`] and
//!    [`runs`], with what the two share in [`files`]
//! 4. for which candidates a guard set was used, and what the release
//!    gate answered: [`journal`]
//!
//! This library does no input or output of its own, reads no clock and
//! draws no random number, so every answer it gives can be worked out
//! again from the same bytes. The program `evaluate` beside it
//! (`src/main.rs`) is what reads, writes and prints.

pub mod chance;
pub mod comparison;
pub mod files;
pub mod gate;
pub mod journal;
pub mod runs;
pub mod set;
