use std::fmt;
use std::path::Path;

use multicrawler_crawler::CrawlError;
use serde::{Deserialize, Serialize};

/// Typed command failure serialized to the WebView as `CmdError`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CmdError {
    pub code: String,
    pub message: String,
    pub field: Option<String>,
}

impl CmdError {
    pub fn new(code: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: code.into(),
            message: message.into(),
            field: None,
        }
    }

    pub fn validation(field: impl Into<String>, message: impl Into<String>) -> Self {
        Self {
            code: "validation_error".to_owned(),
            message: message.into(),
            field: Some(field.into()),
        }
    }

    pub fn not_found(field: Option<&str>, message: impl Into<String>) -> Self {
        Self {
            code: "not_found".to_owned(),
            message: message.into(),
            field: field.map(str::to_owned),
        }
    }

    pub fn storage(path: Option<&Path>, message: impl Into<String>) -> Self {
        let message = message.into();
        let message = match path {
            Some(path) => format!("{message} ({})", path.display()),
            None => message,
        };
        Self {
            code: "storage_error".to_owned(),
            message,
            field: None,
        }
    }

    pub fn with_field(mut self, field: &str) -> Self {
        if self.field.is_none() {
            self.field = Some(field.to_owned());
        }
        self
    }
}

impl From<CrawlError> for CmdError {
    fn from(error: CrawlError) -> Self {
        Self {
            code: error.code().to_owned(),
            message: error.to_string(),
            field: error.field().map(str::to_owned),
        }
    }
}

impl fmt::Display for CmdError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.field {
            Some(field) => write!(f, "{} ({field}): {}", self.code, self.message),
            None => write!(f, "{}: {}", self.code, self.message),
        }
    }
}

impl std::error::Error for CmdError {}

/// Maps a crawler configuration error into a client field validation error.
pub fn validation_from_crawl(error: CrawlError) -> CmdError {
    match error {
        CrawlError::InvalidConfig { field, message } => CmdError::validation(field, message),
        other => CmdError::from(other),
    }
}
