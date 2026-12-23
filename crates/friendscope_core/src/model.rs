use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum DataFormat {
    Txt,
    Csv,
    Json,
}

impl DataFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }

    pub fn mime(self) -> &'static str {
        match self {
            Self::Txt => "text/plain",
            Self::Csv => "text/csv",
            Self::Json => "application/json",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Txt => "TXT",
            Self::Csv => "CSV",
            Self::Json => "JSON",
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Txt => 0,
            Self::Csv => 1,
            Self::Json => 2,
        }
    }

    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::Txt),
            1 => Some(Self::Csv),
            2 => Some(Self::Json),
            _ => None,
        }
    }

    pub fn from_extension(name: &str) -> Option<Self> {
        let lower = name.to_ascii_lowercase();
        if lower.ends_with(".txt") {
            Some(Self::Txt)
        } else if lower.ends_with(".csv") || lower.ends_with(".tsv") {
            Some(Self::Csv)
        } else if lower.ends_with(".json") {
            Some(Self::Json)
        } else {
            None
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Txt => "txt",
            Self::Csv => "csv",
            Self::Json => "json",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "txt" => Some(Self::Txt),
            "csv" => Some(Self::Csv),
            "json" => Some(Self::Json),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Delimiter {
    Comma,
    Tab,
    Pipe,
    Semicolon,
}

impl Delimiter {
    pub const ALL: [Delimiter; 4] = [
        Delimiter::Comma,
        Delimiter::Tab,
        Delimiter::Pipe,
        Delimiter::Semicolon,
    ];

    pub fn as_char(self) -> char {
        match self {
            Self::Comma => ',',
            Self::Tab => '\t',
            Self::Pipe => '|',
            Self::Semicolon => ';',
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Comma => "Comma",
            Self::Tab => "Tab",
            Self::Pipe => "Pipe",
            Self::Semicolon => "Semicolon",
        }
    }

    pub fn symbol(self) -> &'static str {
        match self {
            Self::Comma => ",",
            Self::Tab => "Tab",
            Self::Pipe => "|",
            Self::Semicolon => ";",
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Comma => 0,
            Self::Tab => 1,
            Self::Pipe => 2,
            Self::Semicolon => 3,
        }
    }

    pub fn from_index(index: i32) -> Option<Self> {
        match index {
            0 => Some(Self::Comma),
            1 => Some(Self::Tab),
            2 => Some(Self::Pipe),
            3 => Some(Self::Semicolon),
            _ => None,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Comma => "comma",
            Self::Tab => "tab",
            Self::Pipe => "pipe",
            Self::Semicolon => "semicolon",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "comma" => Some(Self::Comma),
            "tab" => Some(Self::Tab),
            "pipe" => Some(Self::Pipe),
            "semicolon" => Some(Self::Semicolon),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Record {
    pub fields: Vec<String>,
}

impl Record {
    pub fn new(fields: Vec<String>) -> Self {
        Self { fields }
    }

    pub fn single(value: impl Into<String>) -> Self {
        Self {
            fields: vec![value.into()],
        }
    }

    pub fn id(&self) -> Option<&str> {
        self.fields
            .first()
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    pub fn name(&self) -> Option<&str> {
        self.fields
            .get(1)
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
    }

    pub fn trimmed(&self) -> Self {
        Self {
            fields: self
                .fields
                .iter()
                .map(|field| field.trim().to_string())
                .collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.fields.iter().all(|field| field.trim().is_empty())
    }

    pub fn display(&self, delimiter: char) -> String {
        self.fields.join(&delimiter.to_string())
    }

    pub fn key(&self, delimiter: char) -> String {
        self.fields.join(&delimiter.to_string())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    System,
    Light,
    Dark,
}

impl ThemeMode {
    pub fn index(self) -> i32 {
        match self {
            Self::System => 0,
            Self::Light => 1,
            Self::Dark => 2,
        }
    }

    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Light,
            2 => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Settings {
    pub onboarding_done: bool,
    pub theme: ThemeMode,
    pub reduce_motion: bool,
    pub default_format: DataFormat,
    pub default_delimiter: Delimiter,
    pub trim_by_default: bool,
    pub remove_empty_by_default: bool,
    pub show_ids_in_previews: bool,
    pub profile_show_id_on_home: bool,
    pub profile_show_sync_on_home: bool,
    pub worker_limit: u8,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            onboarding_done: false,
            theme: ThemeMode::System,
            reduce_motion: false,
            default_format: DataFormat::Txt,
            default_delimiter: Delimiter::Comma,
            trim_by_default: true,
            remove_empty_by_default: false,
            show_ids_in_previews: true,
            profile_show_id_on_home: true,
            profile_show_sync_on_home: true,
            worker_limit: 2,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub struct Profile {
    pub app_scoped_id: String,
    pub name: String,
    pub picture_path: Option<String>,
    pub connected: bool,
    pub last_sync_at: Option<i64>,
    pub token_expires_at: Option<i64>,
}

impl Profile {
    pub fn has_profile_data(&self) -> bool {
        !self.app_scoped_id.is_empty() || !self.name.is_empty()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum SyncStatus {
    Success,
    Failed,
    Disconnected,
}

impl SyncStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Failed => "failed",
            Self::Disconnected => "disconnected",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "success" => Self::Success,
            "disconnected" => Self::Disconnected,
            _ => Self::Failed,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SyncHistoryEntry {
    pub id: i64,
    pub at: i64,
    pub status: SyncStatus,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Dataset {
    pub id: String,
    pub name: String,
    pub format: DataFormat,
    pub delimiter: Delimiter,
    pub size_bytes: u64,
    pub record_count: u64,
    pub has_names: bool,
    pub created_at: i64,
    pub source: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskStatus {
    Queued,
    Running,
    Completed,
    Failed,
    Cancelled,
}

impl TaskStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Running => "running",
            Self::Completed => "completed",
            Self::Failed => "failed",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "queued" => Self::Queued,
            "running" => Self::Running,
            "completed" => Self::Completed,
            "cancelled" => Self::Cancelled,
            _ => Self::Failed,
        }
    }

    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Failed | Self::Cancelled)
    }

    pub fn is_active(self) -> bool {
        matches!(self, Self::Queued | Self::Running)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Queued => "Queued",
            Self::Running => "Running",
            Self::Completed => "Completed",
            Self::Failed => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TaskKind {
    Import,
    CreateFile,
    DuplicateClean,
    FilterExport,
    IdSeparate,
    NameSeparate,
    Divide,
    ExportDataset,
    ProfileSync,
}

impl TaskKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Import => "import",
            Self::CreateFile => "create_file",
            Self::DuplicateClean => "duplicate_clean",
            Self::FilterExport => "filter_export",
            Self::IdSeparate => "id_separate",
            Self::NameSeparate => "name_separate",
            Self::Divide => "divide",
            Self::ExportDataset => "export_dataset",
            Self::ProfileSync => "profile_sync",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "import" => Self::Import,
            "create_file" => Self::CreateFile,
            "duplicate_clean" => Self::DuplicateClean,
            "filter_export" => Self::FilterExport,
            "id_separate" => Self::IdSeparate,
            "name_separate" => Self::NameSeparate,
            "divide" => Self::Divide,
            "export_dataset" => Self::ExportDataset,
            _ => Self::ProfileSync,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Import => "File Import",
            Self::CreateFile => "File Creator",
            Self::DuplicateClean => "Duplicate Cleaner",
            Self::FilterExport => "ID & Name Filter",
            Self::IdSeparate => "ID Separator",
            Self::NameSeparate => "Name Separator",
            Self::Divide => "File Divider",
            Self::ExportDataset => "File Export",
            Self::ProfileSync => "Profile Sync",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct TaskRecord {
    pub id: String,
    pub kind: TaskKind,
    pub title: String,
    pub status: TaskStatus,
    pub total: u64,
    pub processed: u64,
    pub success: u64,
    pub skipped: u64,
    pub errors: u64,
    pub percent: u8,
    pub message: String,
    pub error: Option<String>,
    pub summary: String,
    pub input_summary: String,
    pub output_summary: String,
    pub created_at: i64,
    pub started_at: Option<i64>,
    pub finished_at: Option<i64>,
    pub cancel_requested: bool,
}

impl TaskRecord {
    pub fn elapsed_ms(&self, now_ms: i64) -> u64 {
        let start = self.started_at.unwrap_or(self.created_at);
        let end = self.finished_at.unwrap_or(now_ms);
        if end > start {
            (end - start) as u64
        } else {
            0
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityCategory {
    File,
    Sync,
    Account,
    System,
}

impl ActivityCategory {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::File => "file",
            Self::Sync => "sync",
            Self::Account => "account",
            Self::System => "system",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "file" => Self::File,
            "sync" => Self::Sync,
            "account" => Self::Account,
            _ => Self::System,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::File => "File",
            Self::Sync => "Sync",
            Self::Account => "Account",
            Self::System => "System",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum ActivityStatus {
    Success,
    Info,
    Error,
    Cancelled,
}

impl ActivityStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Success => "success",
            Self::Info => "info",
            Self::Error => "error",
            Self::Cancelled => "cancelled",
        }
    }

    pub fn parse(value: &str) -> Self {
        match value {
            "success" => Self::Success,
            "error" => Self::Error,
            "cancelled" => Self::Cancelled,
            _ => Self::Info,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Success => "Success",
            Self::Info => "Info",
            Self::Error => "Failed",
            Self::Cancelled => "Cancelled",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActivityEntry {
    pub id: i64,
    pub at: i64,
    pub category: ActivityCategory,
    pub title: String,
    pub detail: String,
    pub status: ActivityStatus,
    pub task_id: Option<String>,
}
