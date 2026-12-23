use crate::error::{AppError, AppResult};
use crate::format::now_ms;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug)]
pub struct AppPaths {
    root: PathBuf,
}

impl AppPaths {
    pub fn new(root: PathBuf) -> Self {
        Self { root }
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn db_path(&self) -> PathBuf {
        self.root.join("friendscope.db")
    }

    pub fn datasets_dir(&self) -> PathBuf {
        self.root.join("datasets")
    }

    pub fn tmp_dir(&self) -> PathBuf {
        self.root.join("tmp")
    }

    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    pub fn profile_cache_dir(&self) -> PathBuf {
        self.cache_dir().join("profile")
    }

    pub fn ensure(&self) -> AppResult<()> {
        for directory in [
            self.root.clone(),
            self.datasets_dir(),
            self.tmp_dir(),
            self.cache_dir(),
            self.profile_cache_dir(),
        ] {
            fs::create_dir_all(&directory).map_err(|error| {
                AppError::io(format!("Could not prepare application storage: {}", error))
            })?;
        }
        Ok(())
    }

    pub fn dataset_path(&self, id: &str) -> AppResult<PathBuf> {
        if id.is_empty()
            || id.len() > 64
            || !id.chars().all(|character| {
                character.is_ascii_alphanumeric() || character == '_' || character == '-'
            })
        {
            return Err(AppError::validation("Dataset identifier is not valid."));
        }
        Ok(self.datasets_dir().join(format!("{id}.jsonl")))
    }

    pub fn new_dataset_id(&self) -> String {
        let sequence = COUNTER.fetch_add(1, Ordering::SeqCst);
        let stamp = now_ms();
        for attempt in 0..1000u64 {
            let candidate = format!("ds_{stamp}_{sequence}_{attempt}");
            if !self
                .datasets_dir()
                .join(format!("{candidate}.jsonl"))
                .exists()
            {
                return candidate;
            }
        }
        format!("ds_{stamp}_{sequence}_x")
    }

    pub fn new_task_id(&self) -> String {
        let sequence = COUNTER.fetch_add(1, Ordering::SeqCst);
        format!("task_{}_{}", now_ms(), sequence)
    }

    pub fn temp_path(&self, prefix: &str) -> PathBuf {
        let safe_prefix: String = prefix
            .chars()
            .filter(|character| {
                character.is_ascii_alphanumeric() || *character == '_' || *character == '-'
            })
            .take(24)
            .collect();
        let safe_prefix = if safe_prefix.is_empty() {
            "temp".to_string()
        } else {
            safe_prefix
        };
        let sequence = COUNTER.fetch_add(1, Ordering::SeqCst);
        self.tmp_dir()
            .join(format!("{safe_prefix}_{}_{}.tmp", now_ms(), sequence))
    }

    pub fn clear_tmp(&self) -> AppResult<u64> {
        remove_directory_contents(&self.tmp_dir())
    }

    pub fn clean_cache(&self) -> AppResult<u64> {
        let mut removed = remove_directory_contents(&self.tmp_dir())?;
        removed += remove_directory_contents(&self.cache_dir())?;
        let _ = fs::create_dir_all(self.profile_cache_dir());
        Ok(removed)
    }

    pub fn dir_size(&self, directory: &Path) -> u64 {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                if let Ok(metadata) = entry.metadata() {
                    if metadata.is_dir() {
                        total += self.dir_size(&path);
                    } else {
                        total += metadata.len();
                    }
                }
            }
        }
        total
    }

    pub fn cache_bytes(&self) -> u64 {
        self.dir_size(&self.tmp_dir()) + self.dir_size(&self.cache_dir())
    }

    pub fn datasets_bytes(&self) -> u64 {
        self.dir_size(&self.datasets_dir())
    }
}

pub fn remove_directory_contents(directory: &Path) -> AppResult<u64> {
    let mut removed = 0u64;
    if !directory.exists() {
        return Ok(0);
    }
    let entries = fs::read_dir(directory).map_err(|error| {
        AppError::io(format!("Could not read the temporary directory: {error}"))
    })?;
    for entry in entries.flatten() {
        let path = entry.path();
        let metadata = match entry.metadata() {
            Ok(metadata) => metadata,
            Err(_) => continue,
        };
        let result = if metadata.is_dir() {
            fs::remove_dir_all(&path)
        } else {
            fs::remove_file(&path)
        };
        if result.is_ok() {
            removed += 1;
        }
    }
    Ok(removed)
}

pub fn remove_file_if_exists(path: &Path) -> bool {
    if path.exists() {
        fs::remove_file(path).is_ok()
    } else {
        false
    }
}
