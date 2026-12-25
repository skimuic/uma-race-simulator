//! Uma Drafter 5v5 experiment harness (Runaway paper): 10 runners per race, 5 per team, podium points, matches of up
//! to 7 races. Not game code: it builds `RaceInput`s, runs the engine unchanged and records results. The only engine
//! data it touches is the spot struggle entry gap (`SpotStruggleEntry`), when a run asks for a non-default value.
//! See docs/draft5v5.md.

pub mod cli;
pub mod config;
pub mod draftsim;
pub mod experiment;
pub mod next;
pub mod rules;
pub mod run;
pub mod study;
pub mod warp;
#[cfg(test)]
mod tests;
