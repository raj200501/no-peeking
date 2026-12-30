//! no-peeking: deterministic answer-leakage checks for coding benchmarks.
//!
//! * [`audit`] finds every place the reference fix is reachable in a task
//!   workspace.
//! * [`trace`] reads an agent transcript and attributes each added line of
//!   the final patch to the observation it first appeared in.
//! * [`seal`] produces a clean copy of a workspace and proves it clean by
//!   running the audit on it.
//! * [`bench`] builds the synthetic corpora the measurements in the README
//!   come from.
//!
//! See docs/DESIGN.md for the reasoning behind each module.

pub mod archive;
pub mod audit;
pub mod bench;
pub mod cli;
pub mod fix;
pub mod gitio;
pub mod model;
pub mod normalize;
pub mod patch;
pub mod paths;
pub mod seal;
pub mod shell;
pub mod trace;
pub mod util;
pub mod views;
