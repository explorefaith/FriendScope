use crate::formats::FormattedWriter;
use crate::fsutil::remove_if_exists;
use crate::record_io::JsonlWriter;
use friendscope_core::validation::{
    validate_id, validate_name_for_delimiter, MAX_MANUAL_BYTES, MAX_MANUAL_RECORDS,
};
use friendscope_core::{AppError, AppResult, DataFormat, Delimiter, Record};
use std::fs::{self, File};
use std::io::BufWriter;
use std::path::Path;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CreatorMode {
    Lines,
    Ids,
    IdName,
}

impl CreatorMode {
    pub fn from_index(index: i32) -> Self {
        match index {
            1 => Self::Ids,
            2 => Self::IdName,
            _ => Self::Lines,
        }
    }

    pub fn index(self) -> i32 {
        match self {
            Self::Lines => 0,
            Self::Ids => 1,
            Self::IdName => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Lines => "Plain lines",
            Self::Ids => "IDs only",
            Self::IdName => "ID + Name",
        }
    }
}

#[derive(Clone, Debug)]
pub struct CreatorRequest {
    pub text: String,
    pub mode: CreatorMode,
    pub delimiter: Delimiter,
    pub format: DataFormat,
}

pub struct CreatorOutcome {
    pub record_count: u64,
    pub bytes: u64,
    pub has_names: bool,
    pub preview_lines: Vec<String>,
}

fn check_line_controls(line: &str, line_number: usize) -> AppResult<()> {
    if line
        .chars()
        .any(|character| character.is_control() && character != '\t')
    {
        return Err(AppError::validation(format!(
            "Line {line_number} contains invalid control characters."
        )));
    }
    Ok(())
}

pub fn parse_creator_input(
    text: &str,
    mode: CreatorMode,
    delimiter: Delimiter,
) -> AppResult<Vec<Record>> {
    if text.len() > MAX_MANUAL_BYTES {
        return Err(AppError::validation(
            "Input is too large for manual entry. Use File Import for files larger than 8 MB.",
        ));
    }
    if text.trim().is_empty() {
        return Err(AppError::validation("Enter at least one record."));
    }
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let mut records = Vec::new();
    match mode {
        CreatorMode::Lines => {
            let mut lines: Vec<&str> = normalized.split('\n').collect();
            if lines.last().map(|line| line.is_empty()).unwrap_or(false) {
                lines.pop();
            }
            if lines.is_empty() {
                return Err(AppError::validation("Enter at least one record."));
            }
            if lines.len() > MAX_MANUAL_RECORDS {
                return Err(AppError::validation(format!(
                    "Too many records. The maximum for manual entry is {}.",
                    MAX_MANUAL_RECORDS
                )));
            }
            for (index, line) in lines.iter().enumerate() {
                check_line_controls(line, index + 1)?;
                records.push(Record::single((*line).to_string()));
            }
        }
        CreatorMode::Ids => {
            for (index, line) in normalized.lines().enumerate() {
                let value = line.trim();
                if value.is_empty() {
                    continue;
                }
                let id = validate_id(value).map_err(|error| {
                    AppError::validation(format!("Line {}: {}", index + 1, error.message))
                })?;
                records.push(Record::single(id));
                if records.len() > MAX_MANUAL_RECORDS {
                    return Err(AppError::validation(format!(
                        "Too many records. The maximum for manual entry is {}.",
                        MAX_MANUAL_RECORDS
                    )));
                }
            }
            if records.is_empty() {
                return Err(AppError::validation("Enter at least one ID."));
            }
        }
        CreatorMode::IdName => {
            for (index, line) in normalized.lines().enumerate() {
                let value = line.trim();
                if value.is_empty() {
                    continue;
                }
                let Some((id_part, name_part)) = value.split_once(delimiter.as_char()) else {
                    return Err(AppError::validation(format!(
                        "Line {}: separate the ID and name with the {} delimiter.",
                        index + 1,
                        delimiter.label().to_lowercase()
                    )));
                };
                let id = validate_id(id_part).map_err(|error| {
                    AppError::validation(format!("Line {}: {}", index + 1, error.message))
                })?;
                let name = validate_name_for_delimiter(name_part, delimiter).map_err(|error| {
                    AppError::validation(format!("Line {}: {}", index + 1, error.message))
                })?;
                records.push(Record::new(vec![id, name]));
                if records.len() > MAX_MANUAL_RECORDS {
                    return Err(AppError::validation(format!(
                        "Too many records. The maximum for manual entry is {}.",
                        MAX_MANUAL_RECORDS
                    )));
                }
            }
            if records.is_empty() {
                return Err(AppError::validation("Enter at least one ID and name."));
            }
        }
    }
    Ok(records)
}

pub fn preview_line(record: &Record, delimiter: char) -> String {
    if record.is_empty() {
        "(empty line)".to_string()
    } else {
        record.display(delimiter)
    }
}

pub fn render_creator_preview(records: &[Record], delimiter: Delimiter, limit: usize) -> String {
    records
        .iter()
        .take(limit)
        .map(|record| preview_line(record, delimiter.as_char()))
        .collect::<Vec<String>>()
        .join("\n")
}

pub fn create_dataset_file(
    request: &CreatorRequest,
    dest_path: &Path,
) -> AppResult<CreatorOutcome> {
    let records = parse_creator_input(&request.text, request.mode, request.delimiter)?;
    let result = (|| -> AppResult<CreatorOutcome> {
        let mut writer = JsonlWriter::create(dest_path)?;
        for record in &records {
            writer.write_record(record)?;
        }
        let (record_count, bytes) = writer.finish()?;
        let preview_lines = records
            .iter()
            .take(12)
            .map(|record| preview_line(record, request.delimiter.as_char()))
            .collect();
        Ok(CreatorOutcome {
            record_count,
            bytes,
            has_names: request.mode == CreatorMode::IdName,
            preview_lines,
        })
    })();
    if result.is_err() {
        remove_if_exists(dest_path);
    }
    result
}

pub fn write_creator_export(
    request: &CreatorRequest,
    dest_temp: &Path,
) -> AppResult<(u64, u64, bool)> {
    let records = parse_creator_input(&request.text, request.mode, request.delimiter)?;
    let has_names = request.mode == CreatorMode::IdName;
    let result = (|| -> AppResult<(u64, u64, bool)> {
        let file = File::create(dest_temp)
            .map_err(|error| AppError::io(format!("Could not prepare the output file: {error}")))?;
        let mut writer = FormattedWriter::new(
            BufWriter::new(file),
            request.format,
            request.delimiter,
            has_names,
            request.format == DataFormat::Csv,
        )?;
        for record in &records {
            writer.write_record(record)?;
        }
        writer.finish()?;
        let bytes = fs::metadata(dest_temp)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Ok((records.len() as u64, bytes, has_names))
    })();
    if result.is_err() {
        remove_if_exists(dest_temp);
    }
    result
}
