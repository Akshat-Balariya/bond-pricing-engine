//! Deterministic, high-throughput bond pricing engine.
//!
//! Module ownership (see CONTRACT in each file; signatures are frozen):
//! - `error`    : shared error type
//! - `date`     : civil date arithmetic (epoch-day integer)
//! - `daycount` : day-count conventions
//! - `calendar` : business-day calendars and adjustment conventions
//! - `schedule` : bond definition and cash-flow schedule generation
//! - `curve`    : zero-curve market data and z-spread pricing
//! - `demand`    : investor-demand models, price/yield elasticity, clearing price
//! - `pricing`  : price/yield/accrued/risk analytics
//! - `batch`    : parallel batch pricing API
//! - `io`       : CSV/JSON input and output

pub mod batch;
pub mod calendar;
pub mod curve;
pub mod demand;
pub mod date;
pub mod daycount;
pub mod error;
pub mod io;
pub mod pricing;
pub mod schedule;
