use crate::filter::temp_output_path;
use friendscope_core::validation::{
    file_stem, sanitize_segment, validate_id, validate_name, MAX_KEYWORDS,
};
use friendscope_core::{
    AppError, AppResult, CancelToken, DataFormat, Delimiter, ProgressSink, Record,
};
use friendscope_files::fsutil::unique_name;
use friendscope_files::record_io::{count_records, RecordStream};
use friendscope_files::FormattedWriter;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;

pub const MAX_SEPARATOR_IDS: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdGroup {
    pub id: String,
    pub count: u64,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IdSeparationPlan {
    pub groups: Vec<IdGroup>,
    pub unmatched: u64,
    pub total: u64,
}

fn normalize_ids(raw_ids: &[String]) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut ids = Vec::new();
    for raw in raw_ids {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if ids.len() >= MAX_SEPARATOR_IDS {
            return Err(AppError::validation(format!(
                "Too many IDs. The maximum is {MAX_SEPARATOR_IDS}."
            )));
        }
        let id = validate_id(trimmed)?;
        if seen.insert(id.clone()) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Err(AppError::validation("Add at least one ID to separate."));
    }
    Ok(ids)
}

fn normalize_names(raw_names: &[String]) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut names = Vec::new();
    for raw in raw_names {
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            continue;
        }
        if names.len() >= MAX_KEYWORDS {
            return Err(AppError::validation(format!(
                "Too many names. The maximum is {MAX_KEYWORDS}."
            )));
        }
        let name = validate_name(trimmed)?;
        if seen.insert(name.to_lowercase()) {
            names.push(name);
        }
    }
    if names.is_empty() {
        return Err(AppError::validation("Add at least one name to separate."));
    }
    Ok(names)
}

pub fn plan_id_separation(source: &Path, raw_ids: &[String]) -> AppResult<IdSeparationPlan> {
    let ids = normalize_ids(raw_ids)?;
    let index_by_id: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let mut counts = vec![0u64; ids.len()];
    let mut unmatched = 0u64;
    let mut total = 0u64;
    let mut stream = RecordStream::open(source)?;
    while let Some(record) = stream.next_record()? {
        total += 1;
        match record.id().and_then(|id| index_by_id.get(id)) {
            Some(index) => counts[*index] += 1,
            None => unmatched += 1,
        }
    }
    if total == 0 {
        return Err(AppError::validation(
            "This dataset has no records to separate.",
        ));
    }
    let groups = ids
        .into_iter()
        .zip(counts)
        .map(|(id, count)| IdGroup { id, count })
        .collect();
    Ok(IdSeparationPlan {
        groups,
        unmatched,
        total,
    })
}

pub struct SeparationStats {
    pub total: u64,
    pub matched: u64,
    pub unmatched: u64,
    pub files: Vec<(String, u64)>,
}

struct PendingOutput {
    name: String,
    temp_path: std::path::PathBuf,
    writer: Option<FormattedWriter<BufWriter<File>>>,
    count: u64,
}

fn open_pending(
    temp_dir: &Path,
    prefix: &str,
    name: String,
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
) -> AppResult<PendingOutput> {
    let temp_path = temp_output_path(temp_dir, prefix);
    let file = File::create(&temp_path)
        .map_err(|error| AppError::io(format!("Could not prepare an output file: {error}")))?;
    let writer = FormattedWriter::new(
        BufWriter::new(file),
        format,
        delimiter,
        has_names,
        format == DataFormat::Csv,
    )?;
    Ok(PendingOutput {
        name,
        temp_path,
        writer: Some(writer),
        count: 0,
    })
}

fn publish_pending<F>(
    mut pending: PendingOutput,
    publish: &mut F,
) -> AppResult<Option<(String, u64)>>
where
    F: FnMut(&str, &Path) -> AppResult<()>,
{
    if let Some(writer) = pending.writer.take() {
        writer.finish()?;
    }
    if pending.count == 0 {
        let _ = fs::remove_file(&pending.temp_path);
        return Ok(None);
    }
    let result = publish(&pending.name, &pending.temp_path);
    let _ = fs::remove_file(&pending.temp_path);
    result?;
    Ok(Some((pending.name, pending.count)))
}

#[allow(clippy::too_many_arguments)]
pub fn run_id_separation<F>(
    source: &Path,
    raw_ids: &[String],
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
    base_name: &str,
    temp_dir: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
    mut publish: F,
) -> AppResult<SeparationStats>
where
    F: FnMut(&str, &Path) -> AppResult<()>,
{
    let ids = normalize_ids(raw_ids)?;
    fs::create_dir_all(temp_dir)
        .map_err(|error| AppError::io(format!("Could not prepare temporary storage: {error}")))?;
    let total = count_records(source)?;
    if total == 0 {
        return Err(AppError::validation(
            "This dataset has no records to separate.",
        ));
    }
    progress.set_total(total);
    progress.set_message("Separating records by ID…");
    let stem = sanitize_segment(file_stem(base_name), 40);
    let extension = format.extension();
    let mut taken = HashSet::new();
    let mut pending: Vec<PendingOutput> = Vec::with_capacity(ids.len() + 1);
    for (index, id) in ids.iter().enumerate() {
        let safe = sanitize_segment(id, 32);
        let name = unique_name(&mut taken, &format!("{stem}-id-{safe}.{extension}"));
        pending.push(open_pending(
            temp_dir,
            &format!("idsep_{index}"),
            name,
            format,
            delimiter,
            has_names,
        )?);
    }
    let unmatched_index = ids.len();
    let unmatched_name = unique_name(&mut taken, &format!("{stem}-unmatched.{extension}"));
    pending.push(open_pending(
        temp_dir,
        "idsep_unmatched",
        unmatched_name,
        format,
        delimiter,
        has_names,
    )?);
    let index_by_id: HashMap<&str, usize> = ids
        .iter()
        .enumerate()
        .map(|(index, id)| (id.as_str(), index))
        .collect();
    let stream_result = (|| -> AppResult<(u64, u64)> {
        let mut stream = RecordStream::open(source)?;
        let mut processed = 0u64;
        let mut written = 0u64;
        while let Some(record) = stream.next_record()? {
            cancel.check()?;
            processed += 1;
            let target = record
                .id()
                .and_then(|id| index_by_id.get(id))
                .copied()
                .unwrap_or(unmatched_index);
            if let Some(writer) = pending[target].writer.as_mut() {
                writer.write_record(&record)?;
                pending[target].count += 1;
                written += 1;
            }
            if processed.is_multiple_of(256) {
                progress.report(processed, written, 0, 0);
            }
        }
        progress.report(processed, written, 0, 0);
        Ok((processed, written))
    })();
    if let Err(error) = stream_result {
        for item in pending {
            let _ = fs::remove_file(&item.temp_path);
        }
        return Err(error);
    }
    let unmatched_count = pending[unmatched_index].count;
    let mut files = Vec::new();
    let mut matched_total = 0u64;
    for (index, item) in pending.into_iter().enumerate() {
        let count = item.count;
        let is_unmatched = index == unmatched_index;
        match publish_pending(item, &mut publish) {
            Ok(Some(entry)) => {
                if !is_unmatched {
                    matched_total += count;
                }
                files.push(entry);
            }
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(SeparationStats {
        total,
        matched: matched_total,
        unmatched: unmatched_count,
        files,
    })
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct NameSeparationPlan {
    pub total: u64,
    pub matched: u64,
    pub unmatched: u64,
    pub skipped: u64,
}

fn name_matches(record: &Record, names_lower: &HashSet<String>) -> (bool, bool) {
    match record.name() {
        Some(name) => (names_lower.contains(&name.to_lowercase()), false),
        None => (false, true),
    }
}

pub fn plan_name_separation(source: &Path, raw_names: &[String]) -> AppResult<NameSeparationPlan> {
    let names = normalize_names(raw_names)?;
    let names_lower: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
    let mut stream = RecordStream::open(source)?;
    let mut total = 0u64;
    let mut matched = 0u64;
    let mut unmatched = 0u64;
    let mut skipped = 0u64;
    while let Some(record) = stream.next_record()? {
        total += 1;
        let (is_match, missing) = name_matches(&record, &names_lower);
        if is_match {
            matched += 1;
        } else {
            unmatched += 1;
        }
        if missing {
            skipped += 1;
        }
    }
    if total == 0 {
        return Err(AppError::validation(
            "This dataset has no records to separate.",
        ));
    }
    Ok(NameSeparationPlan {
        total,
        matched,
        unmatched,
        skipped,
    })
}

pub struct NameSeparationStats {
    pub total: u64,
    pub matched: u64,
    pub unmatched: u64,
    pub skipped: u64,
    pub files: Vec<(String, u64)>,
}

#[allow(clippy::too_many_arguments)]
pub fn run_name_separation<F>(
    source: &Path,
    raw_names: &[String],
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
    base_name: &str,
    temp_dir: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
    mut publish: F,
) -> AppResult<NameSeparationStats>
where
    F: FnMut(&str, &Path) -> AppResult<()>,
{
    let names = normalize_names(raw_names)?;
    let names_lower: HashSet<String> = names.iter().map(|name| name.to_lowercase()).collect();
    fs::create_dir_all(temp_dir)
        .map_err(|error| AppError::io(format!("Could not prepare temporary storage: {error}")))?;
    let total = count_records(source)?;
    if total == 0 {
        return Err(AppError::validation(
            "This dataset has no records to separate.",
        ));
    }
    progress.set_total(total);
    progress.set_message("Separating records by name…");
    let stem = sanitize_segment(file_stem(base_name), 40);
    let extension = format.extension();
    let mut taken = HashSet::new();
    let matched_name = unique_name(&mut taken, &format!("{stem}-matched.{extension}"));
    let unmatched_name = unique_name(&mut taken, &format!("{stem}-unmatched.{extension}"));
    let mut matched_output = open_pending(
        temp_dir,
        "namesep_matched",
        matched_name,
        format,
        delimiter,
        has_names,
    )?;
    let mut unmatched_output = open_pending(
        temp_dir,
        "namesep_unmatched",
        unmatched_name,
        format,
        delimiter,
        has_names,
    )?;
    let mut matched = 0u64;
    let mut unmatched = 0u64;
    let mut skipped = 0u64;
    let stream_result = (|| -> AppResult<()> {
        let mut stream = RecordStream::open(source)?;
        let mut processed = 0u64;
        while let Some(record) = stream.next_record()? {
            cancel.check()?;
            processed += 1;
            let (is_match, missing) = name_matches(&record, &names_lower);
            if missing {
                skipped += 1;
            }
            if is_match {
                matched += 1;
                if let Some(writer) = matched_output.writer.as_mut() {
                    writer.write_record(&record)?;
                    matched_output.count += 1;
                }
            } else {
                unmatched += 1;
                if let Some(writer) = unmatched_output.writer.as_mut() {
                    writer.write_record(&record)?;
                    unmatched_output.count += 1;
                }
            }
            if processed.is_multiple_of(256) {
                progress.report(processed, matched, skipped, 0);
            }
        }
        progress.report(processed, matched, skipped, 0);
        Ok(())
    })();
    if let Err(error) = stream_result {
        let _ = fs::remove_file(&matched_output.temp_path);
        let _ = fs::remove_file(&unmatched_output.temp_path);
        return Err(error);
    }
    let mut files = Vec::new();
    for item in [matched_output, unmatched_output] {
        match publish_pending(item, &mut publish) {
            Ok(Some(entry)) => files.push(entry),
            Ok(None) => {}
            Err(error) => return Err(error),
        }
    }
    Ok(NameSeparationStats {
        total,
        matched,
        unmatched,
        skipped,
        files,
    })
}

pub fn planned_id_output_names(
    raw_ids: &[String],
    base_name: &str,
    format: DataFormat,
) -> AppResult<Vec<String>> {
    let ids = normalize_ids(raw_ids)?;
    let stem = sanitize_segment(file_stem(base_name), 40);
    let extension = format.extension();
    let mut taken = HashSet::new();
    let mut names = Vec::with_capacity(ids.len() + 1);
    for id in &ids {
        let safe = sanitize_segment(id, 32);
        names.push(unique_name(
            &mut taken,
            &format!("{stem}-id-{safe}.{extension}"),
        ));
    }
    names.push(unique_name(
        &mut taken,
        &format!("{stem}-unmatched.{extension}"),
    ));
    Ok(names)
}

pub fn planned_name_output_names(base_name: &str, format: DataFormat) -> Vec<String> {
    let stem = sanitize_segment(file_stem(base_name), 40);
    let extension = format.extension();
    let mut taken = HashSet::new();
    vec![
        unique_name(&mut taken, &format!("{stem}-matched.{extension}")),
        unique_name(&mut taken, &format!("{stem}-unmatched.{extension}")),
    ]
}
