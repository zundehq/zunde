//! The numbers a person is shown of what the platform did: what was
//! counted, of how many, how far the count can be trusted, and what was
//! not there to count.
//!
//! This package counts; it shows nothing itself. It is handed what was
//! read of an export of the record and of the evaluation files, and
//! gives back six families of numbers. Its modules, in three groups:
//!
//! 1. how a figure is built, and what each kind of figure promises:
//!    [`number`], and under it the arithmetic of the intervals:
//!    [`interval`]
//! 2. effects, security, cost and time, and human review, from an export
//!    of the record: [`from_record`]
//! 3. reliability and experiments, from the evaluation files:
//!    [`from_evaluation`]
//!
//! This library does no input or output of its own, reads no clock and
//! draws no random number, so every number it gives can be worked out
//! again from the same bytes. The program `dashboard`
//! (`crates/dashboard`) is what reads the files and shows the numbers.

pub mod from_evaluation;
pub mod from_record;
pub mod interval;
pub mod number;

#[cfg(test)]
mod simulated;
