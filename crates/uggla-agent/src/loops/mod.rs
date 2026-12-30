//! Spec 018 loops: what sits around the agent loop.
//!
//! - [`goal`]: a run, task or routine can carry a goal: what "done" means.
//! - [`checks`]: deterministic checks over what a run produced (from the goal or its skills).
//! - [`gate`]: the verification loop. When the model gives a final answer, the gate runs the
//!   checks, asks a cheap evaluator model and, when asked for, a fresh-context reviewer. A run
//!   that misses its goal goes back to work, up to a cap. A goal with a metric keeps its best
//!   attempt (hill climbing within a run).
//! - [`policy`]: the company AI policy loop. Repeated human approvals become rule suggestions,
//!   rules nobody uses are flagged and changes since the last review are reported. A person
//!   always decides; nothing here changes a rule on its own.
//! - [`trace`]: a run as OpenTelemetry spans (OTLP/JSON), with an optional exporter.
//! - [`evals`]: replays recorded runs against their goal checks.
//! - [`experiments`]: hill climbing across runs. Prompt and model variants are scored on a fixed
//!   set of recorded cases and a person promotes the winner. Experiments never touch policy and
//!   their runs never act: they get no tools.

pub mod evals;
pub mod experiments;
pub(crate) mod routes;
pub mod trace;

pub use uggla_runtime::loops::*;
