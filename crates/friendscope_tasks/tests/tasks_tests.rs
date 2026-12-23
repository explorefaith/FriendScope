use friendscope_core::{
    ActivityCategory, ActivityStatus, AppError, CancelToken, ProgressSink, TaskKind, TaskRecord,
    TaskStatus,
};
use friendscope_tasks::{JobContext, JobOutcome, JobSpec, TaskEngine, TaskRepository};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

type ActivityRecord = (ActivityCategory, String, ActivityStatus, Option<String>);

struct MemoryRepository {
    tasks: Mutex<Vec<TaskRecord>>,
    activities: Mutex<Vec<ActivityRecord>>,
}

impl MemoryRepository {
    fn new() -> Self {
        Self {
            tasks: Mutex::new(Vec::new()),
            activities: Mutex::new(Vec::new()),
        }
    }
}

impl TaskRepository for MemoryRepository {
    fn upsert_task(&self, task: &TaskRecord) {
        let mut tasks = self.tasks.lock().unwrap();
        if let Some(existing) = tasks.iter_mut().find(|entry| entry.id == task.id) {
            *existing = task.clone();
        } else {
            tasks.push(task.clone());
        }
    }

    fn add_activity(
        &self,
        category: ActivityCategory,
        title: &str,
        _detail: &str,
        status: ActivityStatus,
        task_id: Option<&str>,
    ) {
        self.activities.lock().unwrap().push((
            category,
            title.to_string(),
            status,
            task_id.map(str::to_string),
        ));
    }
}

fn spec(
    kind: TaskKind,
    run: impl FnOnce(JobContext) -> friendscope_core::AppResult<JobOutcome> + Send + 'static,
) -> JobSpec {
    JobSpec {
        kind,
        title: "Test task".to_string(),
        input_summary: "input".to_string(),
        output_summary: "output".to_string(),
        initial_total: 0,
        run: Box::new(run),
    }
}

fn wait_terminal(engine: &TaskEngine, id: &str) -> TaskRecord {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(task) = engine.task(id) {
            if task.status.is_terminal() {
                return task;
            }
        }
        assert!(Instant::now() < deadline, "task did not finish in time");
        std::thread::sleep(Duration::from_millis(10));
    }
}

#[test]
fn engine_completes_job_reports_progress_and_persists_activity() {
    let repository = Arc::new(MemoryRepository::new());
    let engine = TaskEngine::new(1, Some(repository.clone()), Vec::new());
    let id = engine.submit(spec(TaskKind::Divide, |context| {
        context.set_total(10);
        context.set_message("Working…");
        for index in 0..10 {
            context.report(index + 1, index + 1, 0, 0);
        }
        Ok(JobOutcome {
            success: 10,
            skipped: 1,
            errors: 0,
            summary: "Divided".to_string(),
        })
    }));
    let task = wait_terminal(&engine, &id);
    assert_eq!(task.status, TaskStatus::Completed);
    assert_eq!(task.total, 10);
    assert_eq!(task.processed, 10);
    assert_eq!(task.success, 10);
    assert_eq!(task.skipped, 1);
    assert_eq!(task.percent, 100);
    assert_eq!(task.summary, "Divided");
    assert!(task.started_at.is_some());
    assert!(task.finished_at.is_some());
    assert!(repository
        .tasks
        .lock()
        .unwrap()
        .iter()
        .any(|entry| entry.id == id));
    let activities = repository.activities.lock().unwrap();
    assert_eq!(activities.len(), 1);
    assert_eq!(activities[0].0, ActivityCategory::File);
    assert_eq!(activities[0].2, ActivityStatus::Success);
    engine.shutdown();
}

#[test]
fn engine_records_failure_and_panic_without_dropping_states() {
    let engine = TaskEngine::new(2, None, Vec::new());
    let failed = engine.submit(spec(TaskKind::FilterExport, |context| {
        context.report(1, 1, 0, 0);
        Err(AppError::io("disk full"))
    }));
    let task = wait_terminal(&engine, &failed);
    assert_eq!(task.status, TaskStatus::Failed);
    assert_eq!(task.success, 1);
    assert_eq!(task.errors, 1);
    assert_eq!(task.error.as_deref(), Some("disk full"));
    let panicked = engine.submit(spec(TaskKind::Import, |_context| {
        panic!("boom");
    }));
    let task = wait_terminal(&engine, &panicked);
    assert_eq!(task.status, TaskStatus::Failed);
    assert_eq!(task.errors, 1);
    assert_eq!(
        task.error.as_deref(),
        Some("The task stopped unexpectedly.")
    );
    assert_eq!(engine.active_count(), 0);
    engine.shutdown();
}

#[test]
fn engine_cancels_queued_and_running_jobs() {
    let engine = TaskEngine::new(1, None, Vec::new());
    let release = Arc::new((Mutex::new(false), Condvar::new()));
    let release_for_job = release.clone();
    let running = engine.submit(spec(TaskKind::DuplicateClean, move |context| {
        let (lock, condvar) = &*release_for_job;
        let mut guard = lock.lock().unwrap();
        while !*guard {
            let (next, _) = condvar
                .wait_timeout(guard, Duration::from_millis(20))
                .unwrap();
            guard = next;
            if context.is_cancelled() {
                context.cancel_token().check()?;
            }
        }
        Ok(JobOutcome {
            success: 0,
            skipped: 0,
            errors: 0,
            summary: String::new(),
        })
    }));
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if engine
            .task(&running)
            .map(|task| task.status == TaskStatus::Running)
            .unwrap_or(false)
        {
            break;
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(10));
    }
    let queued = engine.submit(spec(TaskKind::ExportDataset, |_context| {
        Ok(JobOutcome {
            success: 1,
            skipped: 0,
            errors: 0,
            summary: String::new(),
        })
    }));
    assert!(engine.cancel(&queued));
    let cancelled = engine.task(&queued).unwrap();
    assert_eq!(cancelled.status, TaskStatus::Cancelled);
    assert_eq!(cancelled.summary, "Cancelled before starting.");
    assert!(engine.cancel(&running));
    let task = wait_terminal(&engine, &running);
    assert_eq!(task.status, TaskStatus::Cancelled);
    assert!(task.cancel_requested);
    assert!(!engine.cancel(&running));
    assert!(!engine.cancel("missing"));
    {
        let (lock, condvar) = &*release;
        *lock.lock().unwrap() = true;
        condvar.notify_all();
    }
    engine.shutdown();
}

#[test]
fn engine_exposes_persisted_history_sorted_and_limited() {
    let mut persisted = Vec::new();
    for index in 0..5 {
        persisted.push(TaskRecord {
            id: format!("task_old_{index}"),
            kind: TaskKind::Import,
            title: format!("Old {index}"),
            status: TaskStatus::Completed,
            total: 1,
            processed: 1,
            success: 1,
            skipped: 0,
            errors: 0,
            percent: 100,
            message: "Completed".to_string(),
            error: None,
            summary: "Completed".to_string(),
            input_summary: String::new(),
            output_summary: String::new(),
            created_at: 100 + index as i64,
            started_at: Some(100),
            finished_at: Some(101),
            cancel_requested: false,
        });
    }
    let engine = TaskEngine::new(1, None, persisted);
    let all = engine.tasks(10);
    assert_eq!(all.len(), 5);
    assert_eq!(all[0].id, "task_old_4");
    assert_eq!(engine.tasks(2).len(), 2);
    assert!(engine.task("task_old_0").is_some());
    assert!(engine.task("missing").is_none());
    engine.shutdown();
}

#[test]
fn job_context_cancel_token_tracks_engine_cancellation() {
    let engine = TaskEngine::new(1, None, Vec::new());
    let (sender, receiver) = std::sync::mpsc::channel();
    let id = engine.submit(spec(TaskKind::ProfileSync, move |context| {
        sender.send(context.cancel_token()).unwrap();
        let token: CancelToken = context.cancel_token();
        while !context.is_cancelled() {
            std::thread::sleep(Duration::from_millis(5));
        }
        token.check()?;
        Ok(JobOutcome {
            success: 0,
            skipped: 0,
            errors: 0,
            summary: String::new(),
        })
    }));
    let token = receiver.recv_timeout(Duration::from_secs(5)).unwrap();
    assert!(!token.is_cancelled());
    assert!(engine.cancel(&id));
    let task = wait_terminal(&engine, &id);
    assert_eq!(task.status, TaskStatus::Cancelled);
    engine.shutdown();
}
