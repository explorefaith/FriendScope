use friendscope_core::format::now_ms;
use friendscope_core::validation::validate_access_token;
use friendscope_core::{
    ActivityCategory, ActivityStatus, AppError, AppPaths, AppResult, CancelToken, Platform,
    Profile, ProgressSink, SyncStatus,
};
use friendscope_files::fsutil::atomic_write;
use friendscope_network::ProfileApi;
use friendscope_storage::Storage;
use std::fs;
use std::sync::Arc;

pub const TOKEN_KEY: &str = "facebook_access_token";

pub struct SyncOutcome {
    pub profile: Profile,
    pub picture_updated: bool,
    pub picture_skipped: bool,
}

pub struct AuthService {
    platform: Arc<dyn Platform>,
    storage: Arc<Storage>,
    api: Arc<dyn ProfileApi>,
    paths: AppPaths,
}

impl AuthService {
    pub fn new(
        platform: Arc<dyn Platform>,
        storage: Arc<Storage>,
        api: Arc<dyn ProfileApi>,
        paths: AppPaths,
    ) -> Self {
        Self {
            platform,
            storage,
            api,
            paths,
        }
    }

    pub fn is_configured(&self) -> bool {
        self.platform.is_facebook_configured()
    }

    pub fn access_token(&self) -> AppResult<Option<String>> {
        match self.platform.secure_get(TOKEN_KEY)? {
            Some(value) if !value.trim().is_empty() => Ok(Some(value)),
            _ => Ok(None),
        }
    }

    pub fn handle_login_success(&self, access_token: &str, expires_at_ms: i64) -> AppResult<()> {
        let token = validate_access_token(access_token)?;
        self.platform.secure_put(TOKEN_KEY, &token)?;
        let mut profile = self.storage.load_profile()?;
        profile.connected = true;
        profile.token_expires_at = Some(expires_at_ms);
        self.storage.save_profile(&profile)?;
        let _ = self.storage.record_activity(
            now_ms(),
            ActivityCategory::Account,
            "Facebook account connected",
            "Authorization completed with Facebook Login.",
            ActivityStatus::Success,
            None,
        );
        Ok(())
    }

    pub fn disconnect(&self) -> AppResult<()> {
        let profile_before = self.storage.load_profile()?;
        let had_token = self.access_token()?.is_some();
        self.platform.secure_delete(TOKEN_KEY)?;
        self.platform.facebook_logout();
        let mut profile = profile_before.clone();
        profile.connected = false;
        profile.token_expires_at = None;
        self.storage.save_profile(&profile)?;
        if had_token || profile_before.connected {
            let now = now_ms();
            let _ = self.storage.add_sync_history(
                now,
                SyncStatus::Disconnected,
                "Facebook account disconnected.",
            );
            let _ = self.storage.record_activity(
                now,
                ActivityCategory::Account,
                "Facebook account disconnected",
                "Access token removed from secure storage.",
                ActivityStatus::Info,
                None,
            );
        }
        Ok(())
    }

    pub fn clear_cached_profile(&self) -> AppResult<u64> {
        let profile = self.storage.load_profile()?;
        let mut removed = 0u64;
        if let Some(picture_path) = profile.picture_path {
            let path = std::path::PathBuf::from(picture_path);
            if path.exists() && fs::remove_file(&path).is_ok() {
                removed += 1;
            }
        }
        let cache_dir = self.paths.profile_cache_dir();
        if let Ok(entries) = fs::read_dir(&cache_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() && fs::remove_file(&path).is_ok() {
                    removed += 1;
                }
            }
        }
        self.storage.clear_profile_cache()?;
        let _ = self.storage.record_activity(
            now_ms(),
            ActivityCategory::Account,
            "Cached profile cleared",
            "Locally cached profile details and picture were removed.",
            ActivityStatus::Info,
            None,
        );
        Ok(removed)
    }

    pub fn sync_profile(
        &self,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> AppResult<SyncOutcome> {
        let token = match self.access_token()? {
            Some(token) => token,
            None => {
                return Err(AppError::auth(
                    "Connect your Facebook account before synchronizing.",
                ))
            }
        };
        let outcome = self.perform_sync(&token, progress, cancel);
        let now = now_ms();
        match outcome {
            Ok(result) => {
                let message = if result.picture_skipped {
                    "Profile synchronized. The profile picture could not be updated."
                } else {
                    "Profile synchronized."
                };
                let _ = self
                    .storage
                    .add_sync_history(now, SyncStatus::Success, message);
                let _ = self.storage.record_activity(
                    now,
                    ActivityCategory::Sync,
                    "Profile synchronized",
                    message,
                    ActivityStatus::Success,
                    None,
                );
                Ok(result)
            }
            Err(error) => {
                if error.kind == friendscope_core::ErrorKind::Auth {
                    let _ = self.platform.secure_delete(TOKEN_KEY);
                    if let Ok(mut profile) = self.storage.load_profile() {
                        profile.connected = false;
                        profile.token_expires_at = None;
                        let _ = self.storage.save_profile(&profile);
                    }
                }
                if !error.is_cancelled() {
                    let _ = self
                        .storage
                        .add_sync_history(now, SyncStatus::Failed, &error.message);
                    let _ = self.storage.record_activity(
                        now,
                        ActivityCategory::Sync,
                        "Profile synchronization failed",
                        &error.message,
                        ActivityStatus::Error,
                        None,
                    );
                }
                Err(error)
            }
        }
    }

    fn perform_sync(
        &self,
        token: &str,
        progress: &dyn ProgressSink,
        cancel: &CancelToken,
    ) -> AppResult<SyncOutcome> {
        progress.set_total(4);
        progress.set_message("Requesting your profile from Facebook…");
        progress.report(1, 0, 0, 0);
        cancel.check()?;
        let graph = self.api.fetch_profile(token)?;
        cancel.check()?;
        progress.report(2, 0, 0, 0);
        let existing = self.storage.load_profile()?;
        let mut picture_path = existing.picture_path.clone();
        let mut picture_updated = false;
        let mut picture_skipped = false;
        if let Some(url) = &graph.picture_url {
            progress.set_message("Downloading profile picture…");
            cancel.check()?;
            match self.api.fetch_picture(url, token) {
                Ok(bytes) => {
                    self.paths.ensure()?;
                    let (extension, hash) = image_signature(&bytes);
                    let file_name = format!("avatar_{hash:016x}.{extension}");
                    let target = self.paths.profile_cache_dir().join(&file_name);
                    atomic_write(&target, &bytes)?;
                    if let Some(old) = &picture_path {
                        let old_path = std::path::PathBuf::from(old);
                        if old_path != target && old_path.exists() {
                            let _ = fs::remove_file(old_path);
                        }
                    }
                    picture_path = Some(target.to_string_lossy().to_string());
                    picture_updated = true;
                }
                Err(error) if error.is_cancelled() => return Err(error),
                Err(_) => {
                    picture_skipped = true;
                }
            }
        }
        cancel.check()?;
        progress.report(3, 0, 0, 0);
        progress.set_message("Saving your profile…");
        let profile = Profile {
            app_scoped_id: graph.id,
            name: graph.name,
            picture_path,
            connected: true,
            last_sync_at: Some(now_ms()),
            token_expires_at: existing.token_expires_at,
        };
        self.storage.save_profile(&profile)?;
        progress.report(4, 1, 0, 0);
        Ok(SyncOutcome {
            profile,
            picture_updated,
            picture_skipped,
        })
    }
}

fn image_signature(bytes: &[u8]) -> (&'static str, u64) {
    let extension =
        if bytes.len() >= 8 && bytes[0..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A] {
            "png"
        } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
            "webp"
        } else {
            "jpg"
        };
    let mut hash = 0xcbf29ce484222325u64;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    (extension, hash)
}
