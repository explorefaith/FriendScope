use crate::error::AppResult;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PickStatus {
    Ok,
    Cancelled,
    Error,
}

impl PickStatus {
    pub fn from_code(code: i32) -> Self {
        match code {
            0 => Self::Ok,
            1 => Self::Cancelled,
            _ => Self::Error,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedFile {
    pub request_id: u64,
    pub status: PickStatus,
    pub fd: i32,
    pub name: String,
    pub size: i64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickedDirectory {
    pub request_id: u64,
    pub status: PickStatus,
    pub handle: String,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FacebookLoginResult {
    pub status: PickStatus,
    pub access_token: String,
    pub user_id: String,
    pub expires_at_ms: i64,
    pub message: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PlatformEvent {
    File(PickedFile),
    Directory(PickedDirectory),
    Facebook(FacebookLoginResult),
    BackRequested,
    SystemThemeChanged(bool),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChildFile {
    pub fd: i32,
    pub name: String,
}

pub trait Platform: Send + Sync {
    fn pick_file(&self, request_id: u64, mime_types: &[&str]);
    fn create_document(&self, request_id: u64, suggested_name: &str, mime: &str);
    fn pick_directory(&self, request_id: u64);
    fn list_directory(&self, handle: &str) -> Result<Vec<String>, String>;
    fn create_child(
        &self,
        handle: &str,
        name: &str,
        mime: &str,
        replace: bool,
    ) -> Result<ChildFile, String>;
    fn copy_to_clipboard(&self, text: &str) -> AppResult<()>;
    fn is_facebook_configured(&self) -> bool;
    fn start_facebook_login(&self);
    fn facebook_logout(&self);
    fn secure_put(&self, key: &str, value: &str) -> AppResult<()>;
    fn secure_get(&self, key: &str) -> AppResult<Option<String>>;
    fn secure_delete(&self, key: &str) -> AppResult<()>;
    fn is_system_dark(&self) -> bool;
    fn reduce_motion_enabled(&self) -> bool;
    fn finish_app(&self);
    fn take_events(&self) -> Vec<PlatformEvent>;
    fn app_version(&self) -> String {
        "1.1.0".to_string()
    }
}
