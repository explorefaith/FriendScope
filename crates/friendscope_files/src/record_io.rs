use friendscope_core::{AppError, AppResult, Record};
use std::fs::File;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::Path;

pub struct RecordStream {
    reader: BufReader<File>,
    line_number: u64,
    buffer: String,
}

impl RecordStream {
    pub fn open(path: &Path) -> AppResult<Self> {
        let file = File::open(path)
            .map_err(|error| AppError::io(format!("Could not open the dataset: {error}")))?;
        Ok(Self {
            reader: BufReader::new(file),
            line_number: 0,
            buffer: String::new(),
        })
    }

    pub fn next_record(&mut self) -> AppResult<Option<Record>> {
        loop {
            self.buffer.clear();
            let read = self
                .reader
                .read_line(&mut self.buffer)
                .map_err(|error| AppError::io(format!("Could not read the dataset: {error}")))?;
            if read == 0 {
                return Ok(None);
            }
            self.line_number += 1;
            let line = self.buffer.trim_end_matches(['\n', '\r']);
            if line.trim().is_empty() {
                continue;
            }
            let fields: Vec<String> = serde_json::from_str(line).map_err(|_| {
                AppError::io(format!(
                    "Dataset data is damaged at line {}.",
                    self.line_number
                ))
            })?;
            return Ok(Some(Record::new(fields)));
        }
    }
}

pub fn read_records<F>(path: &Path, mut visitor: F) -> AppResult<u64>
where
    F: FnMut(Record) -> AppResult<()>,
{
    let mut stream = RecordStream::open(path)?;
    let mut count = 0u64;
    while let Some(record) = stream.next_record()? {
        visitor(record)?;
        count += 1;
    }
    Ok(count)
}

pub fn count_records(path: &Path) -> AppResult<u64> {
    let mut stream = RecordStream::open(path)?;
    let mut count = 0u64;
    while let Some(_record) = stream.next_record()? {
        count += 1;
    }
    Ok(count)
}

pub struct JsonlWriter {
    writer: BufWriter<File>,
    count: u64,
    bytes: u64,
}

impl JsonlWriter {
    pub fn create(path: &Path) -> AppResult<Self> {
        let file = File::create(path)
            .map_err(|error| AppError::io(format!("Could not create the dataset file: {error}")))?;
        Ok(Self {
            writer: BufWriter::new(file),
            count: 0,
            bytes: 0,
        })
    }

    pub fn write_record(&mut self, record: &Record) -> AppResult<()> {
        let line = serde_json::to_string(&record.fields)
            .map_err(|error| AppError::internal(format!("Could not encode a record: {error}")))?;
        self.writer
            .write_all(line.as_bytes())
            .map_err(|error| AppError::io(format!("Could not write the dataset file: {error}")))?;
        self.writer
            .write_all(b"\n")
            .map_err(|error| AppError::io(format!("Could not write the dataset file: {error}")))?;
        self.count += 1;
        self.bytes += line.len() as u64 + 1;
        Ok(())
    }

    pub fn finish(mut self) -> AppResult<(u64, u64)> {
        self.writer.flush().map_err(|error| {
            AppError::io(format!(
                "Could not finish writing the dataset file: {error}"
            ))
        })?;
        Ok((self.count, self.bytes))
    }

    pub fn count(&self) -> u64 {
        self.count
    }
}

pub fn write_records_to_jsonl(path: &Path, records: &[Record]) -> AppResult<(u64, u64)> {
    let mut writer = JsonlWriter::create(path)?;
    for record in records {
        writer.write_record(record)?;
    }
    writer.finish()
}

pub struct DatasetPreview {
    pub lines: Vec<String>,
    pub total_count: u64,
    pub has_names: bool,
}

pub fn preview_dataset(path: &Path, limit: usize, delimiter: char) -> AppResult<DatasetPreview> {
    let mut stream = RecordStream::open(path)?;
    let mut lines = Vec::new();
    let mut total = 0u64;
    let mut has_names = false;
    while let Some(record) = stream.next_record()? {
        total += 1;
        if record.name().is_some() {
            has_names = true;
        }
        if lines.len() < limit {
            lines.push(record.display(delimiter));
        }
    }
    Ok(DatasetPreview {
        lines,
        total_count: total,
        has_names,
    })
}
