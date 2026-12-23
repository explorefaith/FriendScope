use crate::creator::preview_line;
use crate::record_io::{count_records, JsonlWriter, RecordStream};
use friendscope_core::{AppResult, CancelToken, ProgressSink, Record};
use std::collections::HashSet;
use std::fs;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CleanerOptions {
    pub trim: bool,
    pub remove_empty: bool,
    pub sort: bool,
}

impl Default for CleanerOptions {
    fn default() -> Self {
        Self {
            trim: true,
            remove_empty: false,
            sort: false,
        }
    }
}

pub struct CleanerPreview {
    pub total: u64,
    pub kept: u64,
    pub removed_duplicates: u64,
    pub removed_empty: u64,
    pub samples: Vec<String>,
}

pub struct CleanStats {
    pub total: u64,
    pub kept: u64,
    pub removed_duplicates: u64,
    pub removed_empty: u64,
    pub bytes: u64,
}

fn fnv1a(bytes: &[u8], seed: u64) -> u64 {
    let mut hash = seed;
    for byte in bytes {
        hash ^= *byte as u64;
        hash = hash.wrapping_mul(0x100000001b3);
    }
    hash
}

fn hash_key(key: &str) -> u128 {
    let bytes = key.as_bytes();
    let first = fnv1a(bytes, 0xcbf29ce484222325);
    let second = fnv1a(bytes, 0x84222325cbf29ce4) ^ (bytes.len() as u64).rotate_left(17);
    ((first as u128) << 64) | second as u128
}

fn normalize(record: &Record, options: &CleanerOptions) -> Record {
    if options.trim {
        record.trimmed()
    } else {
        record.clone()
    }
}

fn dedupe_key(record: &Record) -> String {
    record.fields.join("\u{1f}")
}

fn sort_records(records: &mut [Record], delimiter: char) {
    records.sort_by(|left, right| {
        let left_display = left.display(delimiter);
        let right_display = right.display(delimiter);
        left_display
            .to_lowercase()
            .cmp(&right_display.to_lowercase())
            .then_with(|| left_display.cmp(&right_display))
    });
}

pub fn preview_clean(
    source: &Path,
    options: &CleanerOptions,
    delimiter: char,
    sample_limit: usize,
) -> AppResult<CleanerPreview> {
    let mut stream = RecordStream::open(source)?;
    let mut seen: HashSet<u128> = HashSet::new();
    let mut collected: Vec<Record> = Vec::new();
    let mut samples: Vec<String> = Vec::new();
    let mut total = 0u64;
    let mut kept = 0u64;
    let mut removed_duplicates = 0u64;
    let mut removed_empty = 0u64;
    while let Some(record) = stream.next_record()? {
        total += 1;
        let normalized = normalize(&record, options);
        if normalized.is_empty() && options.remove_empty {
            removed_empty += 1;
            continue;
        }
        let key = hash_key(&dedupe_key(&normalized));
        if !seen.insert(key) {
            removed_duplicates += 1;
            continue;
        }
        kept += 1;
        if options.sort {
            collected.push(normalized);
        } else if samples.len() < sample_limit {
            samples.push(preview_line(&normalized, delimiter));
        }
    }
    if options.sort {
        sort_records(&mut collected, delimiter);
        samples = collected
            .iter()
            .take(sample_limit)
            .map(|record| preview_line(record, delimiter))
            .collect();
    }
    Ok(CleanerPreview {
        total,
        kept,
        removed_duplicates,
        removed_empty,
        samples,
    })
}

pub fn run_clean(
    source: &Path,
    dest_jsonl: &Path,
    options: &CleanerOptions,
    delimiter: char,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<CleanStats> {
    let result = (|| -> AppResult<CleanStats> {
        let total = count_records(source)?;
        if total > 0 {
            progress.set_total(total);
        }
        progress.set_message("Cleaning duplicate records…");
        let mut stream = RecordStream::open(source)?;
        let mut writer = JsonlWriter::create(dest_jsonl)?;
        let mut seen: HashSet<u128> = HashSet::new();
        let mut collected: Vec<Record> = Vec::new();
        let mut processed = 0u64;
        let mut kept = 0u64;
        let mut removed_duplicates = 0u64;
        let mut removed_empty = 0u64;
        while let Some(record) = stream.next_record()? {
            cancel.check()?;
            processed += 1;
            let normalized = normalize(&record, options);
            if normalized.is_empty() && options.remove_empty {
                removed_empty += 1;
            } else {
                let key = hash_key(&dedupe_key(&normalized));
                if !seen.insert(key) {
                    removed_duplicates += 1;
                } else {
                    kept += 1;
                    if options.sort {
                        collected.push(normalized);
                    } else {
                        writer.write_record(&normalized)?;
                    }
                }
            }
            if processed.is_multiple_of(128) {
                progress.report(processed, kept, removed_empty, 0);
            }
        }
        if options.sort {
            sort_records(&mut collected, delimiter);
            for record in &collected {
                cancel.check()?;
                writer.write_record(record)?;
            }
        }
        let (_count, bytes) = writer.finish()?;
        progress.report(processed, kept, removed_empty, 0);
        Ok(CleanStats {
            total,
            kept,
            removed_duplicates,
            removed_empty,
            bytes,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest_jsonl);
    }
    result
}
