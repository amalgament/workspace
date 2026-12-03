//! Adapters the domain calls.

#[cfg(feature = "postgres")]
pub mod aes_gcm_sealer;
pub mod entity_access_roles;
#[cfg(feature = "http")]
pub mod http_transport;
#[cfg(feature = "kms")]
pub mod kms_sealer;
#[cfg(feature = "postgres")]
pub mod pg_connection_repo;
