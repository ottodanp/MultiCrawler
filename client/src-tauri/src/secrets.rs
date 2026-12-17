//! Windows DPAPI-protected imported Cookie header storage.
//!
//! Only ciphertext is stored on disk under
//! `%LOCALAPPDATA%\MultiCrawler\secrets\cookies\<site_id>.dpapi`, and only
//! decrypted values are handed to the crawler in memory. Error messages never
//! contain a Cookie header value.

use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::db::SiteSummary;
use crate::error::CmdError;

/// Maximum accepted imported Cookie header length in bytes after trimming.
pub const MAX_COOKIE_HEADER_BYTES: usize = 8192;

/// Typed error code for an unreadable or corrupt stored Cookie header blob.
pub const MISSING_SECRET_CODE: &str = "missing_secret";

/// Session metadata returned by session commands; never includes the secret.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SessionStatus {
    pub cookie_header_present: bool,
    pub cookie_header_length: u64,
    pub profile_exists: bool,
}

/// Root-relative DPAPI secret and browser-profile store.
///
/// Production uses `%LOCALAPPDATA%\MultiCrawler`; tests construct an isolated
/// temporary root so real user app data and profile directories are untouched.
#[derive(Debug, Clone)]
pub struct SecretStore {
    root: PathBuf,
}

impl SecretStore {
    /// Create a store rooted at the MultiCrawler local data directory.
    #[must_use]
    pub fn new(local_data_root: PathBuf) -> Self {
        Self {
            root: local_data_root,
        }
    }

    /// Create a store rooted at the default local app data directory.
    #[must_use]
    pub fn default_local() -> Self {
        Self::new(default_local_data_root())
    }

    /// MultiCrawler local data directory (`%LOCALAPPDATA%\MultiCrawler`).
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Directory holding encrypted per-site Cookie blobs.
    #[must_use]
    pub fn cookies_dir(&self) -> PathBuf {
        self.root.join("secrets").join("cookies")
    }

    /// Directory holding per-site persistent browser profiles.
    #[must_use]
    pub fn profiles_root(&self) -> PathBuf {
        self.root.join("browser-profiles")
    }

    /// Deterministic browser profile directory for a normalized registrable
    /// domain or exact start host, matching the crawler's profile key.
    #[must_use]
    pub fn profile_dir_for_domain(&self, registrable_domain: &str) -> PathBuf {
        self.profiles_root()
            .join(site_profile_key(registrable_domain))
    }

    /// Return whether the site's browser profile directory exists.
    #[must_use]
    pub fn profile_exists(&self, registrable_domain: &str) -> bool {
        fs::metadata(self.profile_dir_for_domain(registrable_domain))
            .map(|metadata| metadata.is_dir())
            .unwrap_or(false)
    }

    /// Validate a command-supplied site ID and return its canonical spelling.
    pub fn validate_site_id(site_id: &str) -> Result<String, CmdError> {
        let trimmed = site_id.trim();
        if trimmed.is_empty() {
            return Err(CmdError::validation("site_id", "site_id is required"));
        }
        let parsed = Uuid::parse_str(trimmed)
            .map_err(|_| CmdError::validation("site_id", "site_id must be a canonical UUIDv7"))?;
        if parsed.get_version_num() != 7 || parsed.to_string() != trimmed {
            return Err(CmdError::validation(
                "site_id",
                "site_id must be a canonical UUIDv7",
            ));
        }
        Ok(trimmed.to_owned())
    }

    /// Validate and normalize an imported Cookie header value.
    pub fn validate_cookie_header(raw: &str) -> Result<String, CmdError> {
        if raw.chars().any(char::is_control) {
            return Err(CmdError::validation(
                "cookie_header",
                "cookie_header must not contain control characters",
            ));
        }
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Err(CmdError::validation(
                "cookie_header",
                "cookie_header must not be empty",
            ));
        }
        if trimmed.len() > MAX_COOKIE_HEADER_BYTES {
            return Err(CmdError::validation(
                "cookie_header",
                format!("cookie_header must not exceed {MAX_COOKIE_HEADER_BYTES} bytes"),
            ));
        }
        Ok(trimmed.to_owned())
    }

    fn validate_and_path(&self, site_id: &str) -> Result<(String, PathBuf), CmdError> {
        let site_id = Self::validate_site_id(site_id)?;
        let path = self.cookies_dir().join(format!("{site_id}.dpapi"));
        Ok((site_id, path))
    }

    /// Atomically store an encrypted Cookie header for a validated saved site.
    pub fn write_cookie_header(
        &self,
        site: &SiteSummary,
        raw_header: &str,
    ) -> Result<SessionStatus, CmdError> {
        let header = Self::validate_cookie_header(raw_header)?;
        let site_id = Self::validate_site_id(&site.site_id)?;
        let protected = dpapi::protect(header.as_bytes()).map_err(|message| {
            CmdError::new(
                "storage_error",
                format!("failed to protect Cookie header: {message}"),
            )
        })?;
        let dir = self.ensure_secrets_dir()?;
        let path = dir.join(format!("{site_id}.dpapi"));
        self.ensure_replaceable_target(&path)?;
        write_atomic(&path, &protected)?;
        Ok(SessionStatus {
            cookie_header_present: true,
            cookie_header_length: header.len() as u64,
            profile_exists: self.profile_exists(&site.registrable_domain),
        })
    }

    /// Delete any stored Cookie blob for a saved site, idempotently.
    pub fn clear_cookie_header(&self, site: &SiteSummary) -> Result<SessionStatus, CmdError> {
        let (_, path) = self.validate_and_path(&site.site_id)?;
        self.remove_secret_file(&path)?;
        Ok(SessionStatus {
            cookie_header_present: false,
            cookie_header_length: 0,
            profile_exists: self.profile_exists(&site.registrable_domain),
        })
    }

    /// Report session status without ever returning the Cookie header value.
    pub fn session_status(&self, site: &SiteSummary) -> Result<SessionStatus, CmdError> {
        let header_length = self
            .read_decrypted_for_site_id(&site.site_id)?
            .map_or(0, |header| header.len() as u64);
        Ok(SessionStatus {
            cookie_header_present: header_length > 0,
            cookie_header_length: header_length,
            profile_exists: self.profile_exists(&site.registrable_domain),
        })
    }

    /// Read and decrypt a stored Cookie header for a saved site ID.
    ///
    /// This is used by `RunManager` when building in-memory `RunSecrets` and
    /// by session status queries. The returned value is never serialized.
    pub fn read_cookie_header(&self, site_id: &str) -> Result<Option<String>, CmdError> {
        self.read_decrypted_for_site_id(site_id)
    }

    /// Remove a site's stored Cookie blob using its canonical site ID.
    pub fn remove_cookie_blob(&self, site_id: &str) -> Result<(), CmdError> {
        let (_, path) = self.validate_and_path(site_id)?;
        self.remove_secret_file(&path)
    }

    /// Remove a site's browser profile directory only when it is contained in
    /// the profile root and is not a reparse point escaping the root.
    pub fn remove_profile_for_domain(&self, registrable_domain: &str) -> Result<(), CmdError> {
        let key = site_profile_key(registrable_domain);
        if !is_site_key(&key) {
            return Err(CmdError::new(
                "storage_error",
                "browser profile key is invalid",
            ));
        }
        let base = self.profiles_root();
        let base_meta = match fs::symlink_metadata(&base) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(CmdError::storage(Some(&base), error.to_string()));
            }
        };
        if is_reparse_or_symlink(&base_meta) || !base_meta.is_dir() {
            return Err(CmdError::storage(
                Some(&base),
                "browser profile root must be a regular directory",
            ));
        }
        let canonical_root = fs::canonicalize(&self.root)
            .map_err(|error| CmdError::storage(Some(&self.root), error.to_string()))?;
        let canonical_base = fs::canonicalize(&base)
            .map_err(|error| CmdError::storage(Some(&base), error.to_string()))?;
        if !canonical_base.starts_with(&canonical_root) {
            return Err(CmdError::storage(
                Some(&base),
                "browser profile root escapes the local data directory",
            ));
        }
        let candidate = base.join(&key);
        let meta = match fs::symlink_metadata(&candidate) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
            Err(error) => {
                return Err(CmdError::storage(Some(&candidate), error.to_string()));
            }
        };
        if is_reparse_or_symlink(&meta) {
            // Remove only the link/junction entry itself, never its target.
            remove_reparse_entry(&candidate)?;
            return Ok(());
        }
        if !meta.is_dir() {
            return Err(CmdError::storage(
                Some(&candidate),
                "browser profile path is not a directory",
            ));
        }
        let canonical_candidate = fs::canonicalize(&candidate)
            .map_err(|error| CmdError::storage(Some(&candidate), error.to_string()))?;
        if !canonical_candidate.starts_with(&canonical_base)
            || canonical_candidate == canonical_base
        {
            return Err(CmdError::storage(
                Some(&candidate),
                "browser profile path escapes the profile root",
            ));
        }
        fs::remove_dir_all(&canonical_candidate)
            .map_err(|error| CmdError::storage(Some(&candidate), error.to_string()))
    }

    fn ensure_secrets_dir(&self) -> Result<PathBuf, CmdError> {
        fs::create_dir_all(&self.root)
            .map_err(|error| CmdError::storage(Some(&self.root), error.to_string()))?;
        let root_meta = fs::symlink_metadata(&self.root)
            .map_err(|error| CmdError::storage(Some(&self.root), error.to_string()))?;
        if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
            return Err(CmdError::storage(
                Some(&self.root),
                "local data root must be a regular directory",
            ));
        }
        let canonical_root = fs::canonicalize(&self.root)
            .map_err(|error| CmdError::storage(Some(&self.root), error.to_string()))?;
        let mut current = self.root.clone();
        for component in ["secrets", "cookies"] {
            current.push(component);
            match fs::symlink_metadata(&current) {
                Ok(metadata) if is_reparse_or_symlink(&metadata) => {
                    return Err(CmdError::storage(
                        Some(&current),
                        "secret storage path must not be a reparse point",
                    ));
                }
                Ok(metadata) if !metadata.is_dir() => {
                    return Err(CmdError::storage(
                        Some(&current),
                        "secret storage path is not a directory",
                    ));
                }
                Ok(_) => {}
                Err(error) if error.kind() == ErrorKind::NotFound => {
                    fs::create_dir(&current)
                        .map_err(|error| CmdError::storage(Some(&current), error.to_string()))?;
                }
                Err(error) => {
                    return Err(CmdError::storage(Some(&current), error.to_string()));
                }
            }
        }
        let canonical = fs::canonicalize(&current)
            .map_err(|error| CmdError::storage(Some(&current), error.to_string()))?;
        if !canonical.starts_with(&canonical_root) {
            return Err(CmdError::storage(
                Some(&current),
                "secret storage directory escapes the local data directory",
            ));
        }
        Ok(canonical)
    }

    fn ensure_replaceable_target(&self, path: &Path) -> Result<(), CmdError> {
        match fs::symlink_metadata(path) {
            Ok(metadata) if metadata.file_type().is_symlink() || !metadata.is_file() => Err(
                CmdError::storage(Some(path), "secret path is not a regular file"),
            ),
            Ok(_) => Ok(()),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(CmdError::storage(Some(path), error.to_string())),
        }
    }

    fn checked_existing_cookies_dir(&self) -> Result<Option<PathBuf>, CmdError> {
        let root_meta = match fs::symlink_metadata(&self.root) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(CmdError::storage(Some(&self.root), error.to_string())),
        };
        if is_reparse_or_symlink(&root_meta) || !root_meta.is_dir() {
            return Err(CmdError::storage(
                Some(&self.root),
                "local data root must be a regular directory",
            ));
        }
        let canonical_root = fs::canonicalize(&self.root)
            .map_err(|error| CmdError::storage(Some(&self.root), error.to_string()))?;
        let mut current = self.root.clone();
        for component in ["secrets", "cookies"] {
            current.push(component);
            let metadata = match fs::symlink_metadata(&current) {
                Ok(metadata) => metadata,
                Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
                Err(error) => {
                    return Err(CmdError::storage(Some(&current), error.to_string()));
                }
            };
            if is_reparse_or_symlink(&metadata) {
                return Err(CmdError::storage(
                    Some(&current),
                    "secret storage path must not be a reparse point",
                ));
            }
            if !metadata.is_dir() {
                return Err(CmdError::storage(
                    Some(&current),
                    "secret storage path is not a directory",
                ));
            }
            let canonical = fs::canonicalize(&current)
                .map_err(|error| CmdError::storage(Some(&current), error.to_string()))?;
            if !canonical.starts_with(&canonical_root) {
                return Err(CmdError::storage(
                    Some(&current),
                    "secret storage directory escapes the local data directory",
                ));
            }
        }
        Ok(Some(current))
    }

    fn remove_secret_file(&self, path: &Path) -> Result<(), CmdError> {
        let Some(dir) = self.checked_existing_cookies_dir()? else {
            return Ok(());
        };
        let file_name = path
            .file_name()
            .ok_or_else(|| CmdError::new("storage_error", "secret path has no file name"))?;
        let path = dir.join(file_name);
        match fs::symlink_metadata(&path) {
            Ok(metadata) if metadata.file_type().is_symlink() => {
                fs::remove_file(&path)
                    .map_err(|error| CmdError::storage(Some(&path), error.to_string()))?;
                Ok(())
            }
            Ok(metadata) if metadata.is_file() => {
                fs::remove_file(&path)
                    .map_err(|error| CmdError::storage(Some(&path), error.to_string()))?;
                Ok(())
            }
            Ok(_) => Err(CmdError::storage(
                Some(&path),
                "secret path is not a regular file",
            )),
            Err(error) if error.kind() == ErrorKind::NotFound => Ok(()),
            Err(error) => Err(CmdError::storage(Some(&path), error.to_string())),
        }
    }

    fn read_decrypted_for_site_id(&self, site_id: &str) -> Result<Option<String>, CmdError> {
        let (_, path) = self.validate_and_path(site_id)?;
        let Some(dir) = self.checked_existing_cookies_dir()? else {
            return Ok(None);
        };
        let file_name = path
            .file_name()
            .ok_or_else(|| CmdError::new("storage_error", "secret path has no file name"))?;
        let path = dir.join(file_name);
        let metadata = match fs::symlink_metadata(&path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
            Err(error) => return Err(CmdError::storage(Some(&path), error.to_string())),
        };
        if metadata.file_type().is_symlink() || !metadata.is_file() {
            return Err(missing_secret_error());
        }
        let encrypted = fs::read(&path).map_err(|_| missing_secret_error())?;
        if encrypted.is_empty() {
            return Err(missing_secret_error());
        }
        let plaintext = dpapi::unprotect(&encrypted).map_err(|_| missing_secret_error())?;
        let header = String::from_utf8(plaintext).map_err(|_| missing_secret_error())?;
        Ok(Some(header))
    }
}

/// Lowercase hex SHA-256 key for a normalized registrable domain or exact
/// start host, aligned with the crawler profile directory key.
#[must_use]
pub fn site_profile_key(registrable_domain: &str) -> String {
    let mut normalized = registrable_domain.trim().to_ascii_lowercase();
    if let Some(stripped) = normalized.strip_suffix('.') {
        normalized = stripped.to_owned();
    }
    let digest = Sha256::digest(normalized.as_bytes());
    let mut output = String::with_capacity(64);
    for byte in digest {
        use std::fmt::Write as _;
        let _ = write!(&mut output, "{byte:02x}");
    }
    output
}

fn is_site_key(key: &str) -> bool {
    key.len() == 64
        && key
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

fn is_reparse_or_symlink(metadata: &fs::Metadata) -> bool {
    if metadata.file_type().is_symlink() {
        return true;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
        metadata.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Default MultiCrawler local data directory: `%LOCALAPPDATA%\MultiCrawler`.
#[must_use]
pub fn default_local_data_root() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("MultiCrawler")
}

fn missing_secret_error() -> CmdError {
    CmdError {
        code: MISSING_SECRET_CODE.to_owned(),
        message: "stored Cookie header is unreadable; replace or clear it".to_owned(),
        field: Some("cookie_header".to_owned()),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), CmdError> {
    let parent = path
        .parent()
        .ok_or_else(|| CmdError::new("storage_error", "secret path has no parent directory"))?;
    let temp = parent.join(format!(".tmp-{}", Uuid::now_v7()));
    let write_result = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(error) = write_result {
        let _ = fs::remove_file(&temp);
        return Err(CmdError::storage(Some(&temp), error.to_string()));
    }
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(CmdError::storage(Some(path), error.to_string()));
    }
    Ok(())
}

fn remove_reparse_entry(path: &Path) -> Result<(), CmdError> {
    if fs::remove_dir(path).is_ok() {
        return Ok(());
    }
    fs::remove_file(path).map_err(|error| CmdError::storage(Some(path), error.to_string()))
}

#[cfg(windows)]
mod dpapi {
    //! Narrow FFI bridge to Windows DPAPI in CurrentUser scope.
    //!
    //! The crate uses `#![deny(unsafe_code)]`; only the two DPAPI calls below
    //! are allowed to use `unsafe`, and `LOCAL_MACHINE` is never requested.

    #![allow(unsafe_code)]

    use std::ptr;

    use windows_sys::Win32::Foundation::LocalFree;
    use windows_sys::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CRYPTPROTECT_UI_FORBIDDEN, CryptProtectData, CryptUnprotectData,
    };

    pub(super) fn protect(plaintext: &[u8]) -> Result<Vec<u8>, String> {
        let length =
            u32::try_from(plaintext.len()).map_err(|_| "Cookie header is too long".to_owned())?;
        let input = CRYPT_INTEGER_BLOB {
            cbData: length,
            pbData: plaintext.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // SAFETY: `input` points to a valid slice for the duration of the call;
        // `output` is a valid out-pointer. No `CRYPTPROTECT_LOCAL_MACHINE` flag
        // is set, so DPAPI uses the current user's scope. `output.pbData` is
        // allocated by the OS and freed with `LocalFree` before returning.
        let succeeded = unsafe {
            CryptProtectData(
                &input,
                ptr::null(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if succeeded == 0 {
            return Err(format!(
                "Windows DPAPI protection failed ({})",
                std::io::Error::last_os_error()
            ));
        }
        let bytes = copy_and_free(output);
        Ok(bytes)
    }

    pub(super) fn unprotect(encrypted: &[u8]) -> Result<Vec<u8>, String> {
        let length =
            u32::try_from(encrypted.len()).map_err(|_| "stored blob is too long".to_owned())?;
        let input = CRYPT_INTEGER_BLOB {
            cbData: length,
            pbData: encrypted.as_ptr().cast_mut(),
        };
        let mut output = CRYPT_INTEGER_BLOB {
            cbData: 0,
            pbData: ptr::null_mut(),
        };
        // SAFETY: same contract as `protect`; the description out-pointer is
        // NULL because no description is requested.
        let succeeded = unsafe {
            CryptUnprotectData(
                &input,
                ptr::null_mut(),
                ptr::null(),
                ptr::null(),
                ptr::null(),
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut output,
            )
        };
        if succeeded == 0 {
            return Err(format!(
                "Windows DPAPI decryption failed ({})",
                std::io::Error::last_os_error()
            ));
        }
        let bytes = copy_and_free(output);
        Ok(bytes)
    }

    fn copy_and_free(output: CRYPT_INTEGER_BLOB) -> Vec<u8> {
        let mut bytes = Vec::new();
        if !output.pbData.is_null() {
            // SAFETY: DPAPI reports `cbData` initialized bytes at `pbData`.
            unsafe {
                bytes.extend_from_slice(std::slice::from_raw_parts(
                    output.pbData,
                    output.cbData as usize,
                ));
                ptr::write_bytes(output.pbData, 0, output.cbData as usize);
                LocalFree(output.pbData.cast());
            }
        }
        bytes
    }
}

#[cfg(not(windows))]
mod dpapi {
    pub(super) fn protect(_plaintext: &[u8]) -> Result<Vec<u8>, String> {
        Err("Windows DPAPI is unavailable on this platform".to_owned())
    }

    pub(super) fn unprotect(_encrypted: &[u8]) -> Result<Vec<u8>, String> {
        Err("Windows DPAPI is unavailable on this platform".to_owned())
    }
}
