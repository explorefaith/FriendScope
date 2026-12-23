use friendscope_core::{
    ActivityCategory, ActivityEntry, ActivityStatus, AppError, AppResult, DataFormat, Dataset,
    Delimiter, Profile, Settings, SyncHistoryEntry, SyncStatus, TaskKind, TaskRecord, TaskStatus,
    ThemeMode,
};
use friendscope_tasks::TaskRepository;
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::Mutex;

pub struct Storage {
    connection: Mutex<Connection>,
}

fn storage_error(error: rusqlite::Error) -> AppError {
    AppError::storage(format!("Local database error: {error}"))
}

impl Storage {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|error| {
                AppError::storage(format!("Could not prepare local storage: {error}"))
            })?;
        }
        let connection = Connection::open(path).map_err(storage_error)?;
        let storage = Self {
            connection: Mutex::new(connection),
        };
        storage.initialize()?;
        Ok(storage)
    }

    pub fn open_in_memory() -> AppResult<Self> {
        let connection = Connection::open_in_memory().map_err(storage_error)?;
        let storage = Self {
            connection: Mutex::new(connection),
        };
        storage.initialize()?;
        Ok(storage)
    }

    fn initialize(&self) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute_batch(
                "PRAGMA foreign_keys = ON;
                 PRAGMA busy_timeout = 4000;
                 CREATE TABLE IF NOT EXISTS settings (
                     key TEXT PRIMARY KEY,
                     value TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS datasets (
                     id TEXT PRIMARY KEY,
                     name TEXT NOT NULL,
                     format TEXT NOT NULL,
                     delimiter TEXT NOT NULL,
                     size_bytes INTEGER NOT NULL,
                     record_count INTEGER NOT NULL,
                     has_names INTEGER NOT NULL,
                     created_at INTEGER NOT NULL,
                     source TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS profile (
                     id INTEGER PRIMARY KEY CHECK(id = 1),
                     app_scoped_id TEXT NOT NULL DEFAULT '',
                     name TEXT NOT NULL DEFAULT '',
                     picture_path TEXT,
                     connected INTEGER NOT NULL DEFAULT 0,
                     last_sync_at INTEGER,
                     token_expires_at INTEGER
                 );
                 CREATE TABLE IF NOT EXISTS sync_history (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     at INTEGER NOT NULL,
                     status TEXT NOT NULL,
                     message TEXT NOT NULL
                 );
                 CREATE TABLE IF NOT EXISTS tasks (
                     id TEXT PRIMARY KEY,
                     kind TEXT NOT NULL,
                     title TEXT NOT NULL,
                     status TEXT NOT NULL,
                     total INTEGER NOT NULL,
                     processed INTEGER NOT NULL,
                     success INTEGER NOT NULL,
                     skipped INTEGER NOT NULL,
                     errors INTEGER NOT NULL,
                     message TEXT NOT NULL,
                     error TEXT,
                     summary TEXT NOT NULL,
                     input_summary TEXT NOT NULL,
                     output_summary TEXT NOT NULL,
                     created_at INTEGER NOT NULL,
                     started_at INTEGER,
                     finished_at INTEGER,
                     cancel_requested INTEGER NOT NULL DEFAULT 0
                 );
                 CREATE TABLE IF NOT EXISTS activity (
                     id INTEGER PRIMARY KEY AUTOINCREMENT,
                     at INTEGER NOT NULL,
                     category TEXT NOT NULL,
                     title TEXT NOT NULL,
                     detail TEXT NOT NULL,
                     status TEXT NOT NULL,
                     task_id TEXT
                 );",
            )
            .map_err(storage_error)?;
        let _ = connection.pragma_update(None, "journal_mode", "WAL");
        Ok(())
    }

    pub fn load_settings(&self) -> AppResult<Settings> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare("SELECT key, value FROM settings")
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })
            .map_err(storage_error)?;
        let mut values = HashMap::new();
        for row in rows {
            let (key, value) = row.map_err(storage_error)?;
            values.insert(key, value);
        }
        let mut settings = Settings::default();
        if let Some(value) = values.get("onboarding_done") {
            settings.onboarding_done = value == "true";
        }
        if let Some(value) = values.get("theme") {
            settings.theme = ThemeMode::parse(value);
        }
        if let Some(value) = values.get("reduce_motion") {
            settings.reduce_motion = value == "true";
        }
        if let Some(value) = values.get("default_format") {
            if let Some(format) = DataFormat::parse(value) {
                settings.default_format = format;
            }
        }
        if let Some(value) = values.get("default_delimiter") {
            if let Some(delimiter) = Delimiter::parse(value) {
                settings.default_delimiter = delimiter;
            }
        }
        if let Some(value) = values.get("trim_by_default") {
            settings.trim_by_default = value == "true";
        }
        if let Some(value) = values.get("remove_empty_by_default") {
            settings.remove_empty_by_default = value == "true";
        }
        if let Some(value) = values.get("show_ids_in_previews") {
            settings.show_ids_in_previews = value == "true";
        }
        if let Some(value) = values.get("profile_show_id_on_home") {
            settings.profile_show_id_on_home = value == "true";
        }
        if let Some(value) = values.get("profile_show_sync_on_home") {
            settings.profile_show_sync_on_home = value == "true";
        }
        if let Some(value) = values.get("worker_limit") {
            if let Ok(limit) = value.parse::<u8>() {
                settings.worker_limit = limit.clamp(1, 4);
            }
        }
        Ok(settings)
    }

    pub fn save_settings(&self, settings: &Settings) -> AppResult<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction().map_err(storage_error)?;
        let pairs: Vec<(&str, String)> = vec![
            ("onboarding_done", settings.onboarding_done.to_string()),
            ("theme", settings.theme.as_str().to_string()),
            ("reduce_motion", settings.reduce_motion.to_string()),
            (
                "default_format",
                settings.default_format.as_str().to_string(),
            ),
            (
                "default_delimiter",
                settings.default_delimiter.as_str().to_string(),
            ),
            ("trim_by_default", settings.trim_by_default.to_string()),
            (
                "remove_empty_by_default",
                settings.remove_empty_by_default.to_string(),
            ),
            (
                "show_ids_in_previews",
                settings.show_ids_in_previews.to_string(),
            ),
            (
                "profile_show_id_on_home",
                settings.profile_show_id_on_home.to_string(),
            ),
            (
                "profile_show_sync_on_home",
                settings.profile_show_sync_on_home.to_string(),
            ),
            ("worker_limit", settings.worker_limit.to_string()),
        ];
        for (key, value) in pairs {
            transaction
                .execute(
                    "INSERT INTO settings(key, value) VALUES(?1, ?2)
                     ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                    params![key, value],
                )
                .map_err(storage_error)?;
        }
        transaction.commit().map_err(storage_error)?;
        Ok(())
    }

    pub fn list_datasets(&self) -> AppResult<Vec<Dataset>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare(
                "SELECT id, name, format, delimiter, size_bytes, record_count, has_names, created_at, source
                 FROM datasets ORDER BY created_at DESC, id DESC",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map([], |row| {
                let format_text: String = row.get(2)?;
                let delimiter_text: String = row.get(3)?;
                let has_names: i64 = row.get(6)?;
                Ok(Dataset {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    format: DataFormat::parse(&format_text).unwrap_or(DataFormat::Txt),
                    delimiter: Delimiter::parse(&delimiter_text).unwrap_or(Delimiter::Comma),
                    size_bytes: row.get::<_, i64>(4)?.max(0) as u64,
                    record_count: row.get::<_, i64>(5)?.max(0) as u64,
                    has_names: has_names != 0,
                    created_at: row.get(7)?,
                    source: row.get(8)?,
                })
            })
            .map_err(storage_error)?;
        let mut datasets = Vec::new();
        for row in rows {
            datasets.push(row.map_err(storage_error)?);
        }
        Ok(datasets)
    }

    pub fn get_dataset(&self, id: &str) -> AppResult<Option<Dataset>> {
        Ok(self
            .list_datasets()?
            .into_iter()
            .find(|dataset| dataset.id == id))
    }

    pub fn insert_dataset(&self, dataset: &Dataset) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "INSERT INTO datasets(id, name, format, delimiter, size_bytes, record_count, has_names, created_at, source)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
                params![
                    dataset.id,
                    dataset.name,
                    dataset.format.as_str(),
                    dataset.delimiter.as_str(),
                    dataset.size_bytes as i64,
                    dataset.record_count as i64,
                    if dataset.has_names { 1 } else { 0 },
                    dataset.created_at,
                    dataset.source
                ],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn rename_dataset(&self, id: &str, name: &str) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE datasets SET name = ?2 WHERE id = ?1",
                params![id, name],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn update_dataset_after_clean(
        &self,
        id: &str,
        record_count: u64,
        size_bytes: u64,
    ) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE datasets SET record_count = ?2, size_bytes = ?3 WHERE id = ?1",
                params![id, record_count as i64, size_bytes as i64],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn delete_dataset(&self, id: &str) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute("DELETE FROM datasets WHERE id = ?1", params![id])
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn load_profile(&self) -> AppResult<Profile> {
        let connection = self.connection.lock().unwrap();
        let profile = connection
            .query_row(
                "SELECT app_scoped_id, name, picture_path, connected, last_sync_at, token_expires_at
                 FROM profile WHERE id = 1",
                [],
                |row| {
                    Ok(Profile {
                        app_scoped_id: row.get(0)?,
                        name: row.get(1)?,
                        picture_path: row.get(2)?,
                        connected: row.get::<_, i64>(3)? != 0,
                        last_sync_at: row.get(4)?,
                        token_expires_at: row.get(5)?,
                    })
                },
            )
            .optional()
            .map_err(storage_error)?;
        Ok(profile.unwrap_or_default())
    }

    pub fn save_profile(&self, profile: &Profile) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "INSERT INTO profile(id, app_scoped_id, name, picture_path, connected, last_sync_at, token_expires_at)
                 VALUES(1, ?1, ?2, ?3, ?4, ?5, ?6)
                 ON CONFLICT(id) DO UPDATE SET
                     app_scoped_id = excluded.app_scoped_id,
                     name = excluded.name,
                     picture_path = excluded.picture_path,
                     connected = excluded.connected,
                     last_sync_at = excluded.last_sync_at,
                     token_expires_at = excluded.token_expires_at",
                params![
                    profile.app_scoped_id,
                    profile.name,
                    profile.picture_path,
                    if profile.connected { 1 } else { 0 },
                    profile.last_sync_at,
                    profile.token_expires_at
                ],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn clear_profile_cache(&self) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "UPDATE profile SET app_scoped_id = '', name = '', picture_path = NULL, last_sync_at = NULL WHERE id = 1",
                [],
            )
            .map_err(storage_error)?;
        connection
            .execute("DELETE FROM sync_history", [])
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn add_sync_history(&self, at: i64, status: SyncStatus, message: &str) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "INSERT INTO sync_history(at, status, message) VALUES(?1, ?2, ?3)",
                params![at, status.as_str(), message],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn list_sync_history(&self, limit: usize) -> AppResult<Vec<SyncHistoryEntry>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare(
                "SELECT id, at, status, message FROM sync_history ORDER BY at DESC, id DESC LIMIT ?1",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![limit as i64], |row| {
                let status_text: String = row.get(2)?;
                Ok(SyncHistoryEntry {
                    id: row.get(0)?,
                    at: row.get(1)?,
                    status: SyncStatus::parse(&status_text),
                    message: row.get(3)?,
                })
            })
            .map_err(storage_error)?;
        let mut entries = Vec::new();
        for row in rows {
            entries.push(row.map_err(storage_error)?);
        }
        Ok(entries)
    }

    pub fn clear_sync_history(&self) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute("DELETE FROM sync_history", [])
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn save_task(&self, task: &TaskRecord) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "INSERT INTO tasks(id, kind, title, status, total, processed, success, skipped, errors, message, error, summary, input_summary, output_summary, created_at, started_at, finished_at, cancel_requested)
                 VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                 ON CONFLICT(id) DO UPDATE SET
                     kind = excluded.kind,
                     title = excluded.title,
                     status = excluded.status,
                     total = excluded.total,
                     processed = excluded.processed,
                     success = excluded.success,
                     skipped = excluded.skipped,
                     errors = excluded.errors,
                     message = excluded.message,
                     error = excluded.error,
                     summary = excluded.summary,
                     input_summary = excluded.input_summary,
                     output_summary = excluded.output_summary,
                     created_at = excluded.created_at,
                     started_at = excluded.started_at,
                     finished_at = excluded.finished_at,
                     cancel_requested = excluded.cancel_requested",
                params![
                    task.id,
                    task.kind.as_str(),
                    task.title,
                    task.status.as_str(),
                    task.total as i64,
                    task.processed as i64,
                    task.success as i64,
                    task.skipped as i64,
                    task.errors as i64,
                    task.message,
                    task.error,
                    task.summary,
                    task.input_summary,
                    task.output_summary,
                    task.created_at,
                    task.started_at,
                    task.finished_at,
                    if task.cancel_requested { 1 } else { 0 }
                ],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn load_tasks(&self, limit: usize) -> AppResult<Vec<TaskRecord>> {
        let connection = self.connection.lock().unwrap();
        let mut statement = connection
            .prepare(
                "SELECT id, kind, title, status, total, processed, success, skipped, errors, message, error, summary, input_summary, output_summary, created_at, started_at, finished_at, cancel_requested
                 FROM tasks ORDER BY created_at DESC, id DESC LIMIT ?1",
            )
            .map_err(storage_error)?;
        let rows = statement
            .query_map(params![limit as i64], |row| {
                let kind_text: String = row.get(1)?;
                let status_text: String = row.get(3)?;
                let total: i64 = row.get(4)?;
                let processed: i64 = row.get(5)?;
                Ok(TaskRecord {
                    id: row.get(0)?,
                    kind: TaskKind::parse(&kind_text),
                    title: row.get(2)?,
                    status: TaskStatus::parse(&status_text),
                    total: total.max(0) as u64,
                    processed: processed.max(0) as u64,
                    success: row.get::<_, i64>(6)?.max(0) as u64,
                    skipped: row.get::<_, i64>(7)?.max(0) as u64,
                    errors: row.get::<_, i64>(8)?.max(0) as u64,
                    percent: friendscope_core::format::percent(
                        processed.max(0) as u64,
                        total.max(0) as u64,
                    ),
                    message: row.get(9)?,
                    error: row.get(10)?,
                    summary: row.get(11)?,
                    input_summary: row.get(12)?,
                    output_summary: row.get(13)?,
                    created_at: row.get(14)?,
                    started_at: row.get(15)?,
                    finished_at: row.get(16)?,
                    cancel_requested: row.get::<_, i64>(17)? != 0,
                })
            })
            .map_err(storage_error)?;
        let mut tasks = Vec::new();
        for row in rows {
            tasks.push(row.map_err(storage_error)?);
        }
        Ok(tasks)
    }

    pub fn record_activity(
        &self,
        at: i64,
        category: ActivityCategory,
        title: &str,
        detail: &str,
        status: ActivityStatus,
        task_id: Option<&str>,
    ) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute(
                "INSERT INTO activity(at, category, title, detail, status, task_id) VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    at,
                    category.as_str(),
                    title,
                    detail,
                    status.as_str(),
                    task_id
                ],
            )
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn list_activity(
        &self,
        category: Option<ActivityCategory>,
        limit: usize,
    ) -> AppResult<Vec<ActivityEntry>> {
        let connection = self.connection.lock().unwrap();
        let mut entries = Vec::new();
        match category {
            Some(category) => {
                let mut statement = connection
                    .prepare(
                        "SELECT id, at, category, title, detail, status, task_id FROM activity
                         WHERE category = ?1 ORDER BY at DESC, id DESC LIMIT ?2",
                    )
                    .map_err(storage_error)?;
                let rows = statement
                    .query_map(params![category.as_str(), limit as i64], map_activity_row)
                    .map_err(storage_error)?;
                for row in rows {
                    entries.push(row.map_err(storage_error)?);
                }
            }
            None => {
                let mut statement = connection
                    .prepare(
                        "SELECT id, at, category, title, detail, status, task_id FROM activity
                         ORDER BY at DESC, id DESC LIMIT ?1",
                    )
                    .map_err(storage_error)?;
                let rows = statement
                    .query_map(params![limit as i64], map_activity_row)
                    .map_err(storage_error)?;
                for row in rows {
                    entries.push(row.map_err(storage_error)?);
                }
            }
        }
        Ok(entries)
    }

    pub fn clear_activity(&self) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute("DELETE FROM activity", [])
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn clear_tasks(&self) -> AppResult<()> {
        let connection = self.connection.lock().unwrap();
        connection
            .execute("DELETE FROM tasks", [])
            .map_err(storage_error)?;
        Ok(())
    }

    pub fn reset_all(&self) -> AppResult<()> {
        let mut connection = self.connection.lock().unwrap();
        let transaction = connection.transaction().map_err(storage_error)?;
        for table in [
            "settings",
            "datasets",
            "profile",
            "sync_history",
            "tasks",
            "activity",
        ] {
            transaction
                .execute(&format!("DELETE FROM {table}"), [])
                .map_err(storage_error)?;
        }
        transaction.commit().map_err(storage_error)?;
        Ok(())
    }
}

fn map_activity_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<ActivityEntry> {
    let category_text: String = row.get(2)?;
    let status_text: String = row.get(5)?;
    Ok(ActivityEntry {
        id: row.get(0)?,
        at: row.get(1)?,
        category: ActivityCategory::parse(&category_text),
        title: row.get(3)?,
        detail: row.get(4)?,
        status: ActivityStatus::parse(&status_text),
        task_id: row.get(6)?,
    })
}

impl TaskRepository for Storage {
    fn upsert_task(&self, task: &TaskRecord) {
        let _ = self.save_task(task);
    }

    fn add_activity(
        &self,
        category: ActivityCategory,
        title: &str,
        detail: &str,
        status: ActivityStatus,
        task_id: Option<&str>,
    ) {
        let _ = self.record_activity(
            friendscope_core::format::now_ms(),
            category,
            title,
            detail,
            status,
            task_id,
        );
    }
}
