//! What can go wrong, and how the API answers it.

use jardin_core::ApiError;

/// A git store error.
///
/// [`GitError::Refused`] is what the person or the session asked for and can't be done (no such
/// branch, a conflict, git's own complaint); the API answers it with 400 and the text as it is,
/// as the Python server did. [`GitError::Internal`] is the server failing (the database, the
/// disk), answered with 500.
#[derive(Debug, thiserror::Error)]
pub enum GitError {
    #[error("{0}")]
    Refused(String),
    #[error("{0:#}")]
    Internal(#[from] anyhow::Error),
}

pub type Result<T, E = GitError> = std::result::Result<T, E>;

/// `Err(GitError::Refused(..))`, with `format!` arguments.
macro_rules! refuse {
    ($($arg:tt)*) => {
        return Err($crate::error::GitError::Refused(format!($($arg)*)))
    };
}
pub(crate) use refuse;

impl GitError {
    pub fn refused(msg: impl Into<String>) -> Self {
        Self::Refused(msg.into())
    }
}

impl From<GitError> for ApiError {
    fn from(e: GitError) -> Self {
        match e {
            GitError::Refused(m) => ApiError::bad_request(m),
            GitError::Internal(e) => ApiError::internal(format!("{e:#}")),
        }
    }
}

impl From<std::io::Error> for GitError {
    fn from(e: std::io::Error) -> Self {
        Self::Internal(e.into())
    }
}
