use std::collections::{HashMap, HashSet};

use multicrawler_crawler::{Pattern, PatternSet};
use rusqlite::{Connection, OptionalExtension, Row, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::sites::SiteConfig;
use crate::db::storage_error;
use crate::error::{CmdError, validation_from_crawl};

/// Pattern-set payload accepted by `save_pattern_set`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PatternSetInput {
    #[serde(default)]
    pub pattern_set_id: Option<String>,
    pub name: String,
    pub patterns: Vec<Pattern>,
}

pub(crate) fn pattern_set_not_found(pattern_set_id: &str) -> CmdError {
    CmdError::not_found(
        Some("pattern_set_id"),
        format!("Pattern set not found: {pattern_set_id}"),
    )
}

const PATTERN_SET_COLUMNS: &str = "pattern_set_id, name, patterns_json, created_at, updated_at";

fn pattern_set_from_row(row: &Row<'_>) -> rusqlite::Result<PatternSet> {
    let pattern_set_id: String = row.get(0)?;
    let name: String = row.get(1)?;
    let patterns_json: String = row.get(2)?;
    let created_at: String = row.get(3)?;
    let updated_at: String = row.get(4)?;
    let patterns: Vec<Pattern> = serde_json::from_str(&patterns_json).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(2, rusqlite::types::Type::Text, Box::new(error))
    })?;
    Ok(PatternSet {
        pattern_set_id,
        name,
        patterns,
        created_at,
        updated_at,
    })
}

pub(crate) fn list_pattern_sets(conn: &Connection) -> Result<Vec<PatternSet>, CmdError> {
    let mut statement = conn
        .prepare(&format!(
            "SELECT {PATTERN_SET_COLUMNS} FROM pattern_sets
             ORDER BY created_at ASC, pattern_set_id ASC"
        ))
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], pattern_set_from_row)
        .map_err(storage_error)?;
    let mut sets = Vec::new();
    for row in rows {
        sets.push(row.map_err(storage_error)?);
    }
    Ok(sets)
}

pub(crate) fn get_pattern_set(
    conn: &Connection,
    pattern_set_id: &str,
) -> Result<Option<PatternSet>, CmdError> {
    conn.query_row(
        &format!("SELECT {PATTERN_SET_COLUMNS} FROM pattern_sets WHERE pattern_set_id = ?1"),
        params![pattern_set_id],
        pattern_set_from_row,
    )
    .optional()
    .map_err(storage_error)
}

pub(crate) fn save_pattern_set(
    conn: &Connection,
    input: &PatternSetInput,
    now: &str,
) -> Result<PatternSet, CmdError> {
    let existing_id = input
        .pattern_set_id
        .as_deref()
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned);
    if input
        .pattern_set_id
        .as_deref()
        .is_some_and(|value| value.trim().is_empty())
    {
        return Err(CmdError::validation(
            "pattern_set_id",
            "pattern_set_id must not be empty",
        ));
    }

    let name = input.name.trim().to_owned();
    let candidate = PatternSet {
        pattern_set_id: existing_id.clone().unwrap_or_default(),
        name: name.clone(),
        patterns: input.patterns.clone(),
        created_at: now.to_owned(),
        updated_at: now.to_owned(),
    };
    // Reuse the crawler's pattern validation so stored rules and run-start
    // validation accept exactly the same patterns and field names.
    candidate.validate().map_err(validation_from_crawl)?;
    let patterns_json = serde_json::to_string(&candidate.patterns)
        .map_err(|error| storage_error(format!("failed to serialize patterns: {error}")))?;

    let (pattern_set_id, created_at) = match existing_id {
        Some(pattern_set_id) => {
            let created_at: Option<String> = conn
                .query_row(
                    "SELECT created_at FROM pattern_sets WHERE pattern_set_id = ?1",
                    params![pattern_set_id],
                    |row| row.get(0),
                )
                .optional()
                .map_err(storage_error)?;
            let Some(created_at) = created_at else {
                return Err(pattern_set_not_found(&pattern_set_id));
            };
            conn.execute(
                "UPDATE pattern_sets
                 SET name = ?2, patterns_json = ?3, updated_at = ?4
                 WHERE pattern_set_id = ?1",
                params![pattern_set_id, name, patterns_json, now],
            )
            .map_err(storage_error)?;
            (pattern_set_id, created_at)
        }
        None => {
            let pattern_set_id = Uuid::now_v7().to_string();
            conn.execute(
                "INSERT INTO pattern_sets
                     (pattern_set_id, name, patterns_json, created_at, updated_at)
                 VALUES (?1, ?2, ?3, ?4, ?5)",
                params![pattern_set_id, name, patterns_json, now, now],
            )
            .map_err(storage_error)?;
            (pattern_set_id, now.to_owned())
        }
    };

    Ok(PatternSet {
        pattern_set_id,
        name,
        patterns: candidate.patterns,
        created_at,
        updated_at: now.to_owned(),
    })
}

pub(crate) fn delete_pattern_set(conn: &Connection, pattern_set_id: &str) -> Result<(), CmdError> {
    let pattern_set_id = pattern_set_id.trim();
    if pattern_set_id.is_empty() {
        return Err(CmdError::validation(
            "pattern_set_id",
            "pattern_set_id is required",
        ));
    }
    if get_pattern_set(conn, pattern_set_id)?.is_none() {
        return Err(pattern_set_not_found(pattern_set_id));
    }

    let mut statement = conn
        .prepare("SELECT site_id, config_json FROM saved_sites ORDER BY site_id ASC")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .map_err(storage_error)?;
    for row in rows {
        let (site_id, config_json) = row.map_err(storage_error)?;
        let config: SiteConfig = serde_json::from_str(&config_json).map_err(|error| {
            storage_error(format!(
                "failed to read saved site configuration for site {site_id} while deleting pattern set: {error}"
            ))
        })?;
        if config
            .pattern_set_ids
            .iter()
            .any(|reference| reference.trim() == pattern_set_id)
        {
            return Err(CmdError {
                code: "pattern_set_in_use".to_owned(),
                message: "Pattern set cannot be deleted while a saved site references it"
                    .to_owned(),
                field: Some("pattern_set_id".to_owned()),
            });
        }
    }

    conn.execute(
        "DELETE FROM pattern_sets WHERE pattern_set_id = ?1",
        params![pattern_set_id],
    )
    .map_err(storage_error)?;
    Ok(())
}

/// Validate that saved-site pattern-set references are unique, non-empty, and exist.
///
/// Called by `save_site` inside the app-DB actor before any site row is written.
pub(crate) fn validate_site_references(
    conn: &Connection,
    pattern_set_ids: &[String],
) -> Result<(), CmdError> {
    if pattern_set_ids.is_empty() {
        return Ok(());
    }

    let mut seen = HashSet::with_capacity(pattern_set_ids.len());
    for raw_id in pattern_set_ids {
        let reference = raw_id.trim();
        if reference.is_empty() {
            return Err(CmdError::validation(
                "pattern_set_ids",
                "pattern_set_ids must not contain an empty pattern set id",
            ));
        }
        if !seen.insert(reference) {
            return Err(CmdError::validation(
                "pattern_set_ids",
                format!("Duplicate pattern set id: {reference}"),
            ));
        }
    }

    let mut statement = conn
        .prepare("SELECT pattern_set_id FROM pattern_sets")
        .map_err(storage_error)?;
    let rows = statement
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(storage_error)?;
    let mut available = HashSet::with_capacity(pattern_set_ids.len());
    for row in rows {
        available.insert(row.map_err(storage_error)?);
    }
    for raw_id in pattern_set_ids {
        let reference = raw_id.trim();
        if !available.contains(reference) {
            return Err(CmdError::validation(
                "pattern_set_ids",
                format!("Unknown pattern set id: {reference}"),
            ));
        }
    }
    Ok(())
}

/// Load and validate referenced pattern sets in the exact reference order.
pub(crate) fn resolve_for_site(
    conn: &Connection,
    pattern_set_ids: &[String],
) -> Result<Vec<PatternSet>, CmdError> {
    if pattern_set_ids.is_empty() {
        return Ok(Vec::new());
    }
    let available: HashMap<String, PatternSet> = list_pattern_sets(conn)?
        .into_iter()
        .map(|set| (set.pattern_set_id.clone(), set))
        .collect();
    let mut resolved = Vec::with_capacity(pattern_set_ids.len());
    let mut seen = HashSet::with_capacity(pattern_set_ids.len());
    for (index, raw_id) in pattern_set_ids.iter().enumerate() {
        let reference = raw_id.trim();
        if !seen.insert(reference) {
            return Err(CmdError::validation(
                "pattern_set_ids",
                format!("Duplicate pattern set id: {reference}"),
            ));
        }
        let Some(pattern_set) = available.get(reference) else {
            return Err(CmdError::not_found(
                Some("pattern_set_ids"),
                format!("Pattern set not found: {raw_id}"),
            ));
        };
        pattern_set.validate().map_err(|error| {
            let mut mapped = validation_from_crawl(error);
            if let Some(field) = mapped.field.take() {
                mapped.field = Some(format!("pattern_sets[{index}].{field}"));
            }
            mapped
        })?;
        resolved.push(pattern_set.clone());
    }
    Ok(resolved)
}
