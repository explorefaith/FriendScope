use crate::{
    ActivityItem, App, AppWindow, DatasetItem, GroupItem, PartItem, PickerItem, Screen,
    SyncHistoryItem, TaskItem, Theme,
};
use chrono::{Local, Timelike};
use friendscope_auth::AuthService;
use friendscope_core::format::{
    format_bytes, format_count, format_date, format_duration, format_files, format_progress,
    format_records, format_relative, format_timestamp, now_ms,
};
use friendscope_core::paths::AppPaths;
use friendscope_core::validation::{
    file_stem, sanitize_segment, validate_dataset_name, validate_filename, with_extension,
    MAX_KEYWORDS,
};
use friendscope_core::{
    ActivityCategory, AppError, AppResult, ChildFile, DataFormat, Dataset, Delimiter, Platform,
    PlatformEvent, Profile, ProgressSink, Settings, SyncStatus, TaskKind, TaskRecord, TaskStatus,
    ThemeMode,
};
use friendscope_files::{
    copy_fd_to_file, copy_to_fd, create_dataset_file, export_dataset_to_file, parse_creator_input,
    parse_external_file, plan_divide, planned_divider_names, preview_clean, preview_dataset,
    render_creator_preview, run_clean, run_divide, write_creator_export, CleanerOptions,
    CreatorMode, CreatorRequest,
};
use friendscope_filters::{
    copy_filtered, filter_preview, filter_run, plan_id_separation, plan_name_separation,
    planned_id_output_names, planned_name_output_names, run_id_separation, run_name_separation,
    FilterCriteria, FilterMode, FilterSide,
};
use friendscope_network::GraphClient;
use friendscope_storage::Storage;
use friendscope_tasks::{JobOutcome, JobSpec, TaskEngine, TaskRepository};
use slint::{ComponentHandle, Image, ModelRc, SharedString, VecModel};
use std::cell::RefCell;
use std::fs;
use std::os::fd::FromRawFd;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;

struct FdGuard {
    fd: i32,
}

impl FdGuard {
    fn new(fd: i32) -> Self {
        Self { fd }
    }

    fn take(mut self) -> i32 {
        let fd = self.fd;
        self.fd = -1;
        fd
    }
}

impl Drop for FdGuard {
    fn drop(&mut self) {
        if self.fd >= 0 {
            unsafe {
                drop(fs::File::from_raw_fd(self.fd));
            }
        }
    }
}

#[derive(Clone)]
enum ConfirmAction {
    DisconnectFacebook {
        from_privacy: bool,
    },
    ClearProfileCache {
        from_privacy: bool,
    },
    DeleteDataset {
        dataset_id: String,
    },
    OverwriteDataset {
        dataset_id: String,
        options: CleanerOptions,
    },
    RemoveAllDatasets,
    ResetApp,
    ClearActivity,
    ClearCache {
        from_privacy: bool,
    },
    RemoveLocalAccount,
    ReplaceDirectoryFiles {
        op: DirectoryOp,
    },
}

enum InputAction {
    RenameDataset { dataset_id: String },
}

#[derive(Clone)]
struct DirectoryOp {
    dataset_id: String,
    kind: DirectoryTaskKind,
    handle: String,
    folder_name: String,
}

#[derive(Clone)]
enum DirectoryTaskKind {
    IdSeparate {
        ids: Vec<String>,
        format: DataFormat,
    },
    NameSeparate {
        names: Vec<String>,
        format: DataFormat,
    },
    Divide {
        parts: u32,
        format: DataFormat,
    },
}

enum PendingOp {
    Import {
        request_id: u64,
    },
    CreatorExport {
        request_id: u64,
        request: CreatorRequest,
        file_name: String,
    },
    DatasetExport {
        request_id: u64,
        dataset_id: String,
        format: DataFormat,
        file_name: String,
    },
    CleanerExport {
        request_id: u64,
        dataset_id: String,
        options: CleanerOptions,
        file_name: String,
    },
    FilterExport {
        request_id: u64,
        dataset_id: String,
        criteria: FilterCriteria,
        side: FilterSide,
        format: DataFormat,
        file_name: String,
    },
    DirectoryPick {
        request_id: u64,
    },
}

#[derive(Clone, Copy)]
enum PickerPurpose {
    ToolSource,
    ExportSource,
}

struct FilterState {
    dataset_id: String,
    criteria: FilterCriteria,
}

struct Inner {
    ui: AppWindow,
    platform: Arc<dyn Platform>,
    storage: Arc<Storage>,
    engine: Arc<TaskEngine>,
    auth: Arc<AuthService>,
    paths: AppPaths,
    app_version: String,
    settings: Settings,
    profile: Profile,
    datasets: Vec<Dataset>,
    nav: Vec<Screen>,
    current: Screen,
    active_tab: Screen,
    system_dark: bool,
    platform_reduce_motion: bool,
    pending: Option<PendingOp>,
    next_request_id: u64,
    picker_purpose: PickerPurpose,
    confirm_action: Option<ConfirmAction>,
    input_action: Option<InputAction>,
    filter_state: Option<FilterState>,
    cleaner_state: Option<(String, CleanerOptions)>,
    directory_op: Option<DirectoryOp>,
    import_task: Option<String>,
    import_dataset_id: Option<String>,
    import_busy: bool,
    sync_task: Option<String>,
    sync_tracking: bool,
    task_detail_id: Option<String>,
    task_signature: String,
    toast_until: Option<i64>,
    fb_busy: bool,
    fb_error: String,
    tool_source_id: String,
    export_source_id: String,
    avatar_loaded_path: Option<String>,
    onboarding_page: i32,
    activity_filter: Option<ActivityCategory>,
}

pub struct AppController {
    inner: RefCell<Inner>,
}

impl AppController {
    pub fn launch(
        platform: Arc<dyn Platform>,
        data_root: PathBuf,
        app_version: String,
    ) -> Result<(), slint::PlatformError> {
        let ui = AppWindow::new()?;
        let controller = Rc::new(AppController::new(
            ui.clone_strong(),
            platform,
            data_root,
            app_version,
        ));
        controller.wire_callbacks();
        controller.initialize();
        ui.run()
    }

    fn new(
        ui: AppWindow,
        platform: Arc<dyn Platform>,
        data_root: PathBuf,
        app_version: String,
    ) -> Self {
        let paths = AppPaths::new(data_root);
        let _ = paths.ensure();
        let db_path = paths.db_path();
        let storage = match Storage::open(&db_path) {
            Ok(storage) => storage,
            Err(_) => {
                let _ = fs::remove_file(&db_path);
                Storage::open(&db_path)
                    .unwrap_or_else(|_| Storage::open_in_memory().expect("local storage"))
            }
        };
        let storage = Arc::new(storage);
        let settings = storage.load_settings().unwrap_or_default();
        let persisted_tasks = storage.load_tasks(200).unwrap_or_default();
        let repository: Arc<dyn TaskRepository> = storage.clone();
        let engine = Arc::new(TaskEngine::new(
            settings.worker_limit as usize,
            Some(repository),
            persisted_tasks,
        ));
        let graph = Arc::new(GraphClient::new().expect("secure network client"));
        let auth = Arc::new(AuthService::new(
            platform.clone(),
            storage.clone(),
            graph,
            paths.clone(),
        ));
        let profile = storage.load_profile().unwrap_or_default();
        let datasets = storage.list_datasets().unwrap_or_default();
        let system_dark = platform.is_system_dark();
        let platform_reduce_motion = platform.reduce_motion_enabled();
        let inner = Inner {
            ui,
            platform,
            storage,
            engine,
            auth,
            paths,
            app_version,
            settings,
            profile,
            datasets,
            nav: Vec::new(),
            current: Screen::Splash,
            active_tab: Screen::Home,
            system_dark,
            platform_reduce_motion,
            pending: None,
            next_request_id: 1,
            picker_purpose: PickerPurpose::ToolSource,
            confirm_action: None,
            input_action: None,
            filter_state: None,
            cleaner_state: None,
            directory_op: None,
            import_task: None,
            import_dataset_id: None,
            import_busy: false,
            sync_task: None,
            sync_tracking: false,
            task_detail_id: None,
            task_signature: String::new(),
            toast_until: None,
            fb_busy: false,
            fb_error: String::new(),
            tool_source_id: String::new(),
            export_source_id: String::new(),
            avatar_loaded_path: None,
            onboarding_page: 0,
            activity_filter: None,
        };
        Self {
            inner: RefCell::new(inner),
        }
    }

    fn initialize(&self) {
        let mut inner = self.inner.borrow_mut();
        let token = inner.auth.access_token().ok().flatten();
        if inner.profile.connected && token.is_none() {
            inner.profile.connected = false;
            inner.profile.token_expires_at = None;
            let _ = inner.storage.save_profile(&inner.profile);
        }
        apply_theme(&mut inner);
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        app.set_current_screen(Screen::Splash);
        app.set_onboarding_page(0);
        app.set_app_version(inner.app_version.clone().into());
        app.set_about_version(inner.app_version.clone().into());
        inner.onboarding_page = 0;
        refresh_settings_props(&mut inner);
        ensure_sources(&mut inner);
        refresh_datasets(&mut inner);
        refresh_profile_props(&mut inner);
        refresh_sync_history(&mut inner);
        refresh_home(&mut inner);
        refresh_tasks(&mut inner, true);
        refresh_activity(&mut inner);
        refresh_settings_props(&mut inner);
        refresh_privacy_props(&mut inner);
        refresh_about_props(&mut inner);
        let connected = inner.profile.connected;
        let has_sync = inner.profile.last_sync_at.is_some();
        app.set_sync_status_text(
            if connected {
                if has_sync {
                    "Profile is up to date"
                } else {
                    "Ready to synchronize"
                }
            } else {
                "Connect Facebook to synchronize"
            }
            .into(),
        );
        app.set_sync_success(connected && has_sync);
        app.set_sync_needs_connect(!connected);
        app.set_fb_configured(inner.auth.is_configured());
        app.set_fb_error(inner.fb_error.clone().into());
        app.set_fb_status(String::new().into());
    }

    fn wire_callbacks(self: &Rc<Self>) {
        let ui = self.inner.borrow().ui.clone_strong();
        let app = ui.global::<App>();
        let weak = Rc::downgrade(self);
        macro_rules! register {
            ($($setter:ident => $handler:ident($($arg:ident),*)),* $(,)?) => {
                $(
                    {
                        let weak = weak.clone();
                        app.$setter(move |$($arg),*| {
                            if let Some(controller) = weak.upgrade() {
                                controller.$handler($($arg),*);
                            }
                        });
                    }
                )*
            };
        }
        register! {
            on_tick => on_tick(),
            on_navigate => on_navigate(screen),
            on_go_back => on_go_back(),
            on_tab_selected => on_tab_selected(screen),
            on_splash_finished => on_splash_finished(),
            on_onboarding_next => on_onboarding_next(),
            on_onboarding_back => on_onboarding_back(),
            on_onboarding_skip => on_onboarding_skip(),
            on_onboarding_complete => on_onboarding_complete(),
            on_onboarding_local => on_onboarding_local(),
            on_onboarding_facebook => on_onboarding_facebook(),
            on_local_account_open => on_local_account_open(),
            on_local_account_save => on_local_account_save(username, password, confirm, lock),
            on_local_account_remove => on_local_account_remove(),
            on_local_account_toggle_lock => on_local_account_toggle_lock(enabled),
            on_app_unlock => on_app_unlock(password),
            on_confirm_accept => on_confirm_accept(),
            on_confirm_cancel => on_confirm_cancel(),
            on_picker_select => on_picker_select(id),
            on_picker_close => on_picker_close(),
            on_preview_close => on_preview_close(),
            on_input_accept => on_input_accept(value),
            on_input_cancel => on_input_cancel(),
            on_home_connect => on_home_connect(),
            on_home_sync => on_home_sync(),
            on_facebook_login => on_facebook_login(),
            on_facebook_offline => on_facebook_offline(),
            on_copy_profile_id => on_copy_profile_id(),
            on_sync_now => on_sync_now(),
            on_disconnect_facebook => on_disconnect_facebook(),
            on_clear_profile_cache => on_clear_profile_cache(),
            on_open_facebook_auth => on_open_facebook_auth(),
            on_toggle_profile_pref => on_toggle_profile_pref(key, value),
            on_sync_start => on_sync_start(),
            on_sync_cancel => on_sync_cancel(),
            on_sync_retry => on_sync_retry(),
            on_workspace_import => on_workspace_import(),
            on_workspace_new_text => on_workspace_new_text(),
            on_dataset_preview => on_dataset_preview(id),
            on_dataset_rename => on_dataset_rename(id),
            on_dataset_delete => on_dataset_delete(id),
            on_dataset_export => on_dataset_export(id),
            on_choose_source => on_choose_source(),
            on_creator_preview => on_creator_preview(text, mode, delimiter, format, name),
            on_creator_save_workspace => on_creator_save_workspace(text, mode, delimiter, format, name),
            on_creator_save_file => on_creator_save_file(text, mode, delimiter, format, name),
            on_cleaner_preview => on_cleaner_preview(trim, remove_empty, sort),
            on_cleaner_export => on_cleaner_export(trim, remove_empty, sort),
            on_cleaner_overwrite => on_cleaner_overwrite(trim, remove_empty, sort),
            on_filter_run => on_filter_run(mode, include, keywords),
            on_filter_export => on_filter_export(side),
            on_filter_copy => on_filter_copy(side),
            on_idsep_preview => on_idsep_preview(ids, format),
            on_idsep_apply => on_idsep_apply(ids, format),
            on_namesep_preview => on_namesep_preview(names, format),
            on_namesep_apply => on_namesep_apply(names, format),
            on_divider_preview => on_divider_preview(parts, format),
            on_divider_apply => on_divider_apply(parts, format),
            on_import_pick => on_import_pick(),
            on_import_open_workspace => on_import_open_workspace(),
            on_export_choose_source => on_export_choose_source(),
            on_export_start => on_export_start(name, format),
            on_queue_cancel => on_queue_cancel(id),
            on_queue_open => on_queue_open(id),
            on_queue_open_history => on_queue_open_history(),
            on_task_cancel => on_task_cancel(id),
            on_task_open_queue => on_task_open_queue(),
            on_activity_filter_changed => on_activity_filter_changed(filter),
            on_activity_clear => on_activity_clear(),
            on_activity_open_queue => on_activity_open_queue(),
            on_set_theme => on_set_theme(value),
            on_set_reduce_motion => on_set_reduce_motion(value),
            on_set_default_format => on_set_default_format(value),
            on_set_default_delimiter => on_set_default_delimiter(value),
            on_set_setting => on_set_setting(key, value),
            on_settings_clear_cache => on_settings_clear_cache(),
            on_settings_reset_data => on_settings_reset_data(),
            on_privacy_clear_cache => on_privacy_clear_cache(),
            on_privacy_disconnect => on_privacy_disconnect(),
            on_privacy_delete_profile => on_privacy_delete_profile(),
            on_privacy_remove_datasets => on_privacy_remove_datasets(),
            on_privacy_reset_app => on_privacy_reset_app(),
            on_about_licenses => on_about_licenses(),
        }
    }

    fn on_tick(&self) {
        let mut inner = self.inner.borrow_mut();
        tick(&mut inner);
    }

    fn on_navigate(&self, screen: Screen) {
        let mut inner = self.inner.borrow_mut();
        navigate_push(&mut inner, screen);
    }

    fn on_go_back(&self) {
        let mut inner = self.inner.borrow_mut();
        go_back(&mut inner);
    }

    fn on_tab_selected(&self, screen: Screen) {
        let mut inner = self.inner.borrow_mut();
        navigate_root(&mut inner, screen);
    }

    fn on_splash_finished(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.current != Screen::Splash {
            return;
        }
        let lock_required = friendscope_auth::local_account(inner.platform.as_ref())
            .ok()
            .flatten()
            .map(|account| account.lock_enabled)
            .unwrap_or(false);
        if lock_required {
            let app_ui = inner.ui.clone_strong();
            let app = app_ui.global::<App>();
            app.set_local_account_error(String::new().into());
            app.set_local_lock_password(String::new().into());
            navigate_root(&mut inner, Screen::AppLock);
        } else if inner.settings.onboarding_done {
            navigate_root(&mut inner, Screen::Home);
        } else {
            inner.onboarding_page = 0;
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_onboarding_page(0);
            inner.current = Screen::Onboarding;
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_current_screen(Screen::Onboarding);
            on_enter(&mut inner, Screen::Onboarding);
        }
    }

    fn on_onboarding_next(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.onboarding_page < 2 {
            inner.onboarding_page += 1;
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_onboarding_page(inner.onboarding_page);
        }
    }

    fn on_onboarding_back(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.onboarding_page > 0 {
            inner.onboarding_page -= 1;
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_onboarding_page(inner.onboarding_page);
        }
    }

    fn on_onboarding_skip(&self) {
        let mut inner = self.inner.borrow_mut();
        finish_onboarding(&mut inner);
    }

    fn on_onboarding_complete(&self) {
        let mut inner = self.inner.borrow_mut();
        finish_onboarding(&mut inner);
    }

    fn on_onboarding_local(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.settings.onboarding_done = true;
        let _ = inner.storage.save_settings(&inner.settings);
        open_local_account(&mut inner);
    }

    fn on_onboarding_facebook(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.settings.onboarding_done = true;
        let _ = inner.storage.save_settings(&inner.settings);
        open_facebook_auth(&mut inner);
    }

    fn on_local_account_open(&self) {
        let mut inner = self.inner.borrow_mut();
        open_local_account(&mut inner);
    }

    fn on_local_account_save(
        &self,
        username: SharedString,
        password: SharedString,
        confirm: SharedString,
        lock: bool,
    ) {
        let mut inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        if password.as_str() != confirm.as_str() {
            app.set_local_account_error("Passwords do not match.".into());
            return;
        }
        match friendscope_auth::create_local_account(
            inner.platform.as_ref(),
            inner.storage.as_ref(),
            username.as_str(),
            password.as_str(),
            lock,
        ) {
            Ok(account) => {
                app.set_local_account_error(String::new().into());
                app.set_local_account_form_username(account.username.clone().into());
                app.set_local_account_password(String::new().into());
                app.set_local_account_confirm(String::new().into());
                app.set_local_account_form_lock(account.lock_enabled);
                refresh_auth_props(&mut inner);
                refresh_profile_props(&mut inner);
                refresh_settings_props(&mut inner);
                refresh_home(&mut inner);
                refresh_activity(&mut inner);
                show_toast(
                    &mut inner,
                    format!("Local account ready for {}.", account.username),
                );
                navigate_root(&mut inner, Screen::Home);
            }
            Err(error) => {
                app.set_local_account_error(error.message.into());
            }
        }
    }

    fn on_local_account_remove(&self) {
        let mut inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        app.set_local_account_error(String::new().into());
        open_confirm(
            &mut inner,
            "Remove local account?",
            "The local username, password hash, and app lock setting will be permanently deleted from this device. Your datasets, Facebook connection, and workspace are not affected.",
            "Remove account",
            true,
            ConfirmAction::RemoveLocalAccount,
        );
    }

    fn on_local_account_toggle_lock(&self, enabled: bool) {
        let mut inner = self.inner.borrow_mut();
        match friendscope_auth::set_lock_enabled(
            inner.platform.as_ref(),
            inner.storage.as_ref(),
            enabled,
        ) {
            Ok(()) => {
                refresh_auth_props(&mut inner);
                refresh_settings_props(&mut inner);
                show_toast(
                    &mut inner,
                    if enabled {
                        "App lock enabled."
                    } else {
                        "App lock disabled."
                    },
                );
            }
            Err(error) => {
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_local_account_error(error.message.into());
            }
        }
    }

    fn on_app_unlock(&self, password: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        app.set_local_lock_password(String::new().into());
        if password.is_empty() {
            app.set_local_account_error("Enter your password or PIN.".into());
            return;
        }
        match friendscope_auth::verify_password(inner.platform.as_ref(), password.as_str()) {
            Ok(true) => {
                app.set_local_account_error(String::new().into());
                navigate_root(&mut inner, Screen::Home);
            }
            Ok(false) => {
                app.set_local_account_error("Incorrect password. Try again.".into());
            }
            Err(error) => {
                app.set_local_account_error(error.message.into());
            }
        }
    }

    fn on_confirm_accept(&self) {
        let mut inner = self.inner.borrow_mut();
        let action = inner.confirm_action.take();
        hide_confirm(&mut inner);
        if let Some(action) = action {
            execute_confirm(&mut inner, action);
        }
    }

    fn on_confirm_cancel(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.confirm_action = None;
        hide_confirm(&mut inner);
    }

    fn on_picker_select(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let id = id.to_string();
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_picker_visible(false);
        if !inner.datasets.iter().any(|dataset| dataset.id == id) {
            show_toast(&mut inner, "That dataset is no longer available.");
            return;
        }
        match inner.picker_purpose {
            PickerPurpose::ToolSource => {
                inner.tool_source_id = id;
                update_tool_source_props(&mut inner, true);
            }
            PickerPurpose::ExportSource => {
                inner.export_source_id = id;
                update_export_source_props(&mut inner);
            }
        }
    }

    fn on_picker_close(&self) {
        let inner = self.inner.borrow_mut();
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_picker_visible(false);
    }

    fn on_preview_close(&self) {
        let inner = self.inner.borrow_mut();
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_preview_visible(false);
    }

    fn on_input_accept(&self, value: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let action = inner.input_action.take();
        close_input(&mut inner);
        let value = value.to_string();
        if let Some(InputAction::RenameDataset { dataset_id }) = action {
            match validate_dataset_name(&value) {
                Ok(name) => {
                    let _ = inner.storage.rename_dataset(&dataset_id, &name);
                    refresh_datasets(&mut inner);
                    show_toast(&mut inner, "Dataset renamed.");
                }
                Err(error) => show_toast(&mut inner, error.message),
            }
        }
    }

    fn on_input_cancel(&self) {
        let mut inner = self.inner.borrow_mut();
        inner.input_action = None;
        close_input(&mut inner);
    }

    fn on_home_connect(&self) {
        let mut inner = self.inner.borrow_mut();
        open_facebook_auth(&mut inner);
    }

    fn on_home_sync(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.profile.connected {
            navigate_push(&mut inner, Screen::ProfileSync);
            start_sync_job(&mut inner);
        } else {
            open_facebook_auth(&mut inner);
        }
    }

    fn on_facebook_login(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.auth.is_configured() {
            inner.fb_error = "Facebook Login is not configured in this build.".to_string();
            update_fb_props(&mut inner);
            return;
        }
        if inner.fb_busy {
            return;
        }
        inner.fb_busy = true;
        inner.fb_error.clear();
        update_fb_props(&mut inner);
        inner.platform.start_facebook_login();
    }

    fn on_facebook_offline(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.settings.onboarding_done {
            inner.settings.onboarding_done = true;
            let _ = inner.storage.save_settings(&inner.settings);
        }
        navigate_root(&mut inner, Screen::Home);
        show_toast(&mut inner, "Demo mode ready. Your workspace works offline.");
    }

    fn on_copy_profile_id(&self) {
        let mut inner = self.inner.borrow_mut();
        let id = inner.profile.app_scoped_id.clone();
        if id.is_empty() {
            show_toast(&mut inner, "No app-scoped ID is available yet.");
            return;
        }
        match inner.platform.copy_to_clipboard(&id) {
            Ok(()) => show_toast(&mut inner, "App-scoped ID copied."),
            Err(error) => show_toast(&mut inner, error.message),
        }
    }

    fn on_sync_now(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.profile.connected {
            open_facebook_auth(&mut inner);
            return;
        }
        navigate_push(&mut inner, Screen::ProfileSync);
        start_sync_job(&mut inner);
    }

    fn on_disconnect_facebook(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.profile.connected && inner.profile.token_expires_at.is_none() {
            show_toast(&mut inner, "No Facebook account is connected.");
            return;
        }
        open_confirm(
            &mut inner,
            "Disconnect Facebook Account?",
            "FriendScope will remove the stored access token and stop synchronizing your profile. Cached profile details remain on this device until you clear them.",
            "Disconnect",
            true,
            ConfirmAction::DisconnectFacebook {
                from_privacy: false,
            },
        );
    }

    fn on_clear_profile_cache(&self) {
        let mut inner = self.inner.borrow_mut();
        open_confirm(
            &mut inner,
            "Clear cached profile data?",
            "The cached profile picture, name, app-scoped ID, and sync history will be removed from this device. Your Facebook connection stays active and can be synchronized again.",
            "Clear cache",
            true,
            ConfirmAction::ClearProfileCache {
                from_privacy: false,
            },
        );
    }

    fn on_open_facebook_auth(&self) {
        let mut inner = self.inner.borrow_mut();
        open_facebook_auth(&mut inner);
    }

    fn on_toggle_profile_pref(&self, key: SharedString, value: bool) {
        let mut inner = self.inner.borrow_mut();
        match key.as_str() {
            "show_id_home" => inner.settings.profile_show_id_on_home = value,
            "show_sync_home" => inner.settings.profile_show_sync_on_home = value,
            _ => return,
        }
        let _ = inner.storage.save_settings(&inner.settings);
        refresh_profile_props(&mut inner);
    }

    fn on_sync_start(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.sync_tracking && inner.sync_task.is_some() {
            return;
        }
        start_sync_job(&mut inner);
    }

    fn on_sync_cancel(&self) {
        let inner = self.inner.borrow_mut();
        if let Some(task_id) = inner.sync_task.clone() {
            if inner.engine.cancel(&task_id) {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_sync_status_text("Cancelling…".into());
            }
        }
    }

    fn on_sync_retry(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.profile.connected {
            start_sync_job(&mut inner);
        } else {
            open_facebook_auth(&mut inner);
        }
    }

    fn on_workspace_import(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_push(&mut inner, Screen::FileImport);
    }

    fn on_workspace_new_text(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_push(&mut inner, Screen::FileCreator);
    }

    fn on_dataset_preview(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let Some(dataset) = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == id.as_str())
            .cloned()
        else {
            show_toast(&mut inner, "That dataset is no longer available.");
            return;
        };
        let path = match inner.paths.dataset_path(&dataset.id) {
            Ok(path) => path,
            Err(error) => {
                show_toast(&mut inner, error.message);
                return;
            }
        };
        match preview_dataset(&path, 60, dataset.delimiter.as_char()) {
            Ok(preview) => {
                let mut lines = Vec::new();
                if preview.total_count == 0 {
                    lines.push("This dataset has no records.".to_string());
                } else {
                    if preview.total_count > preview.lines.len() as u64 {
                        lines.push(format!(
                            "Showing the first {} of {} records:",
                            format_count(preview.lines.len() as u64),
                            format_count(preview.total_count)
                        ));
                        lines.push(String::new());
                    }
                    for line in preview.lines {
                        if line.is_empty() {
                            lines.push("(empty line)".to_string());
                        } else {
                            lines.push(line);
                        }
                    }
                }
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_preview_title(dataset.name.clone().into());
                app.set_preview_text(lines.join("\n").into());
                app.set_preview_visible(true);
            }
            Err(error) => show_toast(&mut inner, error.message),
        }
    }

    fn on_dataset_rename(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let Some(dataset) = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == id.as_str())
            .cloned()
        else {
            show_toast(&mut inner, "That dataset is no longer available.");
            return;
        };
        let dataset_id = dataset.id.clone();
        inner.input_action = Some(InputAction::RenameDataset { dataset_id });
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        app.set_input_title("Rename dataset".into());
        app.set_input_hint(
            "Use a clear file name, including its extension, for example friends.txt. The matching extension is kept."
                .into(),
        );
        app.set_input_value(dataset.name.into());
        app.set_input_action("Rename".into());
        app.set_input_visible(true);
    }

    fn on_dataset_delete(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let Some(dataset) = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == id.as_str())
            .cloned()
        else {
            show_toast(&mut inner, "That dataset is no longer available.");
            return;
        };
        let message = format!(
            "\u{201c}{}\u{201d} and its {} will be permanently removed from this device. This cannot be undone.",
            dataset.name,
            format_records(dataset.record_count)
        );
        open_confirm(
            &mut inner,
            "Delete dataset?",
            &message,
            "Delete",
            true,
            ConfirmAction::DeleteDataset {
                dataset_id: dataset.id.clone(),
            },
        );
    }

    fn on_dataset_export(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        if !inner
            .datasets
            .iter()
            .any(|dataset| dataset.id == id.as_str())
        {
            show_toast(&mut inner, "That dataset is no longer available.");
            return;
        }
        inner.export_source_id = id.to_string();
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_export_error(String::new().into());
        update_export_source_props(&mut inner);
        navigate_push(&mut inner, Screen::FileExport);
    }

    fn on_choose_source(&self) {
        let mut inner = self.inner.borrow_mut();
        open_source_picker(&mut inner);
    }

    fn on_creator_preview(
        &self,
        text: SharedString,
        mode: i32,
        delimiter: i32,
        format: i32,
        name: SharedString,
    ) {
        let mut inner = self.inner.borrow_mut();
        let Some(request) =
            build_creator_request(text.as_str(), mode, delimiter, format, Some(&mut inner))
        else {
            return;
        };
        let delimiter_value = request.delimiter;
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        if !name.trim().is_empty() {
            if let Err(error) = validate_filename(name.as_str()) {
                app.set_creator_error(format!("File name: {}", error.message).into());
                app.set_creator_preview_visible(false);
                return;
            }
        }
        match parse_creator_input(&request.text, request.mode, delimiter_value) {
            Ok(records) => {
                let preview = render_creator_preview(&records, delimiter_value, 12);
                let shown = records.len().min(12);
                app.set_creator_error(String::new().into());
                app.set_creator_preview_text(preview.into());
                app.set_creator_preview_meta(
                    format!(
                        "{} · showing first {} · output format {}",
                        format_records(records.len() as u64),
                        shown,
                        request.format.label()
                    )
                    .into(),
                );
                app.set_creator_preview_visible(true);
            }
            Err(error) => {
                app.set_creator_error(error.message.into());
                app.set_creator_preview_visible(false);
                app.set_creator_preview_text(String::new().into());
                app.set_creator_preview_meta(String::new().into());
            }
        }
    }

    fn on_creator_save_workspace(
        &self,
        text: SharedString,
        mode: i32,
        delimiter: i32,
        format: i32,
        name: SharedString,
    ) {
        let mut inner = self.inner.borrow_mut();
        let Some(request) =
            build_creator_request(text.as_str(), mode, delimiter, format, Some(&mut inner))
        else {
            return;
        };
        let base_name = if name.trim().is_empty() {
            "friendscope-created".to_string()
        } else {
            match validate_filename(name.as_str()) {
                Ok(value) => value,
                Err(error) => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_creator_error(format!("File name: {}", error.message).into());
                    return;
                }
            }
        };
        let final_name = with_extension(&base_name, request.format.extension());
        let temp_path = inner.paths.temp_path("creator_ws");
        match create_dataset_file(&request, &temp_path) {
            Ok(outcome) => {
                let dataset_id = inner.paths.new_dataset_id();
                let final_path = match inner.paths.dataset_path(&dataset_id) {
                    Ok(path) => path,
                    Err(error) => {
                        let _ = fs::remove_file(&temp_path);
                        inner
                            .ui
                            .clone_strong()
                            .global::<App>()
                            .set_creator_error(error.message.into());
                        return;
                    }
                };
                if let Err(error) = fs::rename(&temp_path, &final_path) {
                    let _ = fs::remove_file(&temp_path);
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_creator_error(format!("Could not save the dataset: {error}").into());
                    return;
                }
                let dataset = Dataset {
                    id: dataset_id.clone(),
                    name: final_name.clone(),
                    format: request.format,
                    delimiter: request.delimiter,
                    size_bytes: outcome.bytes,
                    record_count: outcome.record_count,
                    has_names: outcome.has_names,
                    created_at: now_ms(),
                    source: "Created".to_string(),
                };
                if let Err(error) = inner.storage.insert_dataset(&dataset) {
                    let _ = fs::remove_file(&final_path);
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_creator_error(error.message.into());
                    return;
                }
                inner.tool_source_id = dataset_id;
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_error(String::new().into());
                refresh_datasets(&mut inner);
                navigate_root(&mut inner, Screen::Workspace);
                show_toast(&mut inner, format!("Added {} to workspace.", final_name));
            }
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_error(error.message.into());
            }
        }
    }

    fn on_creator_save_file(
        &self,
        text: SharedString,
        mode: i32,
        delimiter: i32,
        format: i32,
        name: SharedString,
    ) {
        let mut inner = self.inner.borrow_mut();
        let Some(request) =
            build_creator_request(text.as_str(), mode, delimiter, format, Some(&mut inner))
        else {
            return;
        };
        if let Err(error) = parse_creator_input(&request.text, request.mode, request.delimiter) {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_creator_error(error.message.into());
            return;
        }
        let base_name = if name.trim().is_empty() {
            "friendscope-created".to_string()
        } else {
            match validate_filename(name.as_str()) {
                Ok(value) => value,
                Err(error) => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_creator_error(format!("File name: {}", error.message).into());
                    return;
                }
            }
        };
        let final_name = with_extension(&base_name, request.format.extension());
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_creator_error(String::new().into());
        let request_id = next_request_id(&mut inner);
        let mime = request.format.mime();
        inner.pending = Some(PendingOp::CreatorExport {
            request_id,
            request,
            file_name: final_name.clone(),
        });
        inner
            .platform
            .create_document(request_id, &final_name, mime);
    }

    fn on_cleaner_preview(&self, trim: bool, remove_empty: bool, sort: bool) {
        let mut inner = self.inner.borrow_mut();
        let options = CleanerOptions {
            trim,
            remove_empty,
            sort,
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            let app_ui = inner.ui.clone_strong();
            let app = app_ui.global::<App>();
            app.set_cleaner_error("Import or create a dataset first.".into());
            app.set_cleaner_preview_visible(false);
            return;
        };
        match preview_clean(&path, &options, dataset.delimiter.as_char(), 12) {
            Ok(preview) => {
                let samples = if preview.samples.is_empty() {
                    "(No records remain after cleaning.)".to_string()
                } else {
                    preview.samples.join("\n")
                };
                let mut stats = format!(
                    "{} \u{2192} {} after cleaning · {} removed",
                    format_records(preview.total),
                    format_records(preview.kept),
                    duplicate_count_label(preview.removed_duplicates)
                );
                if preview.removed_empty > 0 {
                    stats.push_str(&format!(
                        " · {} removed",
                        empty_line_count_label(preview.removed_empty)
                    ));
                }
                inner.cleaner_state = Some((dataset.id.clone(), options));
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_cleaner_error(String::new().into());
                app.set_cleaner_stats(stats.into());
                app.set_cleaner_preview_text(samples.into());
                app.set_cleaner_preview_visible(true);
            }
            Err(error) => {
                inner.cleaner_state = None;
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_cleaner_error(error.message.into());
                app.set_cleaner_preview_visible(false);
            }
        }
    }

    fn on_cleaner_export(&self, trim: bool, remove_empty: bool, sort: bool) {
        let mut inner = self.inner.borrow_mut();
        let options = CleanerOptions {
            trim,
            remove_empty,
            sort,
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_cleaner_error("Import or create a dataset first.".into());
            return;
        };
        if let Err(error) = preview_clean(&path, &options, dataset.delimiter.as_char(), 1) {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_cleaner_error(error.message.into());
            return;
        }
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_cleaner_error(String::new().into());
        let stem = sanitize_segment(file_stem(&dataset.name), 40);
        let final_name = format!("{stem}-clean.{}", dataset.format.extension());
        let request_id = next_request_id(&mut inner);
        let mime = dataset.format.mime();
        inner.pending = Some(PendingOp::CleanerExport {
            request_id,
            dataset_id: dataset.id.clone(),
            options,
            file_name: final_name.clone(),
        });
        inner
            .platform
            .create_document(request_id, &final_name, mime);
    }

    fn on_cleaner_overwrite(&self, trim: bool, remove_empty: bool, sort: bool) {
        let mut inner = self.inner.borrow_mut();
        let options = CleanerOptions {
            trim,
            remove_empty,
            sort,
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_cleaner_error("Import or create a dataset first.".into());
            return;
        };
        match preview_clean(&path, &options, dataset.delimiter.as_char(), 1) {
            Ok(preview) => {
                let message = format!(
                    "\u{201c}{}\u{201d} will be replaced atomically with the cleaned result. {} become {}, with {} and {} removed. The previous content cannot be recovered after this step.",
                    dataset.name,
                    format_records(preview.total),
                    format_records(preview.kept),
                    duplicate_count_label(preview.removed_duplicates),
                    empty_line_count_label(preview.removed_empty)
                );
                open_confirm(
                    &mut inner,
                    "Overwrite source dataset?",
                    &message,
                    "Overwrite",
                    true,
                    ConfirmAction::OverwriteDataset {
                        dataset_id: dataset.id.clone(),
                        options,
                    },
                );
            }
            Err(error) => {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_cleaner_error(error.message.into());
            }
        }
    }

    fn on_filter_run(&self, mode: i32, include: bool, keywords: SharedString) {
        let mut inner = self.inner.borrow_mut();
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            set_filter_error(&mut inner, "Import or create a dataset first.");
            return;
        };
        let Some(filter_mode) = filter_mode_from_index(mode) else {
            set_filter_error(&mut inner, "Choose a valid match field.");
            return;
        };
        let raw_keywords =
            match friendscope_core::validation::parse_keywords(keywords.as_str(), MAX_KEYWORDS) {
                Ok(values) => values,
                Err(error) => {
                    set_filter_error(&mut inner, &error.message);
                    return;
                }
            };
        let criteria = match FilterCriteria::new(filter_mode, include, &raw_keywords) {
            Ok(value) => value,
            Err(error) => {
                set_filter_error(&mut inner, &error.message);
                return;
            }
        };
        match filter_preview(&path, &criteria, dataset.delimiter.as_char(), 8) {
            Ok(preview) => {
                inner.filter_state = Some(FilterState {
                    dataset_id: dataset.id.clone(),
                    criteria,
                });
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_filter_error(String::new().into());
                app.set_filter_ran(true);
                app.set_filter_matched_count(format_count(preview.matched).into());
                app.set_filter_unmatched_count(format_count(preview.unmatched).into());
                app.set_filter_has_matched(preview.matched > 0);
                app.set_filter_has_unmatched(preview.unmatched > 0);
                app.set_filter_preview_matched(
                    if preview.sample_matched.is_empty() {
                        "No records are included with these keywords.".to_string()
                    } else {
                        preview.sample_matched.join("\n")
                    }
                    .into(),
                );
                app.set_filter_preview_unmatched(
                    if preview.sample_unmatched.is_empty() {
                        "No records are excluded with these keywords.".to_string()
                    } else {
                        preview.sample_unmatched.join("\n")
                    }
                    .into(),
                );
            }
            Err(error) => {
                inner.filter_state = None;
                set_filter_error(&mut inner, &error.message);
            }
        }
    }

    fn on_filter_export(&self, side_index: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(state) = inner.filter_state.as_ref() else {
            show_toast(&mut inner, "Run a preview first.");
            return;
        };
        let dataset_id = state.dataset_id.clone();
        let criteria = state.criteria.clone();
        let Some(dataset) = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == dataset_id)
            .cloned()
        else {
            inner.filter_state = None;
            show_toast(&mut inner, "The source dataset is no longer available.");
            return;
        };
        let side = FilterSide::from_index(side_index);
        let stem = sanitize_segment(file_stem(&dataset.name), 40);
        let final_name = format!("{stem}-{}.{}", side.label(), dataset.format.extension());
        let request_id = next_request_id(&mut inner);
        let mime = dataset.format.mime();
        inner.pending = Some(PendingOp::FilterExport {
            request_id,
            dataset_id: dataset.id.clone(),
            criteria,
            side,
            format: dataset.format,
            file_name: final_name.clone(),
        });
        inner
            .platform
            .create_document(request_id, &final_name, mime);
    }

    fn on_filter_copy(&self, side_index: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(state) = inner.filter_state.as_ref() else {
            show_toast(&mut inner, "Run a preview first.");
            return;
        };
        let dataset = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == state.dataset_id)
            .cloned();
        let Some(dataset) = dataset else {
            show_toast(&mut inner, "The source dataset is no longer available.");
            return;
        };
        let Some(path) = inner.paths.dataset_path(&dataset.id).ok() else {
            show_toast(&mut inner, "The source dataset file is missing.");
            return;
        };
        let side = FilterSide::from_index(side_index);
        match copy_filtered(
            &path,
            &state.criteria,
            side,
            dataset.delimiter.as_char(),
            5000,
        ) {
            Ok(result) => {
                if result.count == 0 {
                    show_toast(&mut inner, "There are no records to copy.");
                    return;
                }
                if let Err(error) = inner.platform.copy_to_clipboard(&result.text) {
                    show_toast(&mut inner, error.message);
                    return;
                }
                let message = if result.truncated {
                    format!(
                        "Copied the first {} of {} records.",
                        format_count(result.count),
                        format_count(result.total_selected)
                    )
                } else {
                    format!("Copied {} to the clipboard.", format_records(result.count))
                };
                show_toast(&mut inner, message);
            }
            Err(error) => show_toast(&mut inner, error.message),
        }
    }

    fn on_idsep_preview(&self, ids: SharedString, format: i32) {
        let inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        let Some(format) = DataFormat::from_index(format) else {
            app.set_idsep_error("Choose a valid output format.".into());
            app.set_idsep_preview_visible(false);
            return;
        };
        let Some((_, path)) = current_tool_dataset(&inner) else {
            app.set_idsep_error("Import or create a dataset first.".into());
            app.set_idsep_preview_visible(false);
            return;
        };
        let ids = match friendscope_core::validation::parse_id_keywords(
            ids.as_str(),
            friendscope_filters::separators::MAX_SEPARATOR_IDS,
        ) {
            Ok(values) if !values.is_empty() => values,
            Ok(_) => {
                app.set_idsep_error("Add at least one ID to separate.".into());
                app.set_idsep_preview_visible(false);
                return;
            }
            Err(error) => {
                app.set_idsep_error(error.message.into());
                app.set_idsep_preview_visible(false);
                return;
            }
        };
        match plan_id_separation(&path, &ids) {
            Ok(plan) => {
                let matched: u64 = plan.groups.iter().map(|group| group.count).sum();
                let groups: Vec<GroupItem> = plan
                    .groups
                    .iter()
                    .map(|group| GroupItem {
                        name: group.id.clone().into(),
                        detail: format_records(group.count).into(),
                    })
                    .chain(std::iter::once(GroupItem {
                        name: "Unmatched records".into(),
                        detail: format_records(plan.unmatched).into(),
                    }))
                    .collect();
                app.set_idsep_error(String::new().into());
                app.set_idsep_summary(
                    format!(
                        "{} · {} matched across {} · {} unmatched · output {}",
                        format_records(plan.total),
                        format_records(matched),
                        format_files(plan.groups.len() as u64),
                        format_records(plan.unmatched),
                        format.label()
                    )
                    .into(),
                );
                app.set_idsep_groups(ModelRc::new(VecModel::from(groups)));
                app.set_idsep_preview_visible(true);
            }
            Err(error) => {
                app.set_idsep_error(error.message.into());
                app.set_idsep_preview_visible(false);
            }
        }
    }

    fn on_idsep_apply(&self, ids: SharedString, format: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(format) = DataFormat::from_index(format) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_idsep_error("Choose a valid output format.".into());
            return;
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_idsep_error("Import or create a dataset first.".into());
            return;
        };
        let ids = match friendscope_core::validation::parse_id_keywords(
            ids.as_str(),
            friendscope_filters::separators::MAX_SEPARATOR_IDS,
        ) {
            Ok(values) if !values.is_empty() => values,
            Ok(_) => {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_idsep_error("Add at least one ID to separate.".into());
                return;
            }
            Err(error) => {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_idsep_error(error.message.into());
                return;
            }
        };
        if let Err(error) = plan_id_separation(&path, &ids) {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_idsep_error(error.message.into());
            return;
        }
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_idsep_error(String::new().into());
        inner.directory_op = Some(DirectoryOp {
            dataset_id: dataset.id.clone(),
            kind: DirectoryTaskKind::IdSeparate { ids, format },
            handle: String::new(),
            folder_name: String::new(),
        });
        request_directory_pick(&mut inner);
    }

    fn on_namesep_preview(&self, names: SharedString, format: i32) {
        let inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        let Some(format) = DataFormat::from_index(format) else {
            app.set_namesep_error("Choose a valid output format.".into());
            app.set_namesep_preview_visible(false);
            return;
        };
        let Some((_dataset, path)) = current_tool_dataset(&inner) else {
            app.set_namesep_error("Import or create a dataset first.".into());
            app.set_namesep_preview_visible(false);
            return;
        };
        let names =
            match friendscope_core::validation::parse_name_keywords(names.as_str(), MAX_KEYWORDS) {
                Ok(values) if !values.is_empty() => values,
                Ok(_) => {
                    app.set_namesep_error("Add at least one name to match.".into());
                    app.set_namesep_preview_visible(false);
                    return;
                }
                Err(error) => {
                    app.set_namesep_error(error.message.into());
                    app.set_namesep_preview_visible(false);
                    return;
                }
            };
        match plan_name_separation(&path, &names) {
            Ok(plan) => {
                let groups = vec![
                    GroupItem {
                        name: "Matched records".into(),
                        detail: format_records(plan.matched).into(),
                    },
                    GroupItem {
                        name: "Unmatched records".into(),
                        detail: format_records(plan.unmatched).into(),
                    },
                    GroupItem {
                        name: "Missing name field".into(),
                        detail: format_records(plan.skipped).into(),
                    },
                ];
                app.set_namesep_error(String::new().into());
                app.set_namesep_summary(
                    format!(
                        "{} · {} matched · {} unmatched · {} missing a name · output {}",
                        format_records(plan.total),
                        format_records(plan.matched),
                        format_records(plan.unmatched),
                        format_records(plan.skipped),
                        format.label()
                    )
                    .into(),
                );
                app.set_namesep_groups(ModelRc::new(VecModel::from(groups)));
                app.set_namesep_preview_visible(true);
            }
            Err(error) => {
                app.set_namesep_error(error.message.into());
                app.set_namesep_preview_visible(false);
            }
        }
    }

    fn on_namesep_apply(&self, names: SharedString, format: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(format) = DataFormat::from_index(format) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_namesep_error("Choose a valid output format.".into());
            return;
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_namesep_error("Import or create a dataset first.".into());
            return;
        };
        let names =
            match friendscope_core::validation::parse_name_keywords(names.as_str(), MAX_KEYWORDS) {
                Ok(values) if !values.is_empty() => values,
                Ok(_) => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_namesep_error("Add at least one name to match.".into());
                    return;
                }
                Err(error) => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_namesep_error(error.message.into());
                    return;
                }
            };
        if let Err(error) = plan_name_separation(&path, &names) {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_namesep_error(error.message.into());
            return;
        }
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_namesep_error(String::new().into());
        inner.directory_op = Some(DirectoryOp {
            dataset_id: dataset.id.clone(),
            kind: DirectoryTaskKind::NameSeparate { names, format },
            handle: String::new(),
            folder_name: String::new(),
        });
        request_directory_pick(&mut inner);
    }

    fn on_divider_preview(&self, parts: SharedString, format: i32) {
        let inner = self.inner.borrow_mut();
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        let Some(format) = DataFormat::from_index(format) else {
            app.set_divider_error("Choose a valid output format.".into());
            app.set_divider_preview_visible(false);
            return;
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            app.set_divider_error("Import or create a dataset first.".into());
            app.set_divider_preview_visible(false);
            return;
        };
        let parts = match friendscope_core::validation::validate_parts(parts.as_str()) {
            Ok(value) => value,
            Err(error) => {
                app.set_divider_error(error.message.into());
                app.set_divider_preview_visible(false);
                return;
            }
        };
        match plan_divide(&path, parts, &dataset.name, format) {
            Ok(plan) => {
                let items: Vec<PartItem> = plan
                    .parts
                    .iter()
                    .map(|part| PartItem {
                        name: part.name.clone().into(),
                        count_label: format_records(part.count).into(),
                    })
                    .collect();
                app.set_divider_error(String::new().into());
                app.set_divider_summary(
                    format!(
                        "{} divided into {} balanced files · output {}",
                        format_records(plan.total),
                        format_files(plan.parts.len() as u64),
                        format.label()
                    )
                    .into(),
                );
                app.set_divider_parts(ModelRc::new(VecModel::from(items)));
                app.set_divider_preview_visible(true);
            }
            Err(error) => {
                app.set_divider_error(error.message.into());
                app.set_divider_preview_visible(false);
            }
        }
    }

    fn on_divider_apply(&self, parts: SharedString, format: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(format) = DataFormat::from_index(format) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_divider_error("Choose a valid output format.".into());
            return;
        };
        let Some((dataset, path)) = current_tool_dataset(&inner) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_divider_error("Import or create a dataset first.".into());
            return;
        };
        let parts = match friendscope_core::validation::validate_parts(parts.as_str()) {
            Ok(value) => value,
            Err(error) => {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_divider_error(error.message.into());
                return;
            }
        };
        if let Err(error) = plan_divide(&path, parts, &dataset.name, format) {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_divider_error(error.message.into());
            return;
        }
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_divider_error(String::new().into());
        inner.directory_op = Some(DirectoryOp {
            dataset_id: dataset.id.clone(),
            kind: DirectoryTaskKind::Divide { parts, format },
            handle: String::new(),
            folder_name: String::new(),
        });
        request_directory_pick(&mut inner);
    }

    fn on_import_pick(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.import_busy {
            show_toast(&mut inner, "An import is already running.");
            return;
        }
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_import_error(String::new().into());
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_import_success(false);
        let request_id = next_request_id(&mut inner);
        inner.pending = Some(PendingOp::Import { request_id });
        inner.platform.pick_file(request_id, &["*/*"]);
    }

    fn on_import_open_workspace(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_root(&mut inner, Screen::Workspace);
    }

    fn on_export_choose_source(&self) {
        let mut inner = self.inner.borrow_mut();
        open_source_picker(&mut inner);
    }

    fn on_export_start(&self, name: SharedString, format: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(format) = DataFormat::from_index(format) else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_export_error("Choose a valid output format.".into());
            return;
        };
        let Some(dataset) = inner
            .datasets
            .iter()
            .find(|dataset| dataset.id == inner.export_source_id)
            .cloned()
        else {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_export_error("Choose a dataset to export first.".into());
            return;
        };
        let base = if name.trim().is_empty() {
            file_stem(&dataset.name).to_string()
        } else {
            match validate_filename(name.as_str()) {
                Ok(value) => value,
                Err(error) => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_export_error(format!("File name: {}", error.message).into());
                    return;
                }
            }
        };
        let final_name = with_extension(&base, format.extension());
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_export_error(String::new().into());
        let request_id = next_request_id(&mut inner);
        let mime = format.mime();
        inner.pending = Some(PendingOp::DatasetExport {
            request_id,
            dataset_id: dataset.id.clone(),
            format,
            file_name: final_name.clone(),
        });
        inner
            .platform
            .create_document(request_id, &final_name, mime);
    }

    fn on_queue_cancel(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        if inner.engine.cancel(&id) {
            refresh_tasks(&mut inner, true);
        } else {
            show_toast(&mut inner, "That task is no longer running.");
        }
    }

    fn on_queue_open(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        inner.task_detail_id = Some(id.to_string());
        navigate_push(&mut inner, Screen::TaskDetails);
        refresh_task_detail(&mut inner);
    }

    fn on_queue_open_history(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_push(&mut inner, Screen::ActivityHistory);
        refresh_activity(&mut inner);
    }

    fn on_task_cancel(&self, id: SharedString) {
        let mut inner = self.inner.borrow_mut();
        if inner.engine.cancel(&id) {
            refresh_tasks(&mut inner, true);
            refresh_task_detail(&mut inner);
        }
    }

    fn on_task_open_queue(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_root(&mut inner, Screen::ProcessingQueue);
    }

    fn on_activity_filter_changed(&self, filter: i32) {
        let mut inner = self.inner.borrow_mut();
        let clamped = filter.clamp(0, 3);
        inner.activity_filter = match clamped {
            1 => Some(ActivityCategory::File),
            2 => Some(ActivityCategory::Sync),
            3 => Some(ActivityCategory::Account),
            _ => None,
        };
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_activity_filter(clamped);
        refresh_activity(&mut inner);
    }

    fn on_activity_clear(&self) {
        let mut inner = self.inner.borrow_mut();
        let entries = inner.storage.list_activity(None, 1).unwrap_or_default();
        if entries.is_empty() {
            show_toast(&mut inner, "Activity history is already empty.");
            return;
        }
        open_confirm(
            &mut inner,
            "Clear activity history?",
            "All recorded file, sync, and account events will be removed from this device. Datasets, tasks, and your profile are not affected.",
            "Clear history",
            true,
            ConfirmAction::ClearActivity,
        );
    }

    fn on_activity_open_queue(&self) {
        let mut inner = self.inner.borrow_mut();
        navigate_root(&mut inner, Screen::ProcessingQueue);
    }

    fn on_set_theme(&self, value: i32) {
        let mut inner = self.inner.borrow_mut();
        inner.settings.theme = ThemeMode::from_index(value);
        let _ = inner.storage.save_settings(&inner.settings);
        apply_theme(&mut inner);
        refresh_settings_props(&mut inner);
    }

    fn on_set_reduce_motion(&self, value: bool) {
        let mut inner = self.inner.borrow_mut();
        inner.settings.reduce_motion = value;
        let _ = inner.storage.save_settings(&inner.settings);
        apply_theme(&mut inner);
        refresh_settings_props(&mut inner);
    }

    fn on_set_default_format(&self, value: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(format) = DataFormat::from_index(value) else {
            return;
        };
        inner.settings.default_format = format;
        let _ = inner.storage.save_settings(&inner.settings);
        refresh_settings_props(&mut inner);
    }

    fn on_set_default_delimiter(&self, value: i32) {
        let mut inner = self.inner.borrow_mut();
        let Some(delimiter) = Delimiter::from_index(value) else {
            return;
        };
        inner.settings.default_delimiter = delimiter;
        let _ = inner.storage.save_settings(&inner.settings);
        refresh_settings_props(&mut inner);
    }

    fn on_set_setting(&self, key: SharedString, value: bool) {
        let mut inner = self.inner.borrow_mut();
        match key.as_str() {
            "trim_default" => inner.settings.trim_by_default = value,
            "remove_empty_default" => inner.settings.remove_empty_by_default = value,
            "show_ids_preview" => inner.settings.show_ids_in_previews = value,
            _ => return,
        }
        let _ = inner.storage.save_settings(&inner.settings);
        refresh_settings_props(&mut inner);
    }

    fn on_settings_clear_cache(&self) {
        let mut inner = self.inner.borrow_mut();
        open_confirm(
            &mut inner,
            "Clear temporary files?",
            "Temporary exports and cache files will be removed. Your datasets, tasks, settings, and profile stay untouched.",
            "Clear cache",
            false,
            ConfirmAction::ClearCache { from_privacy: false },
        );
    }

    fn on_settings_reset_data(&self) {
        let mut inner = self.inner.borrow_mut();
        open_reset_confirm(&mut inner);
    }

    fn on_privacy_clear_cache(&self) {
        let mut inner = self.inner.borrow_mut();
        open_confirm(
            &mut inner,
            "Clear temporary files?",
            "Temporary exports and cache files will be removed. Cached profile data is managed separately so your connection stays intact.",
            "Clear cache",
            false,
            ConfirmAction::ClearCache { from_privacy: true },
        );
    }

    fn on_privacy_disconnect(&self) {
        let mut inner = self.inner.borrow_mut();
        if !inner.profile.connected {
            show_toast(&mut inner, "No Facebook account is connected.");
            return;
        }
        open_confirm(
            &mut inner,
            "Disconnect Facebook Account?",
            "FriendScope will remove the stored access token and stop synchronizing your profile. Cached profile details remain on this device until you delete them.",
            "Disconnect",
            true,
            ConfirmAction::DisconnectFacebook { from_privacy: true },
        );
    }

    fn on_privacy_delete_profile(&self) {
        let mut inner = self.inner.borrow_mut();
        open_confirm(
            &mut inner,
            "Delete local profile cache?",
            "The cached profile picture, name, app-scoped ID, and sync history will be removed from this device. Your Facebook connection stays active and can be synchronized again.",
            "Delete cache",
            true,
            ConfirmAction::ClearProfileCache { from_privacy: true },
        );
    }

    fn on_privacy_remove_datasets(&self) {
        let mut inner = self.inner.borrow_mut();
        if inner.datasets.is_empty() {
            show_toast(&mut inner, "There are no datasets to remove.");
            return;
        }
        open_confirm(
            &mut inner,
            "Remove all datasets?",
            "Every imported and created dataset will be permanently deleted from this device. Task history is kept, but dataset files cannot be recovered.",
            "Remove all",
            true,
            ConfirmAction::RemoveAllDatasets,
        );
    }

    fn on_privacy_reset_app(&self) {
        let mut inner = self.inner.borrow_mut();
        open_reset_confirm(&mut inner);
    }

    fn on_about_licenses(&self) {
        let inner = self.inner.borrow_mut();
        let text = format!(
            "FriendScope {}\n\nRust application core and UI logic\nMIT License\n\nSlint 1.19.1 UI toolkit\nGPL-3.0-only or Slint royalty-free/software license\n\nSQLite via rusqlite 0.44 (bundled)\nSQLite is in the public domain\n\nreqwest 0.12 with rustls 0.23 and ring\nMIT / Apache-2.0 / ISC licensed components\n\nserde and serde_json\nMIT or Apache-2.0\n\nchrono 0.4\nMIT or Apache-2.0\n\ncsv 1.4\nMIT or Unlicense\n\nFacebook Android SDK 19.1.0\nFacebook Platform License\n\nInter typeface\nSIL Open Font License 1.1\n\nAndroidX and Kotlin runtime components\nApache-2.0\n\nFull license texts are included in the respective dependency distributions.",
            inner.app_version
        );
        let app_ui = inner.ui.clone_strong();
        let app = app_ui.global::<App>();
        app.set_preview_title("Open-source notices".into());
        app.set_preview_text(text.into());
        app.set_preview_visible(true);
    }
}

fn next_request_id(inner: &mut Inner) -> u64 {
    let id = inner.next_request_id;
    inner.next_request_id += 1;
    id
}

fn apply_theme(inner: &mut Inner) {
    let dark = match inner.settings.theme {
        ThemeMode::System => inner.system_dark,
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
    };
    let reduce = inner.settings.reduce_motion || inner.platform_reduce_motion;
    let theme = inner.ui.global::<Theme>();
    theme.set_dark(dark);
    theme.set_reduce_motion(reduce);
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_dark(dark);
    app.set_reduce_motion(reduce);
}

fn show_toast(inner: &mut Inner, message: impl Into<String>) {
    inner
        .ui
        .clone_strong()
        .global::<App>()
        .set_toast_text(message.into().into());
    inner.toast_until = Some(now_ms() + 2600);
}

fn open_confirm(
    inner: &mut Inner,
    title: &str,
    message: &str,
    action: &str,
    destructive: bool,
    confirm_action: ConfirmAction,
) {
    inner.confirm_action = Some(confirm_action);
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_confirm_title(title.into());
    app.set_confirm_message(message.into());
    app.set_confirm_action(action.into());
    app.set_confirm_destructive(destructive);
    app.set_confirm_visible(true);
}

fn hide_confirm(inner: &mut Inner) {
    inner
        .ui
        .clone_strong()
        .global::<App>()
        .set_confirm_visible(false);
}

fn close_input(inner: &mut Inner) {
    inner
        .ui
        .clone_strong()
        .global::<App>()
        .set_input_visible(false);
}

fn open_reset_confirm(inner: &mut Inner) {
    open_confirm(
        inner,
        "Reset application data?",
        "This permanently deletes all datasets, task history, activity, settings, cached profile data, the local account, and the stored Facebook access token. FriendScope returns to onboarding.",
        "Reset everything",
        true,
        ConfirmAction::ResetApp,
    );
}

fn filter_mode_from_index(index: i32) -> Option<FilterMode> {
    match index {
        0..=3 => Some(FilterMode::from_index(index)),
        _ => None,
    }
}

fn set_filter_error(inner: &mut Inner, message: &str) {
    inner.filter_state = None;
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_filter_error(message.into());
    app.set_filter_ran(false);
    app.set_filter_has_matched(false);
    app.set_filter_has_unmatched(false);
    app.set_filter_preview_matched(String::new().into());
    app.set_filter_preview_unmatched(String::new().into());
}

fn build_creator_request(
    text: &str,
    mode: i32,
    delimiter: i32,
    format: i32,
    inner: Option<&mut Inner>,
) -> Option<CreatorRequest> {
    let mode_value = match mode {
        0..=2 => CreatorMode::from_index(mode),
        _ => {
            if let Some(inner) = inner {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_error("Choose a valid entry mode.".into());
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_preview_visible(false);
            }
            return None;
        }
    };
    let delimiter_value = match Delimiter::from_index(delimiter) {
        Some(value) => value,
        None => {
            if let Some(inner) = inner {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_error("Choose a valid delimiter.".into());
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_preview_visible(false);
            }
            return None;
        }
    };
    let format_value = match DataFormat::from_index(format) {
        Some(value) => value,
        None => {
            if let Some(inner) = inner {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_error("Choose a valid output format.".into());
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_creator_preview_visible(false);
            }
            return None;
        }
    };
    Some(CreatorRequest {
        text: text.to_string(),
        mode: mode_value,
        delimiter: delimiter_value,
        format: format_value,
    })
}

fn finish_onboarding(inner: &mut Inner) {
    inner.settings.onboarding_done = true;
    let _ = inner.storage.save_settings(&inner.settings);
    navigate_root(inner, Screen::Home);
}

fn open_local_account(inner: &mut Inner) {
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_local_account_error(String::new().into());
    app.set_local_account_password(String::new().into());
    app.set_local_account_confirm(String::new().into());
    refresh_auth_props(inner);
    let account = friendscope_auth::local_account(inner.platform.as_ref())
        .ok()
        .flatten();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_local_account_form_username(
        account
            .as_ref()
            .map(|value| value.username.clone())
            .unwrap_or_default()
            .into(),
    );
    app.set_local_account_form_lock(
        account
            .as_ref()
            .map(|value| value.lock_enabled)
            .unwrap_or(false),
    );
    navigate_push(inner, Screen::LocalAccount);
}

fn refresh_auth_props(inner: &mut Inner) {
    let account = friendscope_auth::local_account(inner.platform.as_ref())
        .ok()
        .flatten();
    let connected = inner.profile.connected;
    let local_name = account
        .as_ref()
        .map(|value| value.username.clone())
        .unwrap_or_default();
    let has_local = account.is_some();
    let lock_enabled = account
        .as_ref()
        .map(|value| value.lock_enabled)
        .unwrap_or(false);
    let mode_label = match (has_local, connected) {
        (true, true) => "Local account + Facebook",
        (true, false) => "Local account",
        (false, true) => "Facebook connected",
        (false, false) => "Demo mode",
    };
    let local_summary = if has_local {
        format!(
            "Signed in locally as {} · Lock {}",
            local_name,
            if lock_enabled { "on" } else { "off" }
        )
    } else {
        "No local account · Demo mode active".to_string()
    };
    let facebook_summary = if connected {
        if inner.profile.name.is_empty() {
            "Connected to Facebook".to_string()
        } else {
            format!("Connected as {}", inner.profile.name)
        }
    } else if inner.auth.is_configured() {
        "Not connected".to_string()
    } else {
        "Not connected · Setup required".to_string()
    };
    let demo_summary = if !has_local && !connected {
        "Demo mode active · No account needed".to_string()
    } else {
        "Always available · No account needed".to_string()
    };
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_local_account_has(has_local);
    app.set_local_account_name(local_name.into());
    app.set_local_lock_enabled(lock_enabled);
    app.set_auth_mode_label(mode_label.into());
    app.set_settings_local_summary(local_summary.into());
    app.set_settings_facebook_summary(facebook_summary.into());
    app.set_settings_demo_summary(demo_summary.into());
    app.set_fb_configured(inner.auth.is_configured());
}

fn open_facebook_auth(inner: &mut Inner) {
    inner.fb_error.clear();
    update_fb_props(inner);
    navigate_push(inner, Screen::FacebookAuth);
}

fn update_fb_props(inner: &mut Inner) {
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_fb_configured(inner.auth.is_configured());
    app.set_fb_busy(inner.fb_busy);
    app.set_fb_error(inner.fb_error.clone().into());
}

fn duplicate_count_label(count: u64) -> String {
    if count == 1 {
        "1 duplicate".to_string()
    } else {
        format!("{} duplicates", format_count(count))
    }
}

fn empty_line_count_label(count: u64) -> String {
    if count == 1 {
        "1 empty line".to_string()
    } else {
        format!("{} empty lines", format_count(count))
    }
}

fn format_dataset_meta(dataset: &Dataset) -> String {
    format!(
        "{} · {} · {}",
        dataset.format.label(),
        format_records(dataset.record_count),
        format_bytes(dataset.size_bytes)
    )
}

fn format_dataset_detail(dataset: &Dataset) -> String {
    format!(
        "{} · Added {}",
        dataset.source,
        format_date(dataset.created_at)
    )
}

fn dataset_badge(dataset: &Dataset) -> &'static str {
    if dataset.has_names {
        "ID + Name"
    } else {
        "1 field"
    }
}

fn ensure_sources(inner: &mut Inner) {
    let valid_tool = inner
        .datasets
        .iter()
        .any(|dataset| dataset.id == inner.tool_source_id);
    if !valid_tool {
        inner.tool_source_id = inner
            .datasets
            .first()
            .map(|dataset| dataset.id.clone())
            .unwrap_or_default();
    }
    let valid_export = inner
        .datasets
        .iter()
        .any(|dataset| dataset.id == inner.export_source_id);
    if !valid_export {
        inner.export_source_id = inner
            .datasets
            .first()
            .map(|dataset| dataset.id.clone())
            .unwrap_or_default();
    }
}

fn refresh_datasets(inner: &mut Inner) {
    inner.datasets = inner.storage.list_datasets().unwrap_or_default();
    ensure_sources(inner);
    let items: Vec<DatasetItem> = inner
        .datasets
        .iter()
        .map(|dataset| DatasetItem {
            id: dataset.id.clone().into(),
            name: dataset.name.clone().into(),
            meta: format_dataset_meta(dataset).into(),
            detail: format_dataset_detail(dataset).into(),
            badge: dataset_badge(dataset).into(),
        })
        .collect();
    let total_records: u64 = inner
        .datasets
        .iter()
        .map(|dataset| dataset.record_count)
        .sum();
    let total_bytes: u64 = inner
        .datasets
        .iter()
        .map(|dataset| dataset.size_bytes)
        .sum();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_datasets(ModelRc::new(VecModel::from(items)));
    app.set_datasets_empty(inner.datasets.is_empty());
    app.set_workspace_summary(
        if inner.datasets.is_empty() {
            "No datasets yet · import a file or create one from text".to_string()
        } else {
            format!(
                "{} · {} · {}",
                format_files(inner.datasets.len() as u64),
                format_records(total_records),
                format_bytes(total_bytes)
            )
        }
        .into(),
    );
    update_tool_source_props(inner, false);
    update_export_source_props(inner);
}

fn current_tool_dataset(inner: &Inner) -> Option<(Dataset, PathBuf)> {
    let dataset = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == inner.tool_source_id)
        .cloned()?;
    let path = inner.paths.dataset_path(&dataset.id).ok()?;
    if !path.exists() {
        return None;
    }
    Some((dataset, path))
}

fn update_tool_source_props(inner: &mut Inner, reset_preview: bool) {
    let dataset = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == inner.tool_source_id)
        .cloned();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    match dataset {
        Some(dataset) => {
            app.set_tool_source_id(dataset.id.clone().into());
            app.set_tool_source_name(dataset.name.into());
            let meta = if dataset.has_names {
                format!(
                    "{} · {} · {} · ID + Name",
                    dataset.format.label(),
                    format_records(dataset.record_count),
                    dataset.delimiter.label()
                )
            } else {
                format!(
                    "{} · {} · 1 field",
                    dataset.format.label(),
                    format_records(dataset.record_count)
                )
            };
            app.set_tool_source_meta(meta.into());
            app.set_tool_source_empty(false);
        }
        None => {
            app.set_tool_source_id(String::new().into());
            app.set_tool_source_name("Choose a dataset".into());
            app.set_tool_source_meta("No dataset selected".into());
            app.set_tool_source_empty(true);
        }
    }
    if reset_preview {
        app.set_cleaner_preview_visible(false);
        app.set_cleaner_error(String::new().into());
        app.set_filter_ran(false);
        app.set_filter_error(String::new().into());
        app.set_idsep_preview_visible(false);
        app.set_idsep_error(String::new().into());
        app.set_namesep_preview_visible(false);
        app.set_namesep_error(String::new().into());
        app.set_divider_preview_visible(false);
        app.set_divider_error(String::new().into());
    }
}

fn update_export_source_props(inner: &mut Inner) {
    let dataset = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == inner.export_source_id)
        .cloned();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    match dataset {
        Some(dataset) => {
            app.set_export_source_id(dataset.id.clone().into());
            app.set_export_source_name(dataset.name.into());
            app.set_export_source_meta(
                format!(
                    "{} · {} · {}",
                    dataset.format.label(),
                    format_records(dataset.record_count),
                    format_bytes(dataset.size_bytes)
                )
                .into(),
            );
            app.set_export_has_source(true);
            app.set_export_default_format(dataset.format.index());
        }
        None => {
            app.set_export_source_id(String::new().into());
            app.set_export_source_name("Choose a dataset".into());
            app.set_export_source_meta("No dataset selected".into());
            app.set_export_has_source(false);
        }
    }
}

fn initials_for(name: &str) -> String {
    let words: Vec<&str> = name
        .split_whitespace()
        .filter(|word| !word.is_empty())
        .collect();
    if words.is_empty() {
        return "?".to_string();
    }
    let mut result = String::new();
    for word in words.iter().take(2) {
        if let Some(character) = word.chars().next() {
            result.extend(character.to_uppercase());
        }
    }
    if result.is_empty() {
        "?".to_string()
    } else {
        result
    }
}

fn refresh_profile_props(inner: &mut Inner) {
    inner.profile = inner.storage.load_profile().unwrap_or_default();
    let connected = inner.profile.connected;
    let has_data = inner.profile.has_profile_data();
    let local_account = friendscope_auth::local_account(inner.platform.as_ref())
        .ok()
        .flatten();
    let display_name = if !inner.profile.name.is_empty() {
        inner.profile.name.clone()
    } else if connected {
        "Facebook profile".to_string()
    } else if let Some(account) = &local_account {
        account.username.clone()
    } else {
        "Not connected".to_string()
    };
    let initials = if display_name == "Not connected" {
        "?".to_string()
    } else {
        initials_for(&display_name)
    };
    let status_label = if connected {
        "Connected"
    } else if local_account.is_some() {
        "Local account"
    } else {
        "Offline"
    };
    let last_sync = inner
        .profile
        .last_sync_at
        .map(format_timestamp)
        .unwrap_or_else(|| "Never".to_string());
    let mut has_avatar = false;
    if let Some(path) = &inner.profile.picture_path {
        if Path::new(path).exists() {
            if inner.avatar_loaded_path.as_deref() != Some(path.as_str()) {
                if let Ok(image) = Image::load_from_path(Path::new(path)) {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_profile_avatar(image);
                    has_avatar = true;
                    inner.avatar_loaded_path = Some(path.clone());
                } else {
                    inner.avatar_loaded_path = None;
                }
            } else {
                has_avatar = true;
            }
        } else {
            inner.avatar_loaded_path = None;
        }
    } else {
        inner.avatar_loaded_path = None;
    }
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_profile_connected(connected);
    app.set_profile_name(display_name.clone().into());
    app.set_profile_id(inner.profile.app_scoped_id.clone().into());
    app.set_profile_initials(initials.into());
    app.set_profile_status_label(status_label.into());
    app.set_profile_last_sync(last_sync.clone().into());
    app.set_profile_has_avatar(has_avatar);
    if !has_data && !connected {
        app.set_profile_id(String::new().into());
    }
    app.set_show_profile_id_on_home(inner.settings.profile_show_id_on_home);
    app.set_show_profile_sync_on_home(inner.settings.profile_show_sync_on_home);
    app.set_pref_show_id_on_home(inner.settings.profile_show_id_on_home);
    app.set_pref_show_sync_on_home(inner.settings.profile_show_sync_on_home);
    app.set_sync_last_time(last_sync.into());
    app.set_sync_needs_connect(!connected);
    app.set_privacy_token_state(
        if connected {
            "Keystore protected"
        } else {
            "Not connected"
        }
        .into(),
    );
    refresh_auth_props(inner);
}

fn refresh_sync_history(inner: &mut Inner) {
    let entries = inner.storage.list_sync_history(12).unwrap_or_default();
    let items: Vec<SyncHistoryItem> = entries
        .iter()
        .map(|entry| SyncHistoryItem {
            message: entry.message.clone().into(),
            time_label: format_timestamp(entry.at).into(),
            status_key: match entry.status {
                SyncStatus::Success => "success",
                SyncStatus::Failed => "failed",
                SyncStatus::Disconnected => "disconnected",
            }
            .into(),
        })
        .collect();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_sync_history_empty(items.is_empty());
    app.set_sync_history(ModelRc::new(VecModel::from(items)));
}

fn activity_items(entries: &[friendscope_core::ActivityEntry]) -> Vec<ActivityItem> {
    entries
        .iter()
        .map(|entry| ActivityItem {
            id: entry.id.to_string().into(),
            category_label: entry.category.label().into(),
            title: entry.title.clone().into(),
            detail: entry.detail.clone().into(),
            status_label: entry.status.label().into(),
            status_key: entry.status.as_str().into(),
            time_label: format_timestamp(entry.at).into(),
        })
        .collect()
}

fn refresh_home(inner: &mut Inner) {
    let hour = Local::now().hour();
    let greeting = if (5..12).contains(&hour) {
        "Good morning"
    } else if (12..18).contains(&hour) {
        "Good afternoon"
    } else if (18..23).contains(&hour) {
        "Good evening"
    } else {
        "Welcome back"
    };
    let summary = if inner.profile.connected {
        "Your private workspace is ready.".to_string()
    } else if let Ok(Some(account)) = friendscope_auth::local_account(inner.platform.as_ref()) {
        format!(
            "Local account · {}. Your workspace stays on this device.",
            account.username
        )
    } else {
        "Demo mode · Your local workspace is ready. Connect Facebook whenever you like.".to_string()
    };
    let tasks = inner.engine.tasks(300);
    let tasks_run = tasks
        .iter()
        .filter(|task| task.status.is_terminal())
        .count() as u64;
    let records_handled: u64 = tasks.iter().map(|task| task.success).sum();
    let recent = inner.storage.list_activity(None, 3).unwrap_or_default();
    let recent_items = activity_items(&recent);
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_home_greeting(greeting.into());
    app.set_home_summary(summary.into());
    app.set_home_stat_tasks(format_count(tasks_run).into());
    app.set_home_stat_records(format_count(records_handled).into());
    app.set_home_stat_datasets(format_count(inner.datasets.len() as u64).into());
    app.set_home_has_activity(!recent_items.is_empty());
    app.set_home_activity(ModelRc::new(VecModel::from(recent_items)));
}

fn refresh_activity(inner: &mut Inner) {
    let entries = inner
        .storage
        .list_activity(inner.activity_filter, 150)
        .unwrap_or_default();
    let items = activity_items(&entries);
    let total = inner
        .storage
        .list_activity(None, 500)
        .unwrap_or_default()
        .len();
    let summary = if items.is_empty() {
        "No activity yet".to_string()
    } else if inner.activity_filter.is_some() {
        format!(
            "{} shown · {} recorded in total",
            format_count(items.len() as u64),
            format_count(total as u64)
        )
    } else {
        format!(
            "{} recorded on this device",
            format_count(items.len() as u64)
        )
    };
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_activity_empty(items.is_empty());
    app.set_activity_summary(summary.into());
    app.set_activity(ModelRc::new(VecModel::from(items)));
}

fn refresh_settings_props(inner: &mut Inner) {
    let dataset_bytes = inner.paths.datasets_bytes();
    let cache_bytes = inner.paths.cache_bytes();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_settings_theme(inner.settings.theme.index());
    app.set_setting_reduce_motion(inner.settings.reduce_motion);
    app.set_settings_default_format(inner.settings.default_format.index());
    app.set_settings_default_delimiter(inner.settings.default_delimiter.index());
    app.set_setting_trim_default(inner.settings.trim_by_default);
    app.set_setting_remove_empty_default(inner.settings.remove_empty_by_default);
    app.set_setting_show_ids_preview(inner.settings.show_ids_in_previews);
    app.set_settings_storage_summary(
        format!(
            "{} · {} in datasets · {} in temporary and cache files",
            format_files(inner.datasets.len() as u64),
            format_bytes(dataset_bytes),
            format_bytes(cache_bytes)
        )
        .into(),
    );
    app.set_app_version(inner.app_version.clone().into());
    refresh_auth_props(inner);
}

fn refresh_privacy_props(inner: &mut Inner) {
    let dataset_bytes = inner.paths.datasets_bytes();
    let cache_bytes = inner.paths.cache_bytes();
    let sync_count = inner
        .storage
        .list_sync_history(500)
        .unwrap_or_default()
        .len();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_privacy_token_state(
        if inner.profile.connected {
            "Keystore protected"
        } else {
            "Not connected"
        }
        .into(),
    );
    app.set_privacy_dataset_summary(
        format!(
            "{} · {}",
            format_files(inner.datasets.len() as u64),
            format_bytes(dataset_bytes)
        )
        .into(),
    );
    app.set_privacy_cache_summary(format_bytes(cache_bytes).into());
    app.set_privacy_sync_summary(format!("{} entries", format_count(sync_count as u64)).into());
    app.set_privacy_storage_summary(format_bytes(dataset_bytes + cache_bytes).into());
}

fn refresh_about_props(inner: &mut Inner) {
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_about_version(inner.app_version.clone().into());
    app.set_about_engine("Slint 1.19.1 · Rust core".into());
    app.set_about_storage("SQLite (bundled) · private storage".into());
    app.set_about_facebook_state(
        if inner.auth.is_configured() {
            "Configured"
        } else {
            "Not configured · offline mode"
        }
        .into(),
    );
}

fn task_item(task: &TaskRecord, now: i64) -> TaskItem {
    TaskItem {
        id: task.id.clone().into(),
        title: task.title.clone().into(),
        kind_label: task.kind.label().into(),
        status_label: task.status.label().into(),
        status_key: task.status.as_str().into(),
        percent: task.percent as i32,
        progress_text: format_progress(task.processed, task.total).into(),
        counts_text: format!(
            "{} succeeded · {} skipped · {} errors",
            format_count(task.success),
            format_count(task.skipped),
            format_count(task.errors)
        )
        .into(),
        elapsed_text: format_duration(task.elapsed_ms(now)).into(),
        summary: task.summary.clone().into(),
        message: if task.message.is_empty() {
            task.status.label().to_string().into()
        } else {
            task.message.clone().into()
        },
        error_text: task.error.clone().unwrap_or_default().into(),
        is_active: task.status.is_active(),
        can_cancel: task.status.is_active() && !task.cancel_requested,
        created_label: format_relative(task.created_at, now).into(),
    }
}

fn task_signature(tasks: &[TaskRecord]) -> String {
    let mut signature = String::new();
    for task in tasks {
        signature.push_str(&format!(
            "{}|{}|{}|{}|{}|{}|{}|{}|{}|{};",
            task.id,
            task.status.as_str(),
            task.percent,
            task.processed,
            task.success,
            task.skipped,
            task.errors,
            task.message,
            task.summary,
            task.error.clone().unwrap_or_default()
        ));
    }
    signature
}

fn refresh_tasks(inner: &mut Inner, force: bool) -> bool {
    let tasks = inner.engine.tasks(100);
    let signature = task_signature(&tasks);
    if !force && signature == inner.task_signature {
        return false;
    }
    inner.task_signature = signature;
    let now = now_ms();
    let items: Vec<TaskItem> = tasks.iter().map(|task| task_item(task, now)).collect();
    let active = tasks.iter().filter(|task| task.status.is_active()).count();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_queue_empty(tasks.is_empty());
    app.set_queue_summary(
        if tasks.is_empty() {
            "No tasks yet".to_string()
        } else {
            format!(
                "{} active · {} recorded",
                active,
                format_count(tasks.len() as u64)
            )
        }
        .into(),
    );
    app.set_tasks(ModelRc::new(VecModel::from(items)));
    true
}

fn refresh_task_detail(inner: &mut Inner) {
    let Some(task_id) = inner.task_detail_id.clone() else {
        return;
    };
    let Some(task) = inner.engine.task(&task_id) else {
        return;
    };
    let now = now_ms();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_task_detail_id(task.id.clone().into());
    app.set_task_detail_title(task.title.clone().into());
    app.set_task_detail_kind(task.kind.label().into());
    app.set_task_detail_status(task.status.label().into());
    app.set_task_detail_status_key(task.status.as_str().into());
    app.set_task_detail_progress(task.percent as i32);
    app.set_task_detail_total(format_count(task.total).into());
    app.set_task_detail_processed(format_count(task.processed).into());
    app.set_task_detail_success(format_count(task.success).into());
    app.set_task_detail_skipped(format_count(task.skipped).into());
    app.set_task_detail_errors(format_count(task.errors).into());
    app.set_task_detail_elapsed(format_duration(task.elapsed_ms(now)).into());
    app.set_task_detail_created(format_timestamp(task.created_at).into());
    let detail_message =
        if task.status == TaskStatus::Completed && task.message == task.status.label() {
            "Finished successfully.".to_string()
        } else if task.status == TaskStatus::Cancelled && task.message == task.status.label() {
            "Cancelled before completion.".to_string()
        } else if task.message.is_empty() {
            task.status.label().to_string()
        } else {
            task.message.clone()
        };
    app.set_task_detail_message(detail_message.into());
    app.set_task_detail_error(task.error.clone().unwrap_or_default().into());
    app.set_task_detail_summary(task.summary.clone().into());
    app.set_task_detail_input(task.input_summary.clone().into());
    app.set_task_detail_output(task.output_summary.clone().into());
    app.set_task_detail_active(task.status.is_active());
    app.set_task_detail_can_cancel(task.status.is_active() && !task.cancel_requested);
}

fn navigate_push(inner: &mut Inner, screen: Screen) {
    if inner.current == screen {
        return;
    }
    if inner.current != Screen::Splash {
        inner.nav.push(inner.current);
    }
    inner.current = screen;
    inner
        .ui
        .clone_strong()
        .global::<App>()
        .set_current_screen(screen);
    on_enter(inner, screen);
}

fn navigate_root(inner: &mut Inner, screen: Screen) {
    inner.nav.clear();
    inner.current = screen;
    inner
        .ui
        .clone_strong()
        .global::<App>()
        .set_current_screen(screen);
    match screen {
        Screen::Home
        | Screen::ProfileDetails
        | Screen::Workspace
        | Screen::ProcessingQueue
        | Screen::Settings => inner.active_tab = screen,
        _ => {}
    }
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_confirm_visible(false);
    app.set_picker_visible(false);
    app.set_preview_visible(false);
    app.set_input_visible(false);
    on_enter(inner, screen);
}

fn go_back(inner: &mut Inner) {
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    if app.get_preview_visible() {
        app.set_preview_visible(false);
        inner.confirm_action = None;
        return;
    }
    if app.get_picker_visible() {
        app.set_picker_visible(false);
        return;
    }
    if app.get_input_visible() {
        inner.input_action = None;
        close_input(inner);
        return;
    }
    if app.get_confirm_visible() {
        inner.confirm_action = None;
        hide_confirm(inner);
        return;
    }
    if inner.current == Screen::LocalAccount {
        app.set_local_account_password(String::new().into());
        app.set_local_account_confirm(String::new().into());
        app.set_local_account_error(String::new().into());
    }
    if inner.current == Screen::AppLock {
        app.set_local_lock_password(String::new().into());
        app.set_local_account_error(String::new().into());
    }
    match inner.current {
        Screen::Splash => {}
        Screen::Onboarding => {
            if inner.onboarding_page > 0 {
                inner.onboarding_page -= 1;
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_onboarding_page(inner.onboarding_page);
            } else {
                inner.platform.finish_app();
            }
        }
        _ => {
            if let Some(previous) = inner.nav.pop() {
                inner.current = previous;
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_current_screen(previous);
                on_enter(inner, previous);
            } else {
                inner.platform.finish_app();
            }
        }
    }
}

fn on_enter(inner: &mut Inner, screen: Screen) {
    match screen {
        Screen::Splash => {}
        Screen::LocalAccount => {
            refresh_auth_props(inner);
        }
        Screen::AppLock => {
            let app_ui = inner.ui.clone_strong();
            let app = app_ui.global::<App>();
            app.set_local_account_error(String::new().into());
            app.set_local_lock_password(String::new().into());
            refresh_auth_props(inner);
        }
        Screen::Onboarding => {
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_onboarding_page(inner.onboarding_page);
        }
        Screen::Home => {
            refresh_profile_props(inner);
            refresh_home(inner);
        }
        Screen::FacebookAuth => {
            update_fb_props(inner);
        }
        Screen::ProfileSync => {
            refresh_profile_props(inner);
            refresh_task_detail(inner);
        }
        Screen::ProfileDetails => {
            refresh_profile_props(inner);
            refresh_sync_history(inner);
        }
        Screen::Workspace => {
            refresh_datasets(inner);
        }
        Screen::FileCreator => {
            update_tool_source_props(inner, false);
        }
        Screen::DuplicateCleaner
        | Screen::IdNameFilter
        | Screen::IdSeparator
        | Screen::NameSeparator
        | Screen::FileDivider => {
            refresh_datasets(inner);
            if current_tool_dataset(inner).is_none() {
                inner.cleaner_state = None;
                inner.filter_state = None;
            }
        }
        Screen::FileImport => {
            let app_ui = inner.ui.clone_strong();
            let app = app_ui.global::<App>();
            app.set_import_busy(inner.import_busy);
        }
        Screen::FileExport => {
            refresh_datasets(inner);
            update_export_source_props(inner);
        }
        Screen::ProcessingQueue => {
            refresh_tasks(inner, true);
        }
        Screen::TaskDetails => {
            refresh_task_detail(inner);
        }
        Screen::ActivityHistory => {
            refresh_activity(inner);
        }
        Screen::Settings => {
            refresh_settings_props(inner);
        }
        Screen::PrivacySecurity => {
            refresh_privacy_props(inner);
            refresh_profile_props(inner);
        }
        Screen::About => {
            refresh_about_props(inner);
        }
    }
}

fn open_source_picker(inner: &mut Inner) {
    inner.picker_purpose = if inner.current == Screen::FileExport {
        PickerPurpose::ExportSource
    } else {
        PickerPurpose::ToolSource
    };
    let items: Vec<PickerItem> = inner
        .datasets
        .iter()
        .map(|dataset| PickerItem {
            id: dataset.id.clone().into(),
            name: dataset.name.clone().into(),
            detail: format_dataset_meta(dataset).into(),
        })
        .collect();
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_picker_title("Choose a dataset".into());
    app.set_picker_items(ModelRc::new(VecModel::from(items)));
    app.set_picker_visible(true);
}

fn request_directory_pick(inner: &mut Inner) {
    let request_id = next_request_id(inner);
    inner.pending = Some(PendingOp::DirectoryPick { request_id });
    inner.platform.pick_directory(request_id);
}

fn tick(inner: &mut Inner) {
    let events = inner.platform.take_events();
    for event in events {
        match event {
            PlatformEvent::File(picked) => handle_file_event(inner, picked),
            PlatformEvent::Directory(picked) => handle_directory_event(inner, picked),
            PlatformEvent::Facebook(result) => handle_facebook_event(inner, result),
            PlatformEvent::BackRequested => go_back(inner),
            PlatformEvent::SystemThemeChanged(dark) => {
                inner.system_dark = dark;
                apply_theme(inner);
            }
        }
    }
    if let Some(until) = inner.toast_until {
        if now_ms() >= until {
            inner.toast_until = None;
            inner
                .ui
                .clone_strong()
                .global::<App>()
                .set_toast_text(String::new().into());
        }
    }
    let tasks_changed = refresh_tasks(inner, false);
    if tasks_changed {
        refresh_datasets(inner);
        if inner.current == Screen::Home {
            refresh_home(inner);
        }
        if inner.current == Screen::ActivityHistory {
            refresh_activity(inner);
        }
        if inner.current == Screen::Settings {
            refresh_settings_props(inner);
        }
        if inner.current == Screen::PrivacySecurity {
            refresh_privacy_props(inner);
        }
    }
    update_import_tracking(inner);
    update_sync_tracking(inner);
    if inner.current == Screen::TaskDetails {
        refresh_task_detail(inner);
    }
}

fn update_import_tracking(inner: &mut Inner) {
    let Some(task_id) = inner.import_task.clone() else {
        return;
    };
    let Some(task) = inner.engine.task(&task_id) else {
        return;
    };
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    if task.status.is_active() {
        inner.import_busy = true;
        app.set_import_busy(true);
        app.set_import_progress(task.percent as i32);
        app.set_import_status(
            if task.message.is_empty() {
                "Importing…".to_string()
            } else {
                task.message.clone()
            }
            .into(),
        );
        return;
    }
    inner.import_busy = false;
    inner.import_task = None;
    app.set_import_busy(false);
    app.set_import_progress(task.percent as i32);
    match task.status {
        TaskStatus::Completed => {
            let dataset = inner
                .import_dataset_id
                .take()
                .and_then(|id| inner.storage.get_dataset(&id).ok().flatten());
            if let Some(dataset) = dataset {
                inner.tool_source_id = dataset.id.clone();
                app.set_import_success(true);
                app.set_import_error(String::new().into());
                app.set_import_result_name(dataset.name.clone().into());
                app.set_import_result_meta(
                    format!(
                        "{} · {} · {}",
                        dataset.format.label(),
                        format_records(dataset.record_count),
                        format_bytes(dataset.size_bytes)
                    )
                    .into(),
                );
                show_toast(inner, "Import complete.");
            } else {
                app.set_import_success(false);
                app.set_import_error("The imported dataset could not be loaded.".into());
            }
        }
        TaskStatus::Cancelled => {
            inner.import_dataset_id = None;
            app.set_import_success(false);
            app.set_import_error("Import cancelled.".into());
        }
        _ => {
            inner.import_dataset_id = None;
            app.set_import_success(false);
            app.set_import_error(
                task.error
                    .clone()
                    .unwrap_or_else(|| "The import failed.".to_string())
                    .into(),
            );
        }
    }
    refresh_datasets(inner);
}

fn update_sync_tracking(inner: &mut Inner) {
    let Some(task_id) = inner.sync_task.clone() else {
        return;
    };
    if !inner.sync_tracking {
        return;
    }
    let Some(task) = inner.engine.task(&task_id) else {
        return;
    };
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    if task.status.is_active() {
        app.set_sync_running(true);
        app.set_sync_progress(task.percent as i32);
        app.set_sync_status_text(
            if task.message.is_empty() {
                "Synchronizing…".to_string()
            } else {
                task.message.clone()
            }
            .into(),
        );
        return;
    }
    inner.sync_tracking = false;
    app.set_sync_running(false);
    app.set_sync_progress(task.percent as i32);
    match task.status {
        TaskStatus::Completed => {
            app.set_sync_success(true);
            app.set_sync_error(String::new().into());
            app.set_sync_result(task.summary.clone().into());
            app.set_sync_status_text("Profile synchronized".into());
            refresh_profile_props(inner);
            refresh_sync_history(inner);
            refresh_home(inner);
            show_toast(inner, "Profile synchronized.");
        }
        TaskStatus::Cancelled => {
            app.set_sync_success(false);
            app.set_sync_error(String::new().into());
            app.set_sync_result(String::new().into());
            app.set_sync_status_text("Synchronization cancelled".into());
        }
        _ => {
            let message = task
                .error
                .clone()
                .unwrap_or_else(|| "Profile synchronization failed.".to_string());
            app.set_sync_success(false);
            app.set_sync_error(message.into());
            app.set_sync_result(String::new().into());
            app.set_sync_status_text("Synchronization failed".into());
            refresh_profile_props(inner);
            refresh_sync_history(inner);
        }
    }
    refresh_privacy_props(inner);
}

fn start_sync_job(inner: &mut Inner) {
    if inner.sync_tracking {
        return;
    }
    let token = inner.auth.access_token().ok().flatten();
    if token.is_none() {
        inner
            .ui
            .clone_strong()
            .global::<App>()
            .set_sync_status_text("Connect Facebook to synchronize".into());
        show_toast(inner, "Connect your Facebook account first.");
        open_facebook_auth(inner);
        return;
    }
    let auth = Arc::clone(&inner.auth);
    let spec = JobSpec {
        kind: TaskKind::ProfileSync,
        title: "Synchronize Facebook profile".to_string(),
        input_summary: "Meta Graph API · public_profile".to_string(),
        output_summary: "Private profile cache".to_string(),
        initial_total: 4,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let outcome = auth.sync_profile(&context, &cancel)?;
            Ok(JobOutcome {
                success: 1,
                skipped: if outcome.picture_skipped { 1 } else { 0 },
                errors: 0,
                summary: format!("Profile synchronized for {}.", outcome.profile.name),
            })
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.sync_task = Some(task_id);
    inner.sync_tracking = true;
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_sync_running(true);
    app.set_sync_progress(0);
    app.set_sync_success(false);
    app.set_sync_error(String::new().into());
    app.set_sync_result(String::new().into());
    app.set_sync_status_text("Starting synchronization…".into());
    refresh_tasks(inner, true);
}

fn handle_facebook_event(inner: &mut Inner, result: friendscope_core::FacebookLoginResult) {
    inner.fb_busy = false;
    match result.status {
        friendscope_core::PickStatus::Ok => {
            match inner
                .auth
                .handle_login_success(&result.access_token, result.expires_at_ms)
            {
                Ok(()) => {
                    inner.fb_error.clear();
                    update_fb_props(inner);
                    refresh_profile_props(inner);
                    inner.nav.clear();
                    inner.nav.push(Screen::ProfileDetails);
                    inner.current = Screen::ProfileSync;
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_current_screen(Screen::ProfileSync);
                    on_enter(inner, Screen::ProfileSync);
                    show_toast(inner, "Facebook account connected.");
                    start_sync_job(inner);
                }
                Err(error) => {
                    inner.fb_error = error.message;
                    update_fb_props(inner);
                }
            }
        }
        friendscope_core::PickStatus::Cancelled => {
            inner.fb_error = "Facebook login was cancelled.".to_string();
            update_fb_props(inner);
        }
        friendscope_core::PickStatus::Error => {
            inner.fb_error = if result.message.trim().is_empty() {
                "Facebook login could not be completed.".to_string()
            } else {
                result.message
            };
            update_fb_props(inner);
        }
    }
}

fn handle_file_event(inner: &mut Inner, picked: friendscope_core::PickedFile) {
    let Some(pending) = inner.pending.take() else {
        if picked.status == friendscope_core::PickStatus::Ok && picked.fd >= 0 {
            let _ = FdGuard::new(picked.fd);
        }
        return;
    };
    let expected_id = match &pending {
        PendingOp::Import { request_id }
        | PendingOp::CreatorExport { request_id, .. }
        | PendingOp::DatasetExport { request_id, .. }
        | PendingOp::CleanerExport { request_id, .. }
        | PendingOp::FilterExport { request_id, .. } => *request_id,
        PendingOp::DirectoryPick { .. } => return,
    };
    if picked.request_id != expected_id {
        if picked.status == friendscope_core::PickStatus::Ok && picked.fd >= 0 {
            let _ = FdGuard::new(picked.fd);
        }
        inner.pending = Some(pending);
        return;
    }
    match picked.status {
        friendscope_core::PickStatus::Cancelled => {
            if matches!(pending, PendingOp::Import { .. }) {
                inner
                    .ui
                    .clone_strong()
                    .global::<App>()
                    .set_import_busy(false);
            }
            show_toast(inner, "Selection cancelled.");
            return;
        }
        friendscope_core::PickStatus::Error => {
            match &pending {
                PendingOp::Import { .. } => {
                    inner.import_busy = false;
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_import_error("The selected file could not be opened.".into());
                }
                PendingOp::CreatorExport { .. } => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_creator_error("The destination could not be opened.".into());
                }
                PendingOp::DatasetExport { .. } => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_export_error("The destination could not be opened.".into());
                }
                PendingOp::CleanerExport { .. } => {
                    inner
                        .ui
                        .clone_strong()
                        .global::<App>()
                        .set_cleaner_error("The destination could not be opened.".into());
                }
                PendingOp::FilterExport { .. } => {
                    show_toast(inner, "The destination could not be opened.");
                }
                PendingOp::DirectoryPick { .. } => {}
            }
            return;
        }
        friendscope_core::PickStatus::Ok => {}
    }
    let fd = picked.fd;
    match pending {
        PendingOp::Import { .. } => submit_import_job(inner, fd, &picked.name, picked.size),
        PendingOp::CreatorExport {
            request, file_name, ..
        } => submit_creator_export_job(inner, fd, request, file_name),
        PendingOp::DatasetExport {
            dataset_id,
            format,
            file_name,
            ..
        } => submit_dataset_export_job(inner, fd, &dataset_id, format, &file_name),
        PendingOp::CleanerExport {
            dataset_id,
            options,
            file_name,
            ..
        } => submit_cleaner_export_job(inner, fd, &dataset_id, options, &file_name),
        PendingOp::FilterExport {
            dataset_id,
            criteria,
            side,
            format,
            file_name,
            ..
        } => submit_filter_export_job(inner, fd, &dataset_id, criteria, side, format, &file_name),
        PendingOp::DirectoryPick { .. } => {
            let _ = FdGuard::new(fd);
        }
    }
}

fn submit_import_job(inner: &mut Inner, fd: i32, raw_name: &str, raw_size: i64) {
    let dataset_id = inner.paths.new_dataset_id();
    let raw_temp = inner.paths.temp_path("import_raw");
    let jsonl_temp = inner.paths.temp_path("import_data");
    let display_name = raw_name.trim();
    let display_name = if display_name.is_empty() {
        "Imported file".to_string()
    } else {
        display_name.to_string()
    };
    let dataset_name = match validate_filename(&display_name) {
        Ok(value) => value,
        Err(_) => {
            let extension = DataFormat::from_extension(&display_name)
                .map(|format| format.extension())
                .unwrap_or("txt");
            format!(
                "{}.{}",
                sanitize_segment(file_stem(&display_name), 48),
                extension
            )
        }
    };
    let storage = Arc::clone(&inner.storage);
    let paths = inner.paths.clone();
    let id_for_job = dataset_id.clone();
    let raw_for_job = raw_temp.clone();
    let jsonl_for_job = jsonl_temp.clone();
    let name_for_job = dataset_name.clone();
    let display_for_job = display_name.clone();
    let known_size = if raw_size > 0 {
        Some(raw_size as u64)
    } else {
        None
    };
    let spec = JobSpec {
        kind: TaskKind::Import,
        title: format!("Import {}", display_name),
        input_summary: display_name.clone(),
        output_summary: "Private workspace dataset".to_string(),
        initial_total: known_size.unwrap_or(0),
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let fd_guard = FdGuard::new(fd);
            let result = (|| -> AppResult<JobOutcome> {
                let fd_value = fd_guard.take();
                copy_fd_to_file(fd_value, &raw_for_job, known_size, &context, &cancel)?;
                let imported = parse_external_file(
                    &raw_for_job,
                    &display_for_job,
                    &jsonl_for_job,
                    &context,
                    &cancel,
                )?;
                let final_path = paths.dataset_path(&id_for_job)?;
                fs::rename(&jsonl_for_job, &final_path).map_err(|error| {
                    AppError::io(format!("Could not store the imported dataset: {error}"))
                })?;
                let _ = fs::remove_file(&raw_for_job);
                let dataset = Dataset {
                    id: id_for_job,
                    name: name_for_job,
                    format: imported.format,
                    delimiter: imported.delimiter,
                    size_bytes: imported.size_bytes,
                    record_count: imported.record_count,
                    has_names: imported.has_names,
                    created_at: now_ms(),
                    source: "Imported".to_string(),
                };
                if let Err(error) = storage.insert_dataset(&dataset) {
                    let _ = fs::remove_file(&final_path);
                    return Err(error);
                }
                Ok(JobOutcome {
                    success: imported.record_count,
                    skipped: 0,
                    errors: 0,
                    summary: format!(
                        "Imported {} from {} ({}).",
                        format_records(imported.record_count),
                        display_for_job,
                        format_bytes(imported.size_bytes)
                    ),
                })
            })();
            if result.is_err() {
                let _ = fs::remove_file(&raw_for_job);
                let _ = fs::remove_file(&jsonl_for_job);
            }
            result
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.import_task = Some(task_id);
    inner.import_dataset_id = Some(dataset_id);
    inner.import_busy = true;
    let app_ui = inner.ui.clone_strong();
    let app = app_ui.global::<App>();
    app.set_import_busy(true);
    app.set_import_progress(0);
    app.set_import_success(false);
    app.set_import_error(String::new().into());
    app.set_import_status("Preparing import…".into());
    refresh_tasks(inner, true);
}

fn submit_creator_export_job(
    inner: &mut Inner,
    fd: i32,
    request: CreatorRequest,
    file_name: String,
) {
    let paths = inner.paths.clone();
    let name_for_job = file_name.clone();
    let spec = JobSpec {
        kind: TaskKind::CreateFile,
        title: format!("Save {}", file_name),
        input_summary: format!("Manual input · {}", request.mode.label()),
        output_summary: file_name.clone(),
        initial_total: 0,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let fd_guard = FdGuard::new(fd);
            let temp = paths.temp_path("creator_out");
            let result = (|| -> AppResult<JobOutcome> {
                context.set_message("Formatting output…");
                let (records, bytes, _has_names) = write_creator_export(&request, &temp)?;
                context.set_total(records.max(1));
                context.set_message("Writing file…");
                let fd_value = fd_guard.take();
                let written = copy_to_fd(fd_value, &temp, &context, &cancel)?;
                let _ = fs::remove_file(&temp);
                Ok(JobOutcome {
                    success: records,
                    skipped: 0,
                    errors: 0,
                    summary: format!(
                        "Saved {} to {} ({}).",
                        format_records(records),
                        name_for_job,
                        format_bytes(written.max(bytes))
                    ),
                })
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temp);
            }
            result
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn submit_dataset_export_job(
    inner: &mut Inner,
    fd: i32,
    dataset_id: &str,
    format: DataFormat,
    file_name: &str,
) {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == dataset_id)
        .cloned()
    else {
        let _ = FdGuard::new(fd);
        show_toast(inner, "The source dataset is no longer available.");
        return;
    };
    let paths = inner.paths.clone();
    let name_for_job = file_name.to_string();
    let spec = JobSpec {
        kind: TaskKind::ExportDataset,
        title: format!("Export {}", file_name),
        input_summary: dataset.name.clone(),
        output_summary: file_name.to_string(),
        initial_total: dataset.record_count,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let fd_guard = FdGuard::new(fd);
            let source = paths.dataset_path(&dataset.id)?;
            let temp = paths.temp_path("export_out");
            let result = (|| -> AppResult<JobOutcome> {
                let stats = export_dataset_to_file(
                    &source,
                    &temp,
                    format,
                    dataset.delimiter,
                    dataset.has_names,
                    true,
                    Some(dataset.record_count),
                    &context,
                    &cancel,
                )?;
                context.set_message("Writing file to the selected location…");
                let fd_value = fd_guard.take();
                let written = copy_to_fd(fd_value, &temp, &context, &cancel)?;
                let _ = fs::remove_file(&temp);
                Ok(JobOutcome {
                    success: stats.records,
                    skipped: 0,
                    errors: 0,
                    summary: format!(
                        "Exported {} to {} ({}).",
                        format_records(stats.records),
                        name_for_job,
                        format_bytes(written.max(stats.bytes))
                    ),
                })
            })();
            if result.is_err() {
                let _ = fs::remove_file(&temp);
            }
            result
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn submit_cleaner_export_job(
    inner: &mut Inner,
    fd: i32,
    dataset_id: &str,
    options: CleanerOptions,
    file_name: &str,
) {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == dataset_id)
        .cloned()
    else {
        let _ = FdGuard::new(fd);
        show_toast(inner, "The source dataset is no longer available.");
        return;
    };
    let paths = inner.paths.clone();
    let spec = JobSpec {
        kind: TaskKind::DuplicateClean,
        title: format!("Clean {}", dataset.name),
        input_summary: dataset.name.clone(),
        output_summary: file_name.to_string(),
        initial_total: dataset.record_count,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let fd_guard = FdGuard::new(fd);
            let source = paths.dataset_path(&dataset.id)?;
            let jsonl_temp = paths.temp_path("clean_jsonl");
            let out_temp = paths.temp_path("clean_out");
            let result = (|| -> AppResult<JobOutcome> {
                let stats = run_clean(
                    &source,
                    &jsonl_temp,
                    &options,
                    dataset.delimiter.as_char(),
                    &context,
                    &cancel,
                )?;
                let export = export_dataset_to_file(
                    &jsonl_temp,
                    &out_temp,
                    dataset.format,
                    dataset.delimiter,
                    dataset.has_names,
                    dataset.format == DataFormat::Csv,
                    Some(stats.kept),
                    &context,
                    &cancel,
                )?;
                context.set_message("Writing file to the selected location…");
                let fd_value = fd_guard.take();
                let written = copy_to_fd(fd_value, &out_temp, &context, &cancel)?;
                let _ = fs::remove_file(&jsonl_temp);
                let _ = fs::remove_file(&out_temp);
                let mut summary = format!(
                    "Cleaned {}: kept {} of {} · {} removed",
                    dataset.name,
                    format_count(stats.kept),
                    format_records(stats.total),
                    duplicate_count_label(stats.removed_duplicates)
                );
                if stats.removed_empty > 0 {
                    summary.push_str(&format!(
                        " · {} removed",
                        empty_line_count_label(stats.removed_empty)
                    ));
                }
                summary.push_str(&format!(
                    " · saved {}.",
                    format_bytes(written.max(export.bytes))
                ));
                Ok(JobOutcome {
                    success: stats.kept,
                    skipped: stats.removed_empty,
                    errors: 0,
                    summary,
                })
            })();
            if result.is_err() {
                let _ = fs::remove_file(&jsonl_temp);
                let _ = fs::remove_file(&out_temp);
            }
            result
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn submit_cleaner_overwrite_job(inner: &mut Inner, dataset_id: &str, options: CleanerOptions) {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == dataset_id)
        .cloned()
    else {
        show_toast(inner, "The source dataset is no longer available.");
        return;
    };
    let paths = inner.paths.clone();
    let storage = Arc::clone(&inner.storage);
    let spec = JobSpec {
        kind: TaskKind::DuplicateClean,
        title: format!("Overwrite {}", dataset.name),
        input_summary: dataset.name.clone(),
        output_summary: dataset.name.clone(),
        initial_total: dataset.record_count,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let source = paths.dataset_path(&dataset.id)?;
            let jsonl_temp = paths.temp_path("clean_overwrite");
            let result = (|| -> AppResult<JobOutcome> {
                let stats = run_clean(
                    &source,
                    &jsonl_temp,
                    &options,
                    dataset.delimiter.as_char(),
                    &context,
                    &cancel,
                )?;
                let final_path = paths.dataset_path(&dataset.id)?;
                fs::rename(&jsonl_temp, &final_path).map_err(|error| {
                    AppError::io(format!("Could not replace the dataset file: {error}"))
                })?;
                storage.update_dataset_after_clean(&dataset.id, stats.kept, stats.bytes)?;
                let mut summary = format!(
                    "Overwrote {}: kept {} of {} · {} removed",
                    dataset.name,
                    format_count(stats.kept),
                    format_records(stats.total),
                    duplicate_count_label(stats.removed_duplicates)
                );
                if stats.removed_empty > 0 {
                    summary.push_str(&format!(
                        " · {} removed",
                        empty_line_count_label(stats.removed_empty)
                    ));
                }
                summary.push('.');
                Ok(JobOutcome {
                    success: stats.kept,
                    skipped: stats.removed_empty,
                    errors: 0,
                    summary,
                })
            })();
            if result.is_err() {
                let _ = fs::remove_file(&jsonl_temp);
            }
            result
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn submit_filter_export_job(
    inner: &mut Inner,
    fd: i32,
    dataset_id: &str,
    criteria: FilterCriteria,
    side: FilterSide,
    format: DataFormat,
    file_name: &str,
) {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == dataset_id)
        .cloned()
    else {
        let _ = FdGuard::new(fd);
        show_toast(inner, "The source dataset is no longer available.");
        return;
    };
    let paths = inner.paths.clone();
    let name_for_job = file_name.to_string();
    let spec = JobSpec {
        kind: TaskKind::FilterExport,
        title: format!("Export filtered records to {}", file_name),
        input_summary: dataset.name.clone(),
        output_summary: file_name.to_string(),
        initial_total: dataset.record_count,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let source = paths.dataset_path(&dataset.id)?;
            let temp_dir = paths.tmp_dir();
            let fd_cell = RefCell::new(Some(FdGuard::new(fd)));
            let result = filter_run(
                &source,
                &criteria,
                side,
                format,
                dataset.delimiter,
                dataset.has_names,
                &dataset.name,
                &temp_dir,
                &context,
                &cancel,
                |_name, temp| {
                    let guard = fd_cell.borrow_mut().take();
                    if let Some(guard) = guard {
                        let fd_value = guard.take();
                        context.set_message("Writing file to the selected location…");
                        copy_to_fd(fd_value, temp, &context, &cancel)?;
                    }
                    Ok(())
                },
            )?;
            Ok(JobOutcome {
                success: result.written,
                skipped: 0,
                errors: 0,
                summary: format!(
                    "Exported {} of {} to {}.",
                    format_count(result.written),
                    format_records(result.total),
                    name_for_job
                ),
            })
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn planned_directory_names(inner: &Inner, op: &DirectoryOp) -> AppResult<Vec<String>> {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == op.dataset_id)
    else {
        return Err(AppError::not_found(
            "The source dataset is no longer available.",
        ));
    };
    match &op.kind {
        DirectoryTaskKind::IdSeparate { ids, format } => {
            planned_id_output_names(ids, &dataset.name, *format)
        }
        DirectoryTaskKind::NameSeparate { format, .. } => {
            Ok(planned_name_output_names(&dataset.name, *format))
        }
        DirectoryTaskKind::Divide { parts, format } => {
            planned_divider_names(*parts, &dataset.name, *format)
        }
    }
}

fn handle_directory_event(inner: &mut Inner, picked: friendscope_core::PickedDirectory) {
    let Some(PendingOp::DirectoryPick { request_id }) = inner.pending.take() else {
        return;
    };
    if picked.request_id != request_id {
        inner.pending = Some(PendingOp::DirectoryPick { request_id });
        return;
    }
    let Some(mut op) = inner.directory_op.take() else {
        return;
    };
    match picked.status {
        friendscope_core::PickStatus::Cancelled => {
            show_toast(inner, "Folder selection cancelled.");
        }
        friendscope_core::PickStatus::Error => {
            show_toast(inner, "The selected folder could not be opened.");
        }
        friendscope_core::PickStatus::Ok => {
            op.handle = picked.handle.clone();
            op.folder_name = if picked.name.trim().is_empty() {
                "Selected folder".to_string()
            } else {
                picked.name.clone()
            };
            let planned = match planned_directory_names(inner, &op) {
                Ok(names) => names,
                Err(error) => {
                    show_toast(inner, error.message);
                    return;
                }
            };
            let existing = inner
                .platform
                .list_directory(&picked.handle)
                .unwrap_or_default();
            let conflicts: Vec<String> = planned
                .into_iter()
                .filter(|name| existing.iter().any(|entry| entry == name))
                .collect();
            if conflicts.is_empty() {
                submit_directory_job(inner, op, false);
            } else {
                let list = conflicts
                    .iter()
                    .take(5)
                    .cloned()
                    .collect::<Vec<String>>()
                    .join(", ");
                let suffix = if conflicts.len() > 5 {
                    format!(" and {} more", conflicts.len() - 5)
                } else {
                    String::new()
                };
                let message = format!(
                    "{} already exist in \u{201c}{}\u{201d}: {}{}. Replace them with the new output?",
                    format_files(conflicts.len() as u64),
                    op.folder_name,
                    list,
                    suffix
                );
                open_confirm(
                    inner,
                    "Replace existing files?",
                    &message,
                    "Replace files",
                    true,
                    ConfirmAction::ReplaceDirectoryFiles { op },
                );
            }
        }
    }
}

fn submit_directory_job(inner: &mut Inner, op: DirectoryOp, replace: bool) {
    let Some(dataset) = inner
        .datasets
        .iter()
        .find(|dataset| dataset.id == op.dataset_id)
        .cloned()
    else {
        show_toast(inner, "The source dataset is no longer available.");
        return;
    };
    let paths = inner.paths.clone();
    let platform = Arc::clone(&inner.platform);
    let handle = op.handle.clone();
    let folder_name = op.folder_name.clone();
    let dataset_name = dataset.name.clone();
    let (kind, title, input_summary) = match &op.kind {
        DirectoryTaskKind::IdSeparate { .. } => (
            TaskKind::IdSeparate,
            format!("Separate {} by ID", dataset.name),
            dataset.name.clone(),
        ),
        DirectoryTaskKind::NameSeparate { .. } => (
            TaskKind::NameSeparate,
            format!("Separate {} by name", dataset.name),
            dataset.name.clone(),
        ),
        DirectoryTaskKind::Divide { parts, .. } => (
            TaskKind::Divide,
            format!("Divide {} into {} files", dataset.name, parts),
            dataset.name.clone(),
        ),
    };
    let kind_for_job = op.kind.clone();
    let spec = JobSpec {
        kind,
        title,
        input_summary,
        output_summary: format!("Folder · {}", folder_name),
        initial_total: dataset.record_count,
        run: Box::new(move |context| {
            let cancel = context.cancel_token();
            let source = paths.dataset_path(&dataset.id)?;
            let temp_dir = paths.tmp_dir();
            fs::create_dir_all(&temp_dir).map_err(|error| {
                AppError::io(format!("Could not prepare temporary storage: {error}"))
            })?;
            let mime = match &kind_for_job {
                DirectoryTaskKind::IdSeparate { format, .. }
                | DirectoryTaskKind::NameSeparate { format, .. }
                | DirectoryTaskKind::Divide { format, .. } => format.mime(),
            };
            let publish = |name: &str, temp: &Path| -> AppResult<()> {
                if cancel.is_cancelled() {
                    return Err(AppError::cancelled());
                }
                let child: ChildFile = platform
                    .create_child(&handle, name, mime, replace)
                    .map_err(|message| {
                        AppError::platform(format!(
                            "Could not save \u{201c}{name}\u{201d}: {message}"
                        ))
                    })?;
                let guard = FdGuard::new(child.fd);
                context.set_message("Writing files to the selected folder…");
                copy_to_fd(guard.take(), temp, &context, &cancel)?;
                Ok(())
            };
            match kind_for_job {
                DirectoryTaskKind::IdSeparate { ids, format } => {
                    let stats = run_id_separation(
                        &source,
                        &ids,
                        format,
                        dataset.delimiter,
                        dataset.has_names,
                        &dataset_name,
                        &temp_dir,
                        &context,
                        &cancel,
                        publish,
                    )?;
                    Ok(JobOutcome {
                        success: stats.total,
                        skipped: 0,
                        errors: 0,
                        summary: format!(
                            "Saved {} across {} in {}.",
                            format_records(stats.total),
                            format_files(stats.files.len() as u64),
                            folder_name
                        ),
                    })
                }
                DirectoryTaskKind::NameSeparate { names, format } => {
                    let stats = run_name_separation(
                        &source,
                        &names,
                        format,
                        dataset.delimiter,
                        dataset.has_names,
                        &dataset_name,
                        &temp_dir,
                        &context,
                        &cancel,
                        publish,
                    )?;
                    Ok(JobOutcome {
                        success: stats.total,
                        skipped: stats.skipped,
                        errors: 0,
                        summary: format!(
                            "Saved {} across {} · {} matched · {} unmatched · {} missing a name.",
                            format_records(stats.total),
                            format_files(stats.files.len() as u64),
                            format_records(stats.matched),
                            format_records(stats.unmatched),
                            format_records(stats.skipped)
                        ),
                    })
                }
                DirectoryTaskKind::Divide { parts, format } => {
                    let plan = plan_divide(&source, parts, &dataset_name, format)?;
                    let stats = run_divide(
                        &source,
                        &plan,
                        format,
                        dataset.delimiter,
                        dataset.has_names,
                        &temp_dir,
                        &context,
                        &cancel,
                        publish,
                    )?;
                    Ok(JobOutcome {
                        success: stats.total,
                        skipped: 0,
                        errors: 0,
                        summary: format!(
                            "Divided {} into {} balanced files in {}.",
                            format_records(stats.total),
                            format_files(stats.files.len() as u64),
                            folder_name
                        ),
                    })
                }
            }
        }),
    };
    let task_id = inner.engine.submit(spec);
    inner.task_detail_id = Some(task_id);
    navigate_push(inner, Screen::TaskDetails);
    refresh_task_detail(inner);
}

fn execute_confirm(inner: &mut Inner, action: ConfirmAction) {
    match action {
        ConfirmAction::DisconnectFacebook { from_privacy } => match inner.auth.disconnect() {
            Ok(()) => {
                refresh_profile_props(inner);
                refresh_sync_history(inner);
                refresh_home(inner);
                refresh_privacy_props(inner);
                let app_ui = inner.ui.clone_strong();
                let app = app_ui.global::<App>();
                app.set_sync_success(false);
                app.set_sync_error(String::new().into());
                app.set_sync_result(String::new().into());
                app.set_sync_status_text("Connect Facebook to synchronize".into());
                app.set_sync_needs_connect(true);
                show_toast(inner, "Facebook account disconnected.");
                if !from_privacy && inner.current == Screen::ProfileSync {
                    go_back(inner);
                }
            }
            Err(error) => show_toast(inner, error.message),
        },
        ConfirmAction::ClearProfileCache { from_privacy } => {
            match inner.auth.clear_cached_profile() {
                Ok(_) => {
                    refresh_profile_props(inner);
                    refresh_sync_history(inner);
                    refresh_home(inner);
                    refresh_privacy_props(inner);
                    if from_privacy {
                        refresh_settings_props(inner);
                    }
                    show_toast(inner, "Cached profile data cleared.");
                }
                Err(error) => show_toast(inner, error.message),
            }
        }
        ConfirmAction::DeleteDataset { dataset_id } => {
            let name = inner
                .datasets
                .iter()
                .find(|dataset| dataset.id == dataset_id)
                .map(|dataset| dataset.name.clone())
                .unwrap_or_else(|| "Dataset".to_string());
            if let Ok(path) = inner.paths.dataset_path(&dataset_id) {
                let _ = fs::remove_file(path);
            }
            if let Err(error) = inner.storage.delete_dataset(&dataset_id) {
                show_toast(inner, error.message);
                return;
            }
            if inner.tool_source_id == dataset_id {
                inner.tool_source_id.clear();
            }
            if inner.export_source_id == dataset_id {
                inner.export_source_id.clear();
            }
            refresh_datasets(inner);
            refresh_privacy_props(inner);
            show_toast(inner, format!("Deleted {name}."));
        }
        ConfirmAction::OverwriteDataset {
            dataset_id,
            options,
        } => {
            submit_cleaner_overwrite_job(inner, &dataset_id, options);
        }
        ConfirmAction::RemoveAllDatasets => {
            let datasets = inner.storage.list_datasets().unwrap_or_default();
            for dataset in &datasets {
                if let Ok(path) = inner.paths.dataset_path(&dataset.id) {
                    let _ = fs::remove_file(path);
                }
                let _ = inner.storage.delete_dataset(&dataset.id);
            }
            inner.tool_source_id.clear();
            inner.export_source_id.clear();
            inner.filter_state = None;
            inner.cleaner_state = None;
            refresh_datasets(inner);
            refresh_privacy_props(inner);
            refresh_settings_props(inner);
            show_toast(inner, "All datasets removed.");
        }
        ConfirmAction::RemoveLocalAccount => {
            match friendscope_auth::remove_local_account(
                inner.platform.as_ref(),
                inner.storage.as_ref(),
            ) {
                Ok(()) => {
                    let app_ui = inner.ui.clone_strong();
                    let app = app_ui.global::<App>();
                    app.set_local_account_form_username(String::new().into());
                    app.set_local_account_password(String::new().into());
                    app.set_local_account_confirm(String::new().into());
                    app.set_local_account_form_lock(false);
                    app.set_local_lock_password(String::new().into());
                    refresh_auth_props(inner);
                    refresh_settings_props(inner);
                    refresh_profile_props(inner);
                    refresh_activity(inner);
                    show_toast(inner, "Local account removed.");
                }
                Err(error) => show_toast(inner, error.message),
            }
        }
        ConfirmAction::ResetApp => {
            let _ = friendscope_auth::remove_local_account(
                inner.platform.as_ref(),
                inner.storage.as_ref(),
            );
            let _ = inner.platform.secure_delete(friendscope_auth::TOKEN_KEY);
            inner.platform.facebook_logout();
            let _ = inner.storage.reset_all();
            if let Ok(path) = inner.paths.dataset_path("placeholder") {
                if let Some(directory) = path.parent() {
                    let _ = friendscope_core::paths::remove_directory_contents(directory);
                }
            }
            let _ = inner.paths.clean_cache();
            inner.settings = Settings::default();
            inner.profile = Profile::default();
            inner.datasets.clear();
            inner.filter_state = None;
            inner.cleaner_state = None;
            inner.task_detail_id = None;
            inner.sync_task = None;
            inner.sync_tracking = false;
            inner.import_task = None;
            inner.import_dataset_id = None;
            inner.import_busy = false;
            inner.tool_source_id.clear();
            inner.export_source_id.clear();
            inner.avatar_loaded_path = None;
            inner.nav.clear();
            inner.onboarding_page = 0;
            inner.activity_filter = None;
            apply_theme(inner);
            refresh_settings_props(inner);
            refresh_datasets(inner);
            refresh_profile_props(inner);
            refresh_sync_history(inner);
            refresh_home(inner);
            refresh_tasks(inner, true);
            refresh_activity(inner);
            refresh_privacy_props(inner);
            refresh_about_props(inner);
            let app_ui = inner.ui.clone_strong();
            let app = app_ui.global::<App>();
            app.set_profile_has_avatar(false);
            app.set_activity_filter(0);
            app.set_sync_success(false);
            app.set_sync_error(String::new().into());
            app.set_sync_result(String::new().into());
            app.set_sync_status_text("Connect Facebook to synchronize".into());
            app.set_sync_needs_connect(true);
            app.set_import_success(false);
            app.set_import_error(String::new().into());
            app.set_import_busy(false);
            app.set_import_status(String::new().into());
            app.set_creator_error(String::new().into());
            app.set_creator_preview_visible(false);
            app.set_cleaner_preview_visible(false);
            app.set_filter_ran(false);
            app.set_idsep_preview_visible(false);
            app.set_namesep_preview_visible(false);
            app.set_divider_preview_visible(false);
            inner.current = Screen::Onboarding;
            app.set_onboarding_page(0);
            app.set_current_screen(Screen::Onboarding);
            show_toast(inner, "Application data reset.");
        }
        ConfirmAction::ClearActivity => match inner.storage.clear_activity() {
            Ok(()) => {
                refresh_activity(inner);
                refresh_home(inner);
                show_toast(inner, "Activity history cleared.");
            }
            Err(error) => show_toast(inner, error.message),
        },
        ConfirmAction::ClearCache { from_privacy } => match inner.paths.clean_cache() {
            Ok(_) => {
                refresh_settings_props(inner);
                refresh_privacy_props(inner);
                if from_privacy {
                    refresh_privacy_props(inner);
                }
                show_toast(inner, "Temporary files cleared.");
            }
            Err(error) => show_toast(inner, error.message),
        },
        ConfirmAction::ReplaceDirectoryFiles { op } => {
            submit_directory_job(inner, op, true);
        }
    }
}
