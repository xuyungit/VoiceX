//! Query shape and parameters are shared by page and count readers.
use super::{
    HISTORY_ERROR_NONE, HISTORY_MODE_TRANSLATE_PREFIX, HISTORY_MODE_TRANSLATE_READ,
    HISTORY_RECORD_SELECT_COLUMNS, HistoryRecord, StorageError, map_history_record_row,
};
use rusqlite::Connection;
use serde::Deserialize;

/// Presets for the history browser; failures remain independently discoverable.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HistoryRecordType {
    #[default]
    All,
    Dictation,
    Translation,
    TranslateRead,
    Failed,
}

/// Keep the first occurrence for both SQL matching and preview highlighting.
pub fn history_keywords(query: &str) -> Vec<String> {
    let mut seen = std::collections::HashSet::new();
    query
        .split_whitespace()
        .map(str::to_ascii_lowercase)
        .filter(|word| seen.insert(word.clone()))
        .collect()
}

/// The `WHERE` clause shared by a search's pages and its count, with the
/// values it binds; its placeholders are numbered from `first_param`.
fn history_filter(
    query: &str,
    record_type: HistoryRecordType,
    target_app_key: Option<&str>,
    first_param: usize,
) -> Result<(String, Vec<rusqlite::types::Value>), StorageError> {
    let mut values: Vec<rusqlite::types::Value> = Vec::new();
    let mut bind = |value: rusqlite::types::Value| {
        values.push(value);
        format!("?{}", first_param + values.len() - 1)
    };
    let ok = format!("h.error_code = {HISTORY_ERROR_NONE}");
    let mut sql = match record_type {
        HistoryRecordType::All => "1 = 1".to_string(),
        HistoryRecordType::Dictation => {
            let translated = bind(format!("{HISTORY_MODE_TRANSLATE_PREFIX}*").into());
            let read = bind(HISTORY_MODE_TRANSLATE_READ.to_string().into());
            format!("{ok} AND h.mode NOT GLOB {translated} AND h.mode != {read}")
        }
        HistoryRecordType::Translation => {
            let translated = bind(format!("{HISTORY_MODE_TRANSLATE_PREFIX}*").into());
            format!("{ok} AND h.mode GLOB {translated}")
        }
        HistoryRecordType::TranslateRead => {
            let read = bind(HISTORY_MODE_TRANSLATE_READ.to_string().into());
            format!("{ok} AND h.mode = {read}")
        }
        HistoryRecordType::Failed => format!("h.error_code != {HISTORY_ERROR_NONE}"),
    };
    if let Some(app_key) = target_app_key.map(str::trim).filter(|s| !s.is_empty()) {
        let p = bind(app_key.to_ascii_lowercase().into());
        sql.push_str(&format!(" AND h.target_app_key = {p}"));
    }
    // SQLite lower() folds ASCII like the preview. instr() treats every byte
    // literally and has no LIKE pattern length limit.
    let matches = |term: &str| {
        format!(
            "(instr(lower(h.edited_text), {term}) OR instr(lower(h.text), {term}) OR instr(lower(h.original_text), {term}))"
        )
    };
    let words = history_keywords(query);
    match words.as_slice() {
        [] => {}
        [word] => sql.push_str(&format!(" AND {}", matches(&bind(word.clone().into())))),
        _ => {
            // Materialize once per statement. Reject a row on the first missing
            // term, keeping SQL depth constant even for a pasted document.
            let json = serde_json::to_string(&words)
                .map_err(|e| StorageError::SerializeFailed(e.to_string()))?;
            let p = bind(json.into());
            sql.push_str(&format!(
                " AND NOT EXISTS (
                    WITH terms AS MATERIALIZED (SELECT value FROM json_each({p}))
                    SELECT 1 FROM terms WHERE {} IS NOT TRUE
                )",
                matches("terms.value")
            ));
        }
    }
    Ok((sql, values))
}

pub fn search_history_in(
    conn: &Connection,
    limit: u32,
    offset: u32,
    query: &str,
    record_type: HistoryRecordType,
    target_app_key: Option<&str>,
) -> Result<Vec<HistoryRecord>, StorageError> {
    let (filter, filter_values) = history_filter(query, record_type, target_app_key, 3)?;
    // The ID makes pagination deterministic even for equal timestamps.
    let sql = format!(
        "SELECT {HISTORY_RECORD_SELECT_COLUMNS}
         FROM history_record h
         LEFT JOIN device_registry d ON d.device_id = h.source_device_id
         WHERE {filter}
         ORDER BY h.timestamp DESC, h.id DESC LIMIT ?1 OFFSET ?2"
    );
    let mut values: Vec<rusqlite::types::Value> = vec![limit.into(), offset.into()];
    values.extend(filter_values);
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(values), map_history_record_row)?;
    rows.collect::<Result<Vec<_>, _>>()
        .map_err(StorageError::from)
}

pub(crate) fn count_history_in(
    conn: &Connection,
    query: &str,
    record_type: HistoryRecordType,
    target_app_key: Option<&str>,
) -> Result<u32, StorageError> {
    let (filter, values) = history_filter(query, record_type, target_app_key, 1)?;
    conn.query_row(
        &format!("SELECT COUNT(*) FROM history_record h WHERE {filter}"),
        rusqlite::params_from_iter(values),
        |row| row.get(0),
    )
    .map_err(StorageError::from)
}
