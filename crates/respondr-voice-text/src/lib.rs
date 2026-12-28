//! # MissedCall Respondr: voice and texting update
//!
//! Sixteen modules from the parked MissedCall Respondr list (Agent Hub session audit, Dec 27 2026),
//! each behind a feature switch that is **on by default** — a new module compiles in switched on
//! (David's standing rule, Duet 01MAY9P0W58AXFS99VSQD0MX43). Explicit `-slug` in `RESPONDR_FEATURES`,
//! `RESPONDR_FEATURE_<NAME>=0` or a `respondr_tenant_features` row with `enabled = 0` turns one off.
//!
//! Every text and every call these modules make goes through [`gate::Gate`], which checks, in code,
//! before anything leaves: the client's kill switch, opt-outs (STOP, honored across the whole
//! client account), consent, 10DLC approval for texts, quiet hours in the lead's time zone and the
//! daily limit on unprompted messages. Modules never hold the raw Telnyx client; they get a
//! [`gate::Messenger`] or [`gate::Dialer`], which only send after the gate allows it.
//!
//! The crate plugs into the existing Respondr app through four traits:
//! [`store::Store`] (database), [`telnyx::TelnyxApi`] (Telnyx REST),
//! [`coreswift::CoreSwiftApi`] (booking/CRM) and [`brain::Brain`] (answers and intent).
//! See `INSTALL.md` for where each module mounts.

pub mod booking;
pub mod brain;
pub mod campaigns;
pub mod clock;
pub mod config;
pub mod coreswift;
pub mod error;
pub mod events;
pub mod features;
pub mod gate;
pub mod hub;
pub mod phone;
pub mod plans;
pub mod portal;
pub mod routes;
pub mod services;
pub mod store;
pub mod telnyx;
pub mod types;
pub mod worker;

#[cfg(test)]
pub mod testkit;

pub use config::{Config, Feature, Switches};
pub use error::{Error, Result};
pub use services::Services;
