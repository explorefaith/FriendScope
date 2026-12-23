use friendscope_core::{
    ActivityCategory, ActivityStatus, DataFormat, Dataset, Delimiter, Profile, Settings,
    SyncStatus, TaskKind, TaskRecord, TaskStatus, ThemeMode,
};
use friendscope_storage::Storage;

fn sample_dataset(id: &str) -> Dataset {
    Dataset {
        id: id.to_string(),
        name: "friends.csv".to_string(),
        format: DataFormat::Csv,
        delimiter: Delimiter::Comma,
        size_bytes: 128,
        record_count: 5,
        has_names: true,
        created_at: 1_700_000_000_000,
        source: "Imported".to_string(),
    }
}

fn sample_task(id: &str, created_at: i64) -> TaskRecord {
    TaskRecord {
        id: id.to_string(),
        kind: TaskKind::DuplicateClean,
        title: "Clean duplicates".to_string(),
        status: TaskStatus::Completed,
        total: 10,
        processed: 10,
        success: 8,
        skipped: 1,
        errors: 1,
        percent: 100,
        message: "Completed".to_string(),
        error: None,
        summary: "Removed 2 duplicates".to_string(),
        input_summary: "friends.csv".to_string(),
        output_summary: "friends-clean.csv".to_string(),
        created_at,
        started_at: Some(created_at + 1),
        finished_at: Some(created_at + 5),
        cancel_requested: false,
    }
}

#[test]
fn settings_round_trip_all_fields() {
    let storage = Storage::open_in_memory().unwrap();
    let defaults = storage.load_settings().unwrap();
    assert_eq!(defaults, Settings::default());
    let settings = Settings {
        onboarding_done: true,
        theme: ThemeMode::Dark,
        reduce_motion: true,
        default_format: DataFormat::Json,
        default_delimiter: Delimiter::Pipe,
        trim_by_default: false,
        remove_empty_by_default: true,
        show_ids_in_previews: false,
        profile_show_id_on_home: false,
        profile_show_sync_on_home: false,
        worker_limit: 4,
    };
    storage.save_settings(&settings).unwrap();
    assert_eq!(storage.load_settings().unwrap(), settings);
}

#[test]
fn settings_survive_reopening_database_file() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("friendscope.db");
    {
        let storage = Storage::open(&path).unwrap();
        let settings = Settings {
            theme: ThemeMode::Light,
            onboarding_done: true,
            ..Settings::default()
        };
        storage.save_settings(&settings).unwrap();
    }
    let storage = Storage::open(&path).unwrap();
    let loaded = storage.load_settings().unwrap();
    assert_eq!(loaded.theme, ThemeMode::Light);
    assert!(loaded.onboarding_done);
}

#[test]
fn datasets_insert_list_update_rename_and_delete() {
    let storage = Storage::open_in_memory().unwrap();
    let mut first = sample_dataset("ds_1");
    first.created_at = 10;
    let mut second = sample_dataset("ds_2");
    second.created_at = 20;
    second.name = "people.txt".to_string();
    storage.insert_dataset(&first).unwrap();
    storage.insert_dataset(&second).unwrap();
    let listed = storage.list_datasets().unwrap();
    assert_eq!(listed.len(), 2);
    assert_eq!(listed[0].id, "ds_2");
    assert_eq!(
        storage.get_dataset("ds_1").unwrap().unwrap().name,
        "friends.csv"
    );
    assert!(storage.get_dataset("missing").unwrap().is_none());
    storage.rename_dataset("ds_1", "renamed.csv").unwrap();
    assert_eq!(
        storage.get_dataset("ds_1").unwrap().unwrap().name,
        "renamed.csv"
    );
    storage.update_dataset_after_clean("ds_1", 3, 64).unwrap();
    let updated = storage.get_dataset("ds_1").unwrap().unwrap();
    assert_eq!(updated.record_count, 3);
    assert_eq!(updated.size_bytes, 64);
    storage.delete_dataset("ds_1").unwrap();
    assert!(storage.get_dataset("ds_1").unwrap().is_none());
    assert_eq!(storage.list_datasets().unwrap().len(), 1);
    assert!(storage.insert_dataset(&sample_dataset("ds_2")).is_err());
}

#[test]
fn profile_sync_history_and_cache_clearing() {
    let storage = Storage::open_in_memory().unwrap();
    let initial = storage.load_profile().unwrap();
    assert!(!initial.connected);
    assert!(!initial.has_profile_data());
    let profile = Profile {
        app_scoped_id: "1234567890".to_string(),
        name: "Test User".to_string(),
        picture_path: Some("/private/avatar.jpg".to_string()),
        connected: true,
        last_sync_at: Some(500),
        token_expires_at: Some(900),
    };
    storage.save_profile(&profile).unwrap();
    assert_eq!(storage.load_profile().unwrap(), profile);
    storage
        .add_sync_history(100, SyncStatus::Success, "Profile synchronized.")
        .unwrap();
    storage
        .add_sync_history(200, SyncStatus::Failed, "Network error.")
        .unwrap();
    storage
        .add_sync_history(300, SyncStatus::Disconnected, "Disconnected.")
        .unwrap();
    let history = storage.list_sync_history(2).unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0].at, 300);
    assert_eq!(history[0].status, SyncStatus::Disconnected);
    assert_eq!(history[1].status, SyncStatus::Failed);
    storage.clear_profile_cache().unwrap();
    let cleared = storage.load_profile().unwrap();
    assert!(cleared.connected);
    assert!(cleared.app_scoped_id.is_empty());
    assert!(cleared.name.is_empty());
    assert!(cleared.picture_path.is_none());
    assert!(cleared.last_sync_at.is_none());
    assert!(storage.list_sync_history(10).unwrap().is_empty());
    storage
        .add_sync_history(400, SyncStatus::Success, "Again.")
        .unwrap();
    storage.clear_sync_history().unwrap();
    assert!(storage.list_sync_history(10).unwrap().is_empty());
}

#[test]
fn tasks_upsert_list_limit_and_clear() {
    let storage = Storage::open_in_memory().unwrap();
    for index in 0..4 {
        let mut task = sample_task(&format!("task_{index}"), 100 + index);
        if index == 1 {
            task.status = TaskStatus::Failed;
            task.error = Some("Disk is full".to_string());
            task.message = "Task failed".to_string();
            task.cancel_requested = true;
        }
        storage.save_task(&task).unwrap();
    }
    let loaded = storage.load_tasks(10).unwrap();
    assert_eq!(loaded.len(), 4);
    assert_eq!(loaded[0].id, "task_3");
    assert_eq!(loaded[0].percent, 100);
    assert!(loaded[0].started_at.is_some());
    let failed = loaded.iter().find(|task| task.id == "task_1").unwrap();
    assert_eq!(failed.status, TaskStatus::Failed);
    assert_eq!(failed.error.as_deref(), Some("Disk is full"));
    assert!(failed.cancel_requested);
    assert_eq!(storage.load_tasks(2).unwrap().len(), 2);
    let mut updated = sample_task("task_0", 100);
    updated.status = TaskStatus::Running;
    updated.total = 20;
    updated.processed = 10;
    storage.save_task(&updated).unwrap();
    let stored = storage
        .load_tasks(10)
        .unwrap()
        .into_iter()
        .find(|task| task.id == "task_0")
        .unwrap();
    assert_eq!(stored.status, TaskStatus::Running);
    assert_eq!(stored.percent, 50);
    storage.clear_tasks().unwrap();
    assert!(storage.load_tasks(10).unwrap().is_empty());
}

#[test]
fn activity_filtering_limit_order_and_clear() {
    let storage = Storage::open_in_memory().unwrap();
    storage
        .record_activity(
            100,
            ActivityCategory::File,
            "Imported",
            "friends.csv",
            ActivityStatus::Success,
            Some("task_1"),
        )
        .unwrap();
    storage
        .record_activity(
            200,
            ActivityCategory::Sync,
            "Synced",
            "Profile synchronized.",
            ActivityStatus::Info,
            None,
        )
        .unwrap();
    storage
        .record_activity(
            300,
            ActivityCategory::File,
            "Failed",
            "Disk full",
            ActivityStatus::Error,
            Some("task_2"),
        )
        .unwrap();
    let all = storage.list_activity(None, 10).unwrap();
    assert_eq!(all.len(), 3);
    assert_eq!(all[0].at, 300);
    assert_eq!(all[0].category, ActivityCategory::File);
    assert_eq!(all[0].status, ActivityStatus::Error);
    assert_eq!(all[0].task_id.as_deref(), Some("task_2"));
    let limited = storage.list_activity(None, 1).unwrap();
    assert_eq!(limited.len(), 1);
    assert_eq!(limited[0].at, 300);
    let sync = storage
        .list_activity(Some(ActivityCategory::Sync), 10)
        .unwrap();
    assert_eq!(sync.len(), 1);
    assert_eq!(sync[0].title, "Synced");
    storage.clear_activity().unwrap();
    assert!(storage.list_activity(None, 10).unwrap().is_empty());
}

#[test]
fn reset_all_clears_every_table() {
    let storage = Storage::open_in_memory().unwrap();
    let settings = Settings {
        onboarding_done: true,
        ..Settings::default()
    };
    storage.save_settings(&settings).unwrap();
    storage.insert_dataset(&sample_dataset("ds_1")).unwrap();
    storage.save_profile(&Profile::default()).unwrap();
    storage
        .add_sync_history(1, SyncStatus::Success, "ok")
        .unwrap();
    storage.save_task(&sample_task("task_1", 1)).unwrap();
    storage
        .record_activity(
            1,
            ActivityCategory::System,
            "Reset",
            "detail",
            ActivityStatus::Info,
            None,
        )
        .unwrap();
    storage.reset_all().unwrap();
    assert_eq!(storage.load_settings().unwrap(), Settings::default());
    assert!(storage.list_datasets().unwrap().is_empty());
    assert_eq!(storage.load_profile().unwrap(), Profile::default());
    assert!(storage.list_sync_history(10).unwrap().is_empty());
    assert!(storage.load_tasks(10).unwrap().is_empty());
    assert!(storage.list_activity(None, 10).unwrap().is_empty());
}
