//! The operating system's randomness and the wall clock.

use chrono::{DateTime, Utc};
use rand::RngCore;

use crate::domain::ports::{Clock, Randomness};

/// [`Randomness`] from the thread's cryptographic generator.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemRandomness;

impl Randomness for SystemRandomness {
    fn bytes(&self, len: usize) -> Vec<u8> {
        let mut bytes = vec![0_u8; len];
        rand::rng().fill_bytes(&mut bytes);
        bytes
    }
}

/// [`Clock`] from the system time.
#[derive(Debug, Clone, Copy, Default)]
pub struct SystemClock;

impl Clock for SystemClock {
    fn now(&self) -> DateTime<Utc> {
        Utc::now()
    }
}
