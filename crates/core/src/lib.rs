//! hullspace core: read-only scanning plus consent-gated actions.
//!
//! Everything that changes the disk is `pub(crate)` and reachable only through
//! [`consent::ConsentGate`], so every front end gets the same safety rules.

pub mod analytics;
pub mod backup;
pub mod caches;
pub mod clean;
pub mod compat;
pub mod consent;
pub mod detect;
pub mod git;
pub mod health;
pub mod ledger;
pub mod migrate;
pub mod npm;
pub mod offload;
pub mod pnpm_migrate;
pub mod policy;
pub mod quarantine;
pub mod repro;
pub mod scan;
pub mod scope;
pub mod security;
pub mod size;
pub mod telemetry;
pub mod util;
pub mod worktrees;
