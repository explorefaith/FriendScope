use crate::error::{AppError, AppResult};
use crate::platform::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Mutex;

pub struct MockPlatform {
    events: Mutex<Vec<PlatformEvent>>,
    secure: Mutex<HashMap<String, String>>,
    copied: Mutex<Vec<String>>,
    created_children: Mutex<Vec<(String, String)>>,
    pick_requests: Mutex<Vec<(u64, Vec<String>)>>,
    create_requests: Mutex<Vec<(u64, String, String)>>,
    directory_requests: Mutex<Vec<u64>>,
    facebook_configured: AtomicBool,
    system_dark: AtomicBool,
    reduce_motion: AtomicBool,
    finished: AtomicBool,
    facebook_logins: AtomicUsize,
    facebook_logouts: AtomicUsize,
}

impl Default for MockPlatform {
    fn default() -> Self {
        Self::new()
    }
}

impl MockPlatform {
    pub fn new() -> Self {
        Self {
            events: Mutex::new(Vec::new()),
            secure: Mutex::new(HashMap::new()),
            copied: Mutex::new(Vec::new()),
            created_children: Mutex::new(Vec::new()),
            pick_requests: Mutex::new(Vec::new()),
            create_requests: Mutex::new(Vec::new()),
            directory_requests: Mutex::new(Vec::new()),
            facebook_configured: AtomicBool::new(false),
            system_dark: AtomicBool::new(false),
            reduce_motion: AtomicBool::new(false),
            finished: AtomicBool::new(false),
            facebook_logins: AtomicUsize::new(0),
            facebook_logouts: AtomicUsize::new(0),
        }
    }

    pub fn push_event(&self, event: PlatformEvent) {
        self.events.lock().unwrap().push(event);
    }

    pub fn set_facebook_configured(&self, value: bool) {
        self.facebook_configured.store(value, Ordering::SeqCst);
    }

    pub fn set_system_dark(&self, value: bool) {
        self.system_dark.store(value, Ordering::SeqCst);
    }

    pub fn copied(&self) -> Vec<String> {
        self.copied.lock().unwrap().clone()
    }

    pub fn created_children(&self) -> Vec<(String, String)> {
        self.created_children.lock().unwrap().clone()
    }

    pub fn pick_requests(&self) -> Vec<(u64, Vec<String>)> {
        self.pick_requests.lock().unwrap().clone()
    }

    pub fn create_requests(&self) -> Vec<(u64, String, String)> {
        self.create_requests.lock().unwrap().clone()
    }

    pub fn directory_requests(&self) -> Vec<u64> {
        self.directory_requests.lock().unwrap().clone()
    }

    pub fn secure_value(&self, key: &str) -> Option<String> {
        self.secure.lock().unwrap().get(key).cloned()
    }

    pub fn insert_secure(&self, key: &str, value: &str) {
        self.secure
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
    }

    pub fn finished(&self) -> bool {
        self.finished.load(Ordering::SeqCst)
    }

    pub fn facebook_logins(&self) -> usize {
        self.facebook_logins.load(Ordering::SeqCst)
    }

    pub fn facebook_logouts(&self) -> usize {
        self.facebook_logouts.load(Ordering::SeqCst)
    }
}

impl Platform for MockPlatform {
    fn pick_file(&self, request_id: u64, mime_types: &[&str]) {
        self.pick_requests.lock().unwrap().push((
            request_id,
            mime_types.iter().map(|value| value.to_string()).collect(),
        ));
    }

    fn create_document(&self, request_id: u64, suggested_name: &str, mime: &str) {
        self.create_requests.lock().unwrap().push((
            request_id,
            suggested_name.to_string(),
            mime.to_string(),
        ));
    }

    fn pick_directory(&self, request_id: u64) {
        self.directory_requests.lock().unwrap().push(request_id);
    }

    fn list_directory(&self, _handle: &str) -> Result<Vec<String>, String> {
        Ok(self
            .created_children
            .lock()
            .unwrap()
            .iter()
            .map(|(name, _)| name.clone())
            .collect())
    }

    fn create_child(
        &self,
        _handle: &str,
        name: &str,
        _mime: &str,
        replace: bool,
    ) -> Result<ChildFile, String> {
        let mut children = self.created_children.lock().unwrap();
        let exists = children.iter().any(|(existing, _)| existing == name);
        if exists && !replace {
            return Err(format!("File already exists: {name}"));
        }
        if !exists {
            children.push((name.to_string(), String::new()));
        }
        Ok(ChildFile {
            fd: -1,
            name: name.to_string(),
        })
    }

    fn copy_to_clipboard(&self, text: &str) -> AppResult<()> {
        self.copied.lock().unwrap().push(text.to_string());
        Ok(())
    }

    fn is_facebook_configured(&self) -> bool {
        self.facebook_configured.load(Ordering::SeqCst)
    }

    fn start_facebook_login(&self) {
        self.facebook_logins.fetch_add(1, Ordering::SeqCst);
    }

    fn facebook_logout(&self) {
        self.facebook_logouts.fetch_add(1, Ordering::SeqCst);
    }

    fn secure_put(&self, key: &str, value: &str) -> AppResult<()> {
        self.secure
            .lock()
            .unwrap()
            .insert(key.to_string(), value.to_string());
        Ok(())
    }

    fn secure_get(&self, key: &str) -> AppResult<Option<String>> {
        Ok(self.secure.lock().unwrap().get(key).cloned())
    }

    fn secure_delete(&self, key: &str) -> AppResult<()> {
        self.secure.lock().unwrap().remove(key);
        Ok(())
    }

    fn is_system_dark(&self) -> bool {
        self.system_dark.load(Ordering::SeqCst)
    }

    fn reduce_motion_enabled(&self) -> bool {
        self.reduce_motion.load(Ordering::SeqCst)
    }

    fn finish_app(&self) {
        self.finished.store(true, Ordering::SeqCst);
    }

    fn take_events(&self) -> Vec<PlatformEvent> {
        std::mem::take(&mut *self.events.lock().unwrap())
    }

    fn app_version(&self) -> String {
        "1.0.0".to_string()
    }
}

impl MockPlatform {
    pub fn ensure_secure_present(&self, key: &str) -> AppResult<()> {
        if self.secure_value(key).is_some() {
            Ok(())
        } else {
            Err(AppError::not_found("Secure value is missing."))
        }
    }
}
