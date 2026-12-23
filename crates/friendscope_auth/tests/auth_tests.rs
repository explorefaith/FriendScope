use friendscope_auth::{AuthService, TOKEN_KEY};
use friendscope_core::mock::MockPlatform;
use friendscope_core::{AppError, AppPaths, AppResult, CancelToken, ErrorKind, NoopProgress};
use friendscope_network::{GraphProfile, ProfileApi};
use friendscope_storage::Storage;
use std::fs;
use std::sync::{Arc, Mutex};

struct MockApi {
    profile: Mutex<AppResult<GraphProfile>>,
    picture: Mutex<AppResult<Vec<u8>>>,
    calls: Mutex<Vec<String>>,
}

impl MockApi {
    fn new() -> Self {
        Self {
            profile: Mutex::new(Ok(GraphProfile {
                id: "1234567890".to_string(),
                name: "Test User".to_string(),
                picture_url: Some("https://scontent.xx.fbcdn.net/avatar.png".to_string()),
            })),
            picture: Mutex::new(Ok(vec![
                0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A, 1, 2, 3,
            ])),
            calls: Mutex::new(Vec::new()),
        }
    }

    fn set_profile_error(&self, error: AppError) {
        *self.profile.lock().unwrap() = Err(error);
    }

    fn set_picture_error(&self, error: AppError) {
        *self.picture.lock().unwrap() = Err(error);
    }

    fn calls(&self) -> Vec<String> {
        self.calls.lock().unwrap().clone()
    }
}

impl ProfileApi for MockApi {
    fn fetch_profile(&self, access_token: &str) -> AppResult<GraphProfile> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("profile:{access_token}"));
        self.profile.lock().unwrap().clone()
    }

    fn fetch_picture(&self, url: &str, access_token: &str) -> AppResult<Vec<u8>> {
        self.calls
            .lock()
            .unwrap()
            .push(format!("picture:{url}:{access_token}"));
        self.picture.lock().unwrap().clone()
    }
}

struct Fixture {
    directory: tempfile::TempDir,
    platform: Arc<MockPlatform>,
    api: Arc<MockApi>,
    paths: AppPaths,
    storage: Arc<Storage>,
    service: AuthService,
}

impl Fixture {
    fn new() -> Self {
        let directory = tempfile::tempdir().unwrap();
        let paths = AppPaths::new(directory.path().join("app"));
        paths.ensure().unwrap();
        let platform = Arc::new(MockPlatform::new());
        platform.set_facebook_configured(true);
        let api = Arc::new(MockApi::new());
        let storage = Arc::new(Storage::open(&paths.db_path()).unwrap());
        let service = AuthService::new(
            platform.clone(),
            storage.clone(),
            api.clone(),
            paths.clone(),
        );
        Self {
            directory,
            platform,
            api,
            paths,
            storage,
            service,
        }
    }
}

#[test]
fn login_validation_and_secure_token_storage() {
    let fixture = Fixture::new();
    assert!(fixture.service.is_configured());
    assert_eq!(fixture.service.access_token().unwrap(), None);
    for bad in ["", "  ", "has space", "line\nbreak"] {
        let error = fixture.service.handle_login_success(bad, 1000).unwrap_err();
        assert_eq!(error.kind, ErrorKind::Auth);
    }
    fixture
        .service
        .handle_login_success("  token-123  ", 5000)
        .unwrap();
    assert_eq!(
        fixture.service.access_token().unwrap().as_deref(),
        Some("token-123")
    );
    assert_eq!(
        fixture.platform.secure_value(TOKEN_KEY).as_deref(),
        Some("token-123")
    );
    let profile = fixture.storage.load_profile().unwrap();
    assert!(profile.connected);
    assert_eq!(profile.token_expires_at, Some(5000));
    let activities = fixture.storage.list_activity(None, 10).unwrap();
    assert_eq!(activities.len(), 1);
    assert_eq!(
        activities[0].category,
        friendscope_core::ActivityCategory::Account
    );
}

#[test]
fn sync_requires_connected_account() {
    let fixture = Fixture::new();
    let error = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Auth);
    assert!(!fixture.storage.load_profile().unwrap().connected);
    assert!(fixture.api.calls().is_empty());
}

#[test]
fn sync_saves_profile_picture_and_history() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    let outcome = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .unwrap();
    assert_eq!(outcome.profile.app_scoped_id, "1234567890");
    assert_eq!(outcome.profile.name, "Test User");
    assert!(outcome.profile.connected);
    assert!(outcome.profile.last_sync_at.is_some());
    assert!(outcome.picture_updated);
    assert!(!outcome.picture_skipped);
    let picture_path = outcome.profile.picture_path.clone().unwrap();
    assert!(picture_path.starts_with(
        &fixture
            .paths
            .profile_cache_dir()
            .to_string_lossy()
            .to_string()
    ));
    assert!(fs::metadata(&picture_path).unwrap().len() > 0);
    let stored = fixture.storage.load_profile().unwrap();
    assert_eq!(stored, outcome.profile);
    let history = fixture.storage.list_sync_history(10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].status, friendscope_core::SyncStatus::Success);
    let calls = fixture.api.calls();
    assert_eq!(calls[0], "profile:token-123");
    assert!(calls[1].starts_with("picture:https://scontent.xx.fbcdn.net/avatar.png:token-123"));
}

#[test]
fn sync_succeeds_when_picture_download_fails() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    fixture
        .api
        .set_picture_error(AppError::network("picture unavailable"));
    let outcome = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .unwrap();
    assert!(!outcome.picture_updated);
    assert!(outcome.picture_skipped);
    assert!(outcome.profile.picture_path.is_none());
    assert_eq!(outcome.profile.name, "Test User");
}

#[test]
fn sync_auth_failure_clears_token_and_marks_disconnected() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("expired-token", 5000)
        .unwrap();
    fixture
        .api
        .set_profile_error(AppError::auth("Your Facebook session has expired."));
    let error = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Auth);
    assert_eq!(fixture.platform.secure_value(TOKEN_KEY), None);
    assert!(!fixture.storage.load_profile().unwrap().connected);
    let history = fixture.storage.list_sync_history(10).unwrap();
    assert_eq!(history[0].status, friendscope_core::SyncStatus::Failed);
}

#[test]
fn sync_network_failure_keeps_token_and_records_failure() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    fixture
        .api
        .set_profile_error(AppError::network("Facebook could not be reached."));
    let error = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .err()
        .unwrap();
    assert_eq!(error.kind, ErrorKind::Network);
    assert_eq!(
        fixture.service.access_token().unwrap().as_deref(),
        Some("token-123")
    );
    assert!(fixture.storage.load_profile().unwrap().connected);
    let history = fixture.storage.list_sync_history(10).unwrap();
    assert_eq!(history[0].status, friendscope_core::SyncStatus::Failed);
    assert!(history[0].message.contains("could not be reached"));
}

#[test]
fn sync_cancellation_does_not_record_failure() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    let token = CancelToken::new();
    token.cancel();
    let error = fixture
        .service
        .sync_profile(&NoopProgress, &token)
        .err()
        .unwrap();
    assert!(error.is_cancelled());
    assert!(fixture.api.calls().is_empty());
    assert!(fixture.storage.list_sync_history(10).unwrap().is_empty());
    assert!(fixture.service.access_token().unwrap().is_some());
}

#[test]
fn disconnect_removes_token_and_records_account_activity() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    fixture.service.disconnect().unwrap();
    assert_eq!(fixture.service.access_token().unwrap(), None);
    assert_eq!(fixture.platform.facebook_logouts(), 1);
    let profile = fixture.storage.load_profile().unwrap();
    assert!(!profile.connected);
    assert!(profile.token_expires_at.is_none());
    let history = fixture.storage.list_sync_history(10).unwrap();
    assert_eq!(
        history[0].status,
        friendscope_core::SyncStatus::Disconnected
    );
    let activities = fixture.storage.list_activity(None, 10).unwrap();
    assert!(activities
        .iter()
        .any(|entry| entry.title == "Facebook account disconnected"));
}

#[test]
fn clear_cache_removes_picture_and_history_but_keeps_connection() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    let outcome = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .unwrap();
    let picture_path = outcome.profile.picture_path.clone().unwrap();
    let removed = fixture.service.clear_cached_profile().unwrap();
    assert!(removed >= 1);
    assert!(!std::path::Path::new(&picture_path).exists());
    let profile = fixture.storage.load_profile().unwrap();
    assert!(profile.connected);
    assert!(profile.name.is_empty());
    assert!(profile.picture_path.is_none());
    assert!(fixture.service.access_token().unwrap().is_some());
    let _ = &fixture.directory;
}

#[test]
fn later_sync_replaces_old_cached_picture() {
    let fixture = Fixture::new();
    fixture
        .service
        .handle_login_success("token-123", 5000)
        .unwrap();
    let first = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .unwrap()
        .profile
        .picture_path
        .unwrap();
    *fixture.api.picture.lock().unwrap() = Ok(vec![0xFF, 0xD8, 0xFF, 0xE0, 9, 8, 7]);
    let second = fixture
        .service
        .sync_profile(&NoopProgress, &CancelToken::new())
        .unwrap()
        .profile
        .picture_path
        .unwrap();
    assert_ne!(first, second);
    assert!(!std::path::Path::new(&first).exists());
    assert!(std::path::Path::new(&second).exists());
}
