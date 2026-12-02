//! Linux Calendar product entry and C1 persistence injection boundary.
//!
//! The product process consumes only the C3-inherited Desktop surface stream.
//! C1 Session authority and Calendar storage selection remain owner-side; the
//! default product store rejects every operation until that provider is
//! supplied.

#[cfg(feature = "linux-product-entry")]
pub mod product;
pub mod snapshot_session;
