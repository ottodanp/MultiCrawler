//! Error types returned by the crawler crate.

use std::fmt;
use std::path::PathBuf;

use crate::events::RunState;

/// Typed errors surfaced across the crawler crate API.
///
/// Variants distinguish invalid configuration, storage failure, missing run or
/// directory access, invalid state transitions, browser unavailability, and
/// verification failures. Error messages never contain secret values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CrawlError {
    /// A configuration field failed validation.
    InvalidConfig {
        /// Field name matching the configuration contract.
        field: String,
        /// Human-readable validation message without secret values.
        message: String,
    },
    /// A storage operation failed.
    Storage {
        /// Optional path associated with the failure.
        path: Option<PathBuf>,
        /// Human-readable failure message without secret values.
        message: String,
    },
    /// A run directory, run database, or requested resource is missing.
    NotFound {
        /// Human-readable description of what was not found.
        message: String,
    },
    /// A lifecycle action is not allowed from the current run state.
    InvalidStateTransition {
        /// Current run state.
        state: RunState,
        /// Requested action.
        action: String,
    },
    /// No supported Chromium browser is installed or available.
    BrowserUnavailable {
        /// Human-readable failure message.
        message: String,
    },
    /// A browser verification step failed.
    Verification {
        /// Human-readable failure message without secret values.
        message: String,
    },
    /// The API entry point exists but its implementation lands in a later stage.
    NotImplemented {
        /// Fully qualified method name.
        method: &'static str,
    },
}

impl CrawlError {
    /// Stable machine-readable error code for client mapping.
    #[must_use]
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidConfig { .. } => "invalid_config",
            Self::Storage { .. } => "storage_error",
            Self::NotFound { .. } => "not_found",
            Self::InvalidStateTransition { .. } => "invalid_state_transition",
            Self::BrowserUnavailable { .. } => "browser_unavailable",
            Self::Verification { .. } => "verification_failed",
            Self::NotImplemented { .. } => "not_implemented",
        }
    }

    /// Field name for configuration validation errors, if any.
    #[must_use]
    pub fn field(&self) -> Option<&str> {
        match self {
            Self::InvalidConfig { field, .. } => Some(field),
            _ => None,
        }
    }
}

impl fmt::Display for CrawlError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidConfig { field, message } => {
                write!(f, "invalid configuration for {field}: {message}")
            }
            Self::Storage { path, message } => match path {
                Some(path) => write!(f, "storage error at {}: {message}", path.display()),
                None => write!(f, "storage error: {message}"),
            },
            Self::NotFound { message } => write!(f, "not found: {message}"),
            Self::InvalidStateTransition { state, action } => {
                write!(
                    f,
                    "cannot {action} while the run is in state {}",
                    state.as_str()
                )
            }
            Self::BrowserUnavailable { message } => {
                write!(f, "browser unavailable: {message}")
            }
            Self::Verification { message } => write!(f, "verification failed: {message}"),
            Self::NotImplemented { method } => write!(f, "{method} is not implemented yet"),
        }
    }
}

impl std::error::Error for CrawlError {}
