use std::fmt;

/// Shared error type. Add variants only if essential; keep `Display` informative.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    InvalidDate(String),
    InvalidBond(String),
    InvalidInput(String),
    /// Yield solver failed to converge or price is outside attainable range.
    NoConvergence(String),
    Io(String),
}

pub type Result<T> = std::result::Result<T, Error>;

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::InvalidDate(s) => write!(f, "invalid date: {s}"),
            Error::InvalidBond(s) => write!(f, "invalid bond: {s}"),
            Error::InvalidInput(s) => write!(f, "invalid input: {s}"),
            Error::NoConvergence(s) => write!(f, "no convergence: {s}"),
            Error::Io(s) => write!(f, "io error: {s}"),
        }
    }
}

impl std::error::Error for Error {}
