//! `oddsim.v1` messages generated from proto/ (see build.rs), with serde impls in the
//! canonical Protobuf JSON mapping.

#[allow(clippy::all, clippy::pedantic)]
pub mod oddsim {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/oddsim.v1.rs"));
        include!(concat!(env!("OUT_DIR"), "/oddsim.v1.serde.rs"));
    }
}

pub use oddsim::v1;
/// Well-known `google.protobuf.Timestamp`, with canonical JSON (RFC 3339).
pub use pbjson_types::Timestamp;
