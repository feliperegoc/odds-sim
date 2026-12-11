//! `oddsim.v1` messages generated from proto/ (see build.rs).

#[allow(clippy::all, clippy::pedantic)]
pub mod oddsim {
    pub mod v1 {
        include!(concat!(env!("OUT_DIR"), "/oddsim.v1.rs"));
    }
}

pub use oddsim::v1;
