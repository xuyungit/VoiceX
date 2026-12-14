//! Query shape and parameters are shared by page and count readers.
use super::{
    map_history_record_row, HistoryRecord, StorageError, HISTORY_ERROR_NONE,
    HISTORY_MODE_TRANSLATE_PREFIX, HISTORY_MODE_TRANSLATE_READ, HISTORY_RECORD_SELECT_COLUMNS,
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

/// The `WHERE` clause shared by a search's pages and its count, with the
/// values it binds; its placeholders are numbered from `first_param`.
fn history_filter(
    query: &str,
    record_type: HistoryRecordType,
    target_app_key: Option<&str>,
    first_param: usize,
) -> (String, Vec<rusqlite::types::Value>) {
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
    // Spaces mean AND across keywords; a keyword may occur in any text version.
    // LIKE folds ASCII case, preserves Chinese substrings, and treats user input literally.
    for word in query.split_whitespace() {
        let escaped = word
            .replace('\\', "\\\\")
            .replace('%', "\\%")
            .replace('_', "\\_");
        let p = bind(format!("%{escaped}%").into());
        sql.push_str(&format!(
            " AND (h.edited_text LIKE {p} ESCAPE '\\' OR h.text LIKE {p} ESCAPE '\\' OR h.original_text LIKE {p} ESCAPE '\\')"
        ));
    }
    (sql, values)
}

pub(crate) fn search_history_in(
    conn: &Connection,
    limit: u32,
    offset: u32,
    query: &str,
    record_type: HistoryRecordType,
    target_app_key: Option<&str>,
) -> Result<Vec<HistoryRecord>, StorageError> {
    let (filter, filter_values) = history_filter(query, record_type, target_app_key, 3);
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
    let (filter, values) = history_filter(query, record_type, target_app_key, 1);
    conn.query_row(
        &format!("SELECT COUNT(*) FROM history_record h WHERE {filter}"),
        rusqlite::params_from_iter(values),
        |row| row.get(0),
    )
    .map_err(StorageError::from)
}
