use friendscope_core::format::{now_ms, percent};
use friendscope_core::{
    ActivityCategory, ActivityStatus, AppError, AppResult, CancelToken, ProgressSink, TaskKind,
    TaskRecord, TaskStatus,
};
use std::collections::{HashMap, VecDeque};
use std::panic::AssertUnwindSafe;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;

pub trait TaskRepository: Send + Sync {
    fn upsert_task(&self, task: &TaskRecord);
    fn add_activity(
        &self,
        category: ActivityCategory,
        title: &str,
        detail: &str,
        status: ActivityStatus,
        task_id: Option<&str>,
    );
}

struct JobState {
    total: AtomicU64,
    processed: AtomicU64,
    success: AtomicU64,
    skipped: AtomicU64,
    errors: AtomicU64,
    message: Mutex<String>,
    cancel: CancelToken,
}

pub struct JobContext {
    state: Arc<JobState>,
}

impl JobContext {
    fn new(state: Arc<JobState>) -> Self {
        Self { state }
    }

    pub fn cancel_token(&self) -> CancelToken {
        self.state.cancel.clone()
    }

    pub fn is_cancelled(&self) -> bool {
        self.state.cancel.is_cancelled()
    }

    pub fn current_total(&self) -> u64 {
        self.state.total.load(Ordering::SeqCst)
    }
}

impl ProgressSink for JobContext {
    fn set_total(&self, total: u64) {
        self.state.total.store(total, Ordering::SeqCst);
    }

    fn set_message(&self, message: &str) {
        if let Ok(mut guard) = self.state.message.lock() {
            *guard = message.to_string();
        }
    }

    fn report(&self, processed: u64, success: u64, skipped: u64, errors: u64) {
        self.state.processed.store(processed, Ordering::SeqCst);
        self.state.success.store(success, Ordering::SeqCst);
        self.state.skipped.store(skipped, Ordering::SeqCst);
        self.state.errors.store(errors, Ordering::SeqCst);
    }
}

type JobFn = Box<dyn FnOnce(JobContext) -> AppResult<JobOutcome> + Send>;

pub struct JobOutcome {
    pub success: u64,
    pub skipped: u64,
    pub errors: u64,
    pub summary: String,
}

pub struct JobSpec {
    pub kind: TaskKind,
    pub title: String,
    pub input_summary: String,
    pub output_summary: String,
    pub initial_total: u64,
    pub run: JobFn,
}

struct Job {
    id: String,
    kind: TaskKind,
    title: String,
    input_summary: String,
    output_summary: String,
    created_at: i64,
    state: Arc<JobState>,
    status: Mutex<TaskStatus>,
    started_at: Mutex<Option<i64>>,
    finished_at: Mutex<Option<i64>>,
    error: Mutex<Option<String>>,
    summary: Mutex<String>,
    cancel_requested: AtomicBool,
    run: Mutex<Option<JobFn>>,
}

impl Job {
    fn new(id: String, spec: JobSpec) -> Self {
        let state = Arc::new(JobState {
            total: AtomicU64::new(spec.initial_total),
            processed: AtomicU64::new(0),
            success: AtomicU64::new(0),
            skipped: AtomicU64::new(0),
            errors: AtomicU64::new(0),
            message: Mutex::new(String::new()),
            cancel: CancelToken::new(),
        });
        Self {
            id,
            kind: spec.kind,
            title: spec.title,
            input_summary: spec.input_summary,
            output_summary: spec.output_summary,
            created_at: now_ms(),
            state,
            status: Mutex::new(TaskStatus::Queued),
            started_at: Mutex::new(None),
            finished_at: Mutex::new(None),
            error: Mutex::new(None),
            summary: Mutex::new(String::new()),
            cancel_requested: AtomicBool::new(false),
            run: Mutex::new(Some(spec.run)),
        }
    }

    fn status(&self) -> TaskStatus {
        *self.status.lock().unwrap()
    }

    fn set_status(&self, status: TaskStatus) {
        *self.status.lock().unwrap() = status;
    }

    fn snapshot(&self) -> TaskRecord {
        let status = self.status();
        let total = self.state.total.load(Ordering::SeqCst);
        let processed = self.state.processed.load(Ordering::SeqCst);
        let success = self.state.success.load(Ordering::SeqCst);
        let skipped = self.state.skipped.load(Ordering::SeqCst);
        let errors = self.state.errors.load(Ordering::SeqCst);
        let progress = match status {
            TaskStatus::Completed => 100,
            TaskStatus::Queued => 0,
            _ => percent(processed, total),
        };
        TaskRecord {
            id: self.id.clone(),
            kind: self.kind,
            title: self.title.clone(),
            status,
            total,
            processed,
            success,
            skipped,
            errors,
            percent: progress,
            message: self.state.message.lock().unwrap().clone(),
            error: self.error.lock().unwrap().clone(),
            summary: self.summary.lock().unwrap().clone(),
            input_summary: self.input_summary.clone(),
            output_summary: self.output_summary.clone(),
            created_at: self.created_at,
            started_at: *self.started_at.lock().unwrap(),
            finished_at: *self.finished_at.lock().unwrap(),
            cancel_requested: self.cancel_requested.load(Ordering::SeqCst),
        }
    }
}

struct EngineState {
    queue: VecDeque<Arc<Job>>,
    active: Vec<Arc<Job>>,
    finished: Vec<TaskRecord>,
    persisted: Vec<TaskRecord>,
    shutdown: bool,
}

struct EngineInner {
    state: Mutex<EngineState>,
    condvar: Condvar,
    repository: Option<Arc<dyn TaskRepository>>,
}

impl EngineInner {
    fn persist(&self, task: &TaskRecord) {
        if let Some(repository) = &self.repository {
            repository.upsert_task(task);
        }
    }

    fn record_activity(&self, job: &Job, status: ActivityStatus, detail: &str) {
        if let Some(repository) = &self.repository {
            let category = if job.kind == TaskKind::ProfileSync {
                ActivityCategory::Sync
            } else {
                ActivityCategory::File
            };
            repository.add_activity(category, &job.title, detail, status, Some(&job.id));
        }
    }
}

pub struct TaskEngine {
    inner: Arc<EngineInner>,
    workers: Mutex<Vec<thread::JoinHandle<()>>>,
}

impl TaskEngine {
    pub fn new(
        worker_count: usize,
        repository: Option<Arc<dyn TaskRepository>>,
        persisted_tasks: Vec<TaskRecord>,
    ) -> Self {
        let workers_count = worker_count.clamp(1, 4);
        let inner = Arc::new(EngineInner {
            state: Mutex::new(EngineState {
                queue: VecDeque::new(),
                active: Vec::new(),
                finished: Vec::new(),
                persisted: persisted_tasks,
                shutdown: false,
            }),
            condvar: Condvar::new(),
            repository,
        });
        let mut handles = Vec::with_capacity(workers_count);
        for index in 0..workers_count {
            let worker_inner = Arc::clone(&inner);
            let handle = thread::Builder::new()
                .name(format!("friendscope-task-{index}"))
                .spawn(move || worker_loop(worker_inner))
                .expect("task worker");
            handles.push(handle);
        }
        Self {
            inner,
            workers: Mutex::new(handles),
        }
    }

    pub fn submit(&self, spec: JobSpec) -> String {
        let id = format!("task_{}_{}", now_ms(), unique_suffix());
        let job = Arc::new(Job::new(id.clone(), spec));
        let initial = job.snapshot();
        self.inner.persist(&initial);
        {
            let mut state = self.inner.state.lock().unwrap();
            state.queue.push_back(Arc::clone(&job));
            state.active.push(Arc::clone(&job));
        }
        self.inner.condvar.notify_one();
        id
    }

    pub fn cancel(&self, id: &str) -> bool {
        let mut state = self.inner.state.lock().unwrap();
        let Some(job) = state.active.iter().find(|job| job.id == id).cloned() else {
            return false;
        };
        if job.status() == TaskStatus::Queued {
            job.cancel_requested.store(true, Ordering::SeqCst);
            job.state.cancel.cancel();
            job.set_status(TaskStatus::Cancelled);
            *job.finished_at.lock().unwrap() = Some(now_ms());
            *job.summary.lock().unwrap() = "Cancelled before starting.".to_string();
            state.queue.retain(|queued| queued.id != id);
            state.active.retain(|active| active.id != id);
            let record = job.snapshot();
            state.finished.insert(0, record.clone());
            drop(state);
            self.inner.persist(&record);
            self.inner.record_activity(
                &job,
                ActivityStatus::Cancelled,
                "Cancelled before starting.",
            );
            true
        } else if job.status() == TaskStatus::Running {
            job.cancel_requested.store(true, Ordering::SeqCst);
            job.state.cancel.cancel();
            if let Ok(mut message) = job.state.message.lock() {
                *message = "Cancelling…".to_string();
            }
            let record = job.snapshot();
            drop(state);
            self.inner.persist(&record);
            true
        } else {
            false
        }
    }

    pub fn tasks(&self, limit: usize) -> Vec<TaskRecord> {
        let state = self.inner.state.lock().unwrap();
        let mut merged: HashMap<String, TaskRecord> = HashMap::new();
        for task in &state.persisted {
            merged.insert(task.id.clone(), task.clone());
        }
        for task in &state.finished {
            merged.insert(task.id.clone(), task.clone());
        }
        for job in &state.active {
            merged.insert(job.id.clone(), job.snapshot());
        }
        let mut tasks: Vec<TaskRecord> = merged.into_values().collect();
        tasks.sort_by(|left, right| {
            right
                .created_at
                .cmp(&left.created_at)
                .then_with(|| right.id.cmp(&left.id))
        });
        tasks.truncate(limit);
        tasks
    }

    pub fn task(&self, id: &str) -> Option<TaskRecord> {
        self.tasks(500).into_iter().find(|task| task.id == id)
    }

    pub fn active_count(&self) -> usize {
        let state = self.inner.state.lock().unwrap();
        state
            .active
            .iter()
            .filter(|job| !job.status().is_terminal())
            .count()
    }

    pub fn shutdown(&self) {
        {
            let mut state = self.inner.state.lock().unwrap();
            state.shutdown = true;
        }
        self.inner.condvar.notify_all();
        if let Ok(mut workers) = self.workers.lock() {
            for handle in workers.drain(..) {
                let _ = handle.join();
            }
        }
    }
}

impl Drop for TaskEngine {
    fn drop(&mut self) {
        {
            let mut state = self.inner.state.lock().unwrap();
            state.shutdown = true;
        }
        self.inner.condvar.notify_all();
    }
}

fn unique_suffix() -> u64 {
    static SEQUENCE: AtomicU64 = AtomicU64::new(0);
    SEQUENCE.fetch_add(1, Ordering::SeqCst)
}

fn worker_loop(inner: Arc<EngineInner>) {
    loop {
        let job = {
            let mut state = inner.state.lock().unwrap();
            loop {
                if state.shutdown {
                    return;
                }
                if let Some(job) = state.queue.pop_front() {
                    if job.status() == TaskStatus::Queued {
                        break job;
                    }
                    continue;
                }
                state = inner.condvar.wait(state).unwrap();
            }
        };
        let _ = std::panic::catch_unwind(AssertUnwindSafe(|| {
            run_job(&inner, Arc::clone(&job));
        }));
    }
}

fn run_job(inner: &Arc<EngineInner>, job: Arc<Job>) {
    job.set_status(TaskStatus::Running);
    *job.started_at.lock().unwrap() = Some(now_ms());
    if let Ok(mut message) = job.state.message.lock() {
        if message.is_empty() {
            *message = "Starting…".to_string();
        }
    }
    inner.persist(&job.snapshot());
    let context = JobContext::new(Arc::clone(&job.state));
    let run_fn = job.run.lock().unwrap().take();
    let result = match run_fn {
        Some(run_fn) => std::panic::catch_unwind(AssertUnwindSafe(|| run_fn(context))),
        None => Ok(Err(AppError::internal("The task could not be started."))),
    };
    let (status, _success, _skipped, errors, summary, error_message) = match result {
        Ok(Ok(outcome)) => {
            let summary = if outcome.summary.is_empty() {
                "Completed".to_string()
            } else {
                outcome.summary
            };
            job.state.success.store(outcome.success, Ordering::SeqCst);
            job.state.skipped.store(outcome.skipped, Ordering::SeqCst);
            job.state.errors.store(outcome.errors, Ordering::SeqCst);
            (
                TaskStatus::Completed,
                outcome.success,
                outcome.skipped,
                outcome.errors,
                summary,
                None,
            )
        }
        Ok(Err(error)) => {
            if error.is_cancelled() {
                (
                    TaskStatus::Cancelled,
                    0,
                    0,
                    0,
                    "Cancelled".to_string(),
                    None,
                )
            } else {
                let message = error.message.clone();
                (
                    TaskStatus::Failed,
                    job.state.success.load(Ordering::SeqCst),
                    job.state.skipped.load(Ordering::SeqCst),
                    job.state.errors.load(Ordering::SeqCst).max(1),
                    "Task failed".to_string(),
                    Some(message),
                )
            }
        }
        Err(_) => (
            TaskStatus::Failed,
            job.state.success.load(Ordering::SeqCst),
            job.state.skipped.load(Ordering::SeqCst),
            1,
            "Task failed".to_string(),
            Some("The task stopped unexpectedly.".to_string()),
        ),
    };
    if !matches!(status, TaskStatus::Completed | TaskStatus::Cancelled) {
        job.state.errors.store(errors.max(1), Ordering::SeqCst);
    }
    job.set_status(status);
    *job.finished_at.lock().unwrap() = Some(now_ms());
    *job.summary.lock().unwrap() = summary.clone();
    *job.error.lock().unwrap() = error_message.clone();
    if status == TaskStatus::Completed {
        if let Ok(mut message) = job.state.message.lock() {
            *message = "Completed".to_string();
        }
    } else if status == TaskStatus::Cancelled {
        if let Ok(mut message) = job.state.message.lock() {
            *message = "Cancelled".to_string();
        }
    }
    let record = job.snapshot();
    {
        let mut state = inner.state.lock().unwrap();
        state.active.retain(|active| active.id != job.id);
        state.finished.insert(0, record.clone());
        if state.finished.len() > 300 {
            state.finished.truncate(300);
        }
    }
    inner.persist(&record);
    let activity_status = match status {
        TaskStatus::Completed => ActivityStatus::Success,
        TaskStatus::Cancelled => ActivityStatus::Cancelled,
        _ => ActivityStatus::Error,
    };
    let detail = match &error_message {
        Some(message) => message.clone(),
        None => {
            if summary.is_empty() {
                "Completed".to_string()
            } else {
                summary
            }
        }
    };
    inner.record_activity(&job, activity_status, &detail);
}
