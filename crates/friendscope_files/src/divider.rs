use crate::formats::FormattedWriter;
use crate::record_io::{count_records, RecordStream};
use friendscope_core::validation::{file_stem, sanitize_segment, MAX_DIVIDER_PARTS};
use friendscope_core::{AppError, AppResult, CancelToken, DataFormat, Delimiter, ProgressSink};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DividerPart {
    pub name: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DividerPlan {
    pub parts: Vec<DividerPart>,
    pub total: u64,
}

pub struct DivideStats {
    pub total: u64,
    pub files: Vec<(String, u64)>,
}

fn build_part_names(parts: u32, base_name: &str, format: DataFormat) -> AppResult<Vec<String>> {
    if parts < 2 {
        return Err(AppError::validation("Choose at least 2 output files."));
    }
    if parts > MAX_DIVIDER_PARTS {
        return Err(AppError::validation(format!(
            "Choose no more than {MAX_DIVIDER_PARTS} output files."
        )));
    }
    let stem = sanitize_segment(file_stem(base_name), 40);
    let extension = format.extension();
    let width = parts.to_string().len().max(2);
    let mut names = Vec::with_capacity(parts as usize);
    for index in 0..parts {
        names.push(format!(
            "{stem}-part-{:0width$}.{extension}",
            index + 1,
            width = width
        ));
    }
    Ok(names)
}

pub fn planned_divider_names(
    parts: u32,
    base_name: &str,
    format: DataFormat,
) -> AppResult<Vec<String>> {
    build_part_names(parts, base_name, format)
}

pub fn plan_divide(
    source: &Path,
    parts: u32,
    base_name: &str,
    format: DataFormat,
) -> AppResult<DividerPlan> {
    let names = build_part_names(parts, base_name, format)?;
    let total = count_records(source)?;
    if total == 0 {
        return Err(AppError::validation(
            "This dataset has no records to divide.",
        ));
    }
    if (parts as u64) > total {
        return Err(AppError::validation(format!(
            "Cannot split {} into {} files. Choose fewer files.",
            friendscope_core::format::format_records(total),
            friendscope_core::format::format_files(parts as u64)
        )));
    }
    let base_count = total / parts as u64;
    let remainder = total % parts as u64;
    let mut plan_parts = Vec::with_capacity(parts as usize);
    for (index, name) in names.into_iter().enumerate() {
        let count = base_count + if (index as u64) < remainder { 1 } else { 0 };
        plan_parts.push(DividerPart { name, count });
    }
    Ok(DividerPlan {
        parts: plan_parts,
        total,
    })
}

#[allow(clippy::too_many_arguments)]
pub fn run_divide<F>(
    source: &Path,
    plan: &DividerPlan,
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
    temp_dir: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
    mut publish: F,
) -> AppResult<DivideStats>
where
    F: FnMut(&str, &Path) -> AppResult<()>,
{
    fs::create_dir_all(temp_dir)
        .map_err(|error| AppError::io(format!("Could not prepare temporary storage: {error}")))?;
    if plan.total > 0 {
        progress.set_total(plan.total);
    }
    progress.set_message("Dividing the dataset into balanced files…");
    let mut stream = RecordStream::open(source)?;
    let mut processed = 0u64;
    let mut files = Vec::new();
    for part in &plan.parts {
        cancel.check()?;
        let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
        let temp_path = temp_dir.join(format!("divide_{sequence}.tmp"));
        let result = (|| -> AppResult<()> {
            let file = File::create(&temp_path).map_err(|error| {
                AppError::io(format!("Could not prepare a split file: {error}"))
            })?;
            let mut writer = FormattedWriter::new(
                BufWriter::new(file),
                format,
                delimiter,
                has_names,
                format == DataFormat::Csv,
            )?;
            for _ in 0..part.count {
                cancel.check()?;
                let record = stream.next_record()?.ok_or_else(|| {
                    AppError::internal("The dataset ended earlier than expected.")
                })?;
                writer.write_record(&record)?;
                processed += 1;
                if processed.is_multiple_of(256) {
                    progress.report(processed, processed, 0, 0);
                }
            }
            writer.finish()?;
            publish(&part.name, &temp_path)?;
            Ok(())
        })();
        let _ = fs::remove_file(&temp_path);
        result?;
        files.push((part.name.clone(), part.count));
    }
    progress.report(processed, processed, 0, 0);
    Ok(DivideStats {
        total: processed,
        files,
    })
}

pub fn part_temp_path(temp_dir: &Path) -> PathBuf {
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    temp_dir.join(format!("part_{sequence}.tmp"))
}
