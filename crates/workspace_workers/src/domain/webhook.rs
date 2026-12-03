//! A worker's inbound webhook: a secret URL whose calls run the worker as
//! the person who turned it on, on the version they approved to run
//! unattended.

pub mod models;
pub mod ports;
pub mod service;
pub mod token;
