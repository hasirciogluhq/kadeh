//! Blocking, filesystem-level logic of kadeh: runtimes, bottles, sandbox profiles,
//! launch plans and doctor checks. No daemon or network-server code lives here.
//! The service calls these functions from `tokio::task::spawn_blocking`.

pub mod bottle;
pub mod components;
pub mod config;
pub mod doctor;
pub mod gfxtest;
pub mod graphics;
pub mod launch;
pub mod mounts;
pub mod paths;
pub mod runtime;
pub mod sandbox;
pub mod winsvc;

mod util;

pub use paths::Paths;

/// Progress callback for long operations (download, unpack, wineboot).
pub type Progress<'a> = &'a (dyn Fn(&str) + Sync);

/// Errors carry an [`kadeh_proto::ErrorCode`] so the service can map them to `ApiError`.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0} not found")]
    NotFound(String),
    #[error("{0} already exists")]
    AlreadyExists(String),
    #[error("invalid argument: {0}")]
    InvalidArgument(String),
    #[error(transparent)]
    Other(#[from] anyhow::Error),
}

pub type Result<T, E = Error> = std::result::Result<T, E>;

impl From<std::io::Error> for Error {
    fn from(e: std::io::Error) -> Self {
        Error::Other(e.into())
    }
}

impl From<Error> for kadeh_proto::ApiError {
    fn from(e: Error) -> Self {
        use kadeh_proto::{ApiError, ErrorCode};
        match e {
            Error::NotFound(m) => ApiError::new(ErrorCode::NotFound, format!("{m} not found")),
            Error::AlreadyExists(m) => ApiError::new(ErrorCode::AlreadyExists, format!("{m} already exists")),
            Error::InvalidArgument(m) => ApiError::new(ErrorCode::InvalidArgument, m),
            Error::Other(e) => ApiError::internal(e),
        }
    }
}
