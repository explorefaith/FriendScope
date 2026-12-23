use friendscope_core::validation::{
    file_stem, sanitize_segment, validate_id, validate_name, MAX_KEYWORDS,
};
use friendscope_core::{
    AppError, AppResult, CancelToken, DataFormat, Delimiter, ProgressSink, Record,
};
use friendscope_files::record_io::{count_records, RecordStream};
use friendscope_files::FormattedWriter;
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterMode {
    ExactId,
    PartialId,
    ExactName,
    NameCaseInsensitive,
}

impl FilterMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::PartialId,
            2 => Self::ExactName,
            3 => Self::NameCaseInsensitive,
            _ => Self::ExactId,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::ExactId => 0,
            Self::PartialId => 1,
            Self::ExactName => 2,
            Self::NameCaseInsensitive => 3,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ExactId => "Exact ID",
            Self::PartialId => "Partial ID",
            Self::ExactName => "Exact name",
            Self::NameCaseInsensitive => "Name (case-insensitive)",
        }
    }

    pub fn uses_ids(self) -> bool {
        matches!(self, Self::ExactId | Self::PartialId)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterSide {
    Matched,
    Unmatched,
}

impl FilterSide {
    pub fn label(self) -> &'static str {
        match self {
            Self::Matched => "matched",
            Self::Unmatched => "unmatched",
        }
    }

    pub fn from_index(index: i32) -> Self {
        if index == 1 {
            Self::Unmatched
        } else {
            Self::Matched
        }
    }
}

#[derive(Clone, Debug)]
pub struct FilterCriteria {
    pub mode: FilterMode,
    pub include: bool,
    pub keywords: Vec<String>,
}

impl FilterCriteria {
    pub fn new(mode: FilterMode, include: bool, raw_keywords: &[String]) -> AppResult<Self> {
        let mut keywords = Vec::new();
        let mut seen = HashSet::new();
        for raw in raw_keywords {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }
            if keywords.len() >= MAX_KEYWORDS {
                return Err(AppError::validation(format!(
                    "Too many keywords. The maximum is {MAX_KEYWORDS}."
                )));
            }
            let value = if mode.uses_ids() {
                validate_id(trimmed)?
            } else {
                validate_name(trimmed)?
            };
            let dedupe = if mode.uses_ids() {
                value.clone()
            } else {
                value.to_lowercase()
            };
            if seen.insert(dedupe) {
                keywords.push(value);
            }
        }
        if keywords.is_empty() {
            return Err(AppError::validation("Add at least one keyword to filter."));
        }
        Ok(Self {
            mode,
            include,
            keywords,
        })
    }

    fn raw_match(&self, record: &Record) -> bool {
        match self.mode {
            FilterMode::ExactId => match record.id() {
                Some(id) => self.keywords.iter().any(|keyword| keyword == id),
                None => false,
            },
            FilterMode::PartialId => match record.id() {
                Some(id) => self.keywords.iter().any(|keyword| id.contains(keyword)),
                None => false,
            },
            FilterMode::ExactName => match record.name() {
                Some(name) => self.keywords.iter().any(|keyword| keyword == name),
                None => false,
            },
            FilterMode::NameCaseInsensitive => match record.name() {
                Some(name) => {
                    let lowered = name.to_lowercase();
                    self.keywords
                        .iter()
                        .any(|keyword| keyword.to_lowercase() == lowered)
                }
                None => false,
            },
        }
    }

    pub fn selected(&self, record: &Record) -> bool {
        self.raw_match(record) == self.include
    }
}

pub struct FilterPreview {
    pub total: u64,
    pub matched: u64,
    pub unmatched: u64,
    pub sample_matched: Vec<String>,
    pub sample_unmatched: Vec<String>,
}

pub fn filter_preview(
    source: &Path,
    criteria: &FilterCriteria,
    delimiter: char,
    sample_limit: usize,
) -> AppResult<FilterPreview> {
    let mut stream = RecordStream::open(source)?;
    let mut total = 0u64;
    let mut matched = 0u64;
    let mut unmatched = 0u64;
    let mut sample_matched = Vec::new();
    let mut sample_unmatched = Vec::new();
    while let Some(record) = stream.next_record()? {
        total += 1;
        let line = record.display(delimiter);
        if criteria.selected(&record) {
            matched += 1;
            if sample_matched.len() < sample_limit {
                sample_matched.push(line);
            }
        } else {
            unmatched += 1;
            if sample_unmatched.len() < sample_limit {
                sample_unmatched.push(line);
            }
        }
    }
    Ok(FilterPreview {
        total,
        matched,
        unmatched,
        sample_matched,
        sample_unmatched,
    })
}

pub struct FilterStats {
    pub total: u64,
    pub written: u64,
    pub side: FilterSide,
}

#[allow(clippy::too_many_arguments)]
pub fn filter_run<F>(
    source: &Path,
    criteria: &FilterCriteria,
    side: FilterSide,
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
    base_name: &str,
    temp_dir: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
    mut publish: F,
) -> AppResult<FilterStats>
where
    F: FnMut(&str, &Path) -> AppResult<()>,
{
    fs::create_dir_all(temp_dir)
        .map_err(|error| AppError::io(format!("Could not prepare temporary storage: {error}")))?;
    let result = (|| -> AppResult<FilterStats> {
        let total = count_records(source)?;
        if total > 0 {
            progress.set_total(total);
        }
        progress.set_message("Filtering records…");
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let temp_path = temp_dir.join(format!("filter_{sequence}.tmp"));
        let outcome = (|| -> AppResult<(u64, u64)> {
            let file = File::create(&temp_path).map_err(|error| {
                AppError::io(format!("Could not prepare the filtered output: {error}"))
            })?;
            let mut writer = FormattedWriter::new(
                BufWriter::new(file),
                format,
                delimiter,
                has_names,
                format == DataFormat::Csv,
            )?;
            let mut stream = RecordStream::open(source)?;
            let mut processed = 0u64;
            let mut written = 0u64;
            while let Some(record) = stream.next_record()? {
                cancel.check()?;
                processed += 1;
                let selected = criteria.selected(&record);
                let keep = match side {
                    FilterSide::Matched => selected,
                    FilterSide::Unmatched => !selected,
                };
                if keep {
                    writer.write_record(&record)?;
                    written += 1;
                }
                if processed.is_multiple_of(256) {
                    progress.report(processed, written, 0, 0);
                }
            }
            writer.finish()?;
            progress.report(processed, written, 0, 0);
            Ok((processed, written))
        })();
        let (processed, written) = match outcome {
            Ok(values) => values,
            Err(error) => {
                let _ = fs::remove_file(&temp_path);
                return Err(error);
            }
        };
        let stem = sanitize_segment(file_stem(base_name), 40);
        let file_name = format!("{stem}-{}.{}", side.label(), format.extension());
        let publish_result = publish(&file_name, &temp_path);
        let _ = fs::remove_file(&temp_path);
        publish_result?;
        Ok(FilterStats {
            total: processed,
            written,
            side,
        })
    })();
    result
}

pub struct CopyResult {
    pub text: String,
    pub count: u64,
    pub total_selected: u64,
    pub truncated: bool,
}

pub fn copy_filtered(
    source: &Path,
    criteria: &FilterCriteria,
    side: FilterSide,
    delimiter: char,
    max_records: usize,
) -> AppResult<CopyResult> {
    let mut stream = RecordStream::open(source)?;
    let mut lines = Vec::new();
    let mut total_selected = 0u64;
    while let Some(record) = stream.next_record()? {
        let selected = criteria.selected(&record);
        let keep = match side {
            FilterSide::Matched => selected,
            FilterSide::Unmatched => !selected,
        };
        if keep {
            total_selected += 1;
            if lines.len() < max_records {
                lines.push(record.display(delimiter));
            }
        }
    }
    let count = lines.len() as u64;
    Ok(CopyResult {
        text: lines.join("\n"),
        count,
        total_selected,
        truncated: total_selected > count,
    })
}

pub fn temp_output_path(temp_dir: &Path, prefix: &str) -> PathBuf {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    temp_dir.join(format!("{prefix}_{sequence}.tmp"))
}
