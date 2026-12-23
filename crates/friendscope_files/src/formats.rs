use crate::record_io::{count_records, JsonlWriter, RecordStream};
use friendscope_core::{
    AppError, AppResult, CancelToken, DataFormat, Delimiter, ProgressSink, Record,
};
use serde::de::{self, DeserializeSeed, SeqAccess, Visitor};
use serde_json::Value;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, BufWriter, Read, Write};
use std::path::Path;

pub struct ImportResult {
    pub format: DataFormat,
    pub delimiter: Delimiter,
    pub record_count: u64,
    pub has_names: bool,
    pub size_bytes: u64,
}

pub fn detect_format(display_name: &str, raw_path: &Path) -> AppResult<DataFormat> {
    if let Some(format) = DataFormat::from_extension(display_name) {
        return Ok(format);
    }
    let mut file = File::open(raw_path)
        .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
    let mut buffer = [0u8; 512];
    let read = file
        .read(&mut buffer)
        .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
    let prefix = String::from_utf8_lossy(&buffer[..read]);
    let trimmed = prefix.trim_start_matches('\u{feff}').trim_start();
    if trimmed.starts_with('[') {
        Ok(DataFormat::Json)
    } else {
        Ok(DataFormat::Txt)
    }
}

fn detect_text_delimiter(reader: &mut BufReader<File>) -> AppResult<Delimiter> {
    let mut scores = [0u64; 4];
    let mut sample = String::new();
    let mut lines = 0usize;
    loop {
        sample.clear();
        let read = reader
            .read_line(&mut sample)
            .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
        if read == 0 || lines >= 200 {
            break;
        }
        let line = sample.trim_end_matches(['\n', '\r']);
        if line.trim().is_empty() {
            continue;
        }
        lines += 1;
        for (index, delimiter) in Delimiter::ALL.iter().enumerate() {
            scores[index] += line.matches(delimiter.as_char()).count() as u64;
        }
    }
    let mut best_index = 0usize;
    let mut best_score = 0u64;
    for (index, score) in scores.iter().enumerate() {
        if *score > best_score {
            best_score = *score;
            best_index = index;
        }
    }
    if best_score == 0 {
        Ok(Delimiter::Comma)
    } else {
        Ok(Delimiter::ALL[best_index])
    }
}

pub fn parse_external_file(
    raw_path: &Path,
    display_name: &str,
    dest_jsonl: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<ImportResult> {
    let format = detect_format(display_name, raw_path)?;
    let size_bytes = fs::metadata(raw_path)
        .map(|metadata| metadata.len())
        .unwrap_or(0);
    let result = (|| -> AppResult<ImportResult> {
        progress.set_message("Reading and validating records…");
        let mut writer = JsonlWriter::create(dest_jsonl)?;
        let (delimiter, has_names) = match format {
            DataFormat::Txt => {
                let mut probe = BufReader::new(File::open(raw_path).map_err(|error| {
                    AppError::io(format!("Could not read the selected file: {error}"))
                })?);
                let delimiter = detect_text_delimiter(&mut probe)?;
                let has_names = parse_txt(raw_path, delimiter, &mut writer, progress, cancel)?;
                (delimiter, has_names)
            }
            DataFormat::Csv => {
                let delimiter = if display_name.to_ascii_lowercase().ends_with(".tsv") {
                    Delimiter::Tab
                } else {
                    Delimiter::Comma
                };
                let has_names = parse_csv(raw_path, delimiter, &mut writer, progress, cancel)?;
                (delimiter, has_names)
            }
            DataFormat::Json => {
                let has_names = parse_json(raw_path, &mut writer, progress, cancel)?;
                (Delimiter::Comma, has_names)
            }
        };
        let (record_count, _bytes) = writer.finish()?;
        Ok(ImportResult {
            format,
            delimiter,
            record_count,
            has_names,
            size_bytes,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest_jsonl);
    }
    result
}

fn parse_txt(
    raw_path: &Path,
    delimiter: Delimiter,
    writer: &mut JsonlWriter,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<bool> {
    let file = File::open(raw_path)
        .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
    let mut reader = BufReader::new(file);
    let mut line = String::new();
    let mut has_names = false;
    let mut processed = 0u64;
    let mut first = true;
    loop {
        cancel.check()?;
        line.clear();
        let read = reader
            .read_line(&mut line)
            .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
        if read == 0 {
            break;
        }
        let mut content = line.trim_end_matches(['\n', '\r']).to_string();
        if first {
            if let Some(stripped) = content.strip_prefix('\u{feff}') {
                content = stripped.to_string();
            }
            first = false;
        }
        let fields: Vec<String> = content
            .split(delimiter.as_char())
            .map(|field| field.to_string())
            .collect();
        let record = Record::new(fields);
        if record.name().is_some() {
            has_names = true;
        }
        writer.write_record(&record)?;
        processed += 1;
        if processed.is_multiple_of(256) {
            progress.report(processed, processed, 0, 0);
        }
    }
    progress.report(processed, processed, 0, 0);
    Ok(has_names)
}

fn is_csv_header(fields: &[String]) -> bool {
    if fields.is_empty() {
        return false;
    }
    let first = fields[0].trim().to_ascii_lowercase();
    if !matches!(first.as_str(), "id" | "user_id" | "uid" | "identifier") {
        return false;
    }
    if fields.len() == 1 {
        return true;
    }
    let second = fields[1].trim().to_ascii_lowercase();
    matches!(
        second.as_str(),
        "name" | "full_name" | "display_name" | "username"
    )
}

fn parse_csv(
    raw_path: &Path,
    delimiter: Delimiter,
    writer: &mut JsonlWriter,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<bool> {
    let file = File::open(raw_path)
        .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
    let mut reader = csv::ReaderBuilder::new()
        .has_headers(false)
        .flexible(true)
        .delimiter(delimiter.as_char() as u8)
        .from_reader(BufReader::new(file));
    let mut record = csv::StringRecord::new();
    let mut has_names = false;
    let mut processed = 0u64;
    let mut first = true;
    loop {
        cancel.check()?;
        let has_more = reader.read_record(&mut record).map_err(|error| {
            AppError::invalid_input(format!(
                "The CSV file is malformed near record {}: {}",
                processed + 1,
                error
            ))
        })?;
        if !has_more {
            break;
        }
        let mut fields: Vec<String> = record.iter().map(|value| value.to_string()).collect();
        if first {
            if let Some(stripped) = fields
                .first()
                .and_then(|value| value.strip_prefix('\u{feff}'))
            {
                fields[0] = stripped.to_string();
            }
            first = false;
            if is_csv_header(&fields) {
                continue;
            }
        }
        if fields.is_empty() {
            fields.push(String::new());
        }
        let parsed = Record::new(fields);
        if parsed.name().is_some() {
            has_names = true;
        }
        writer.write_record(&parsed)?;
        processed += 1;
        if processed.is_multiple_of(256) {
            progress.report(processed, processed, 0, 0);
        }
    }
    progress.report(processed, processed, 0, 0);
    Ok(has_names)
}

struct JsonRecordSeed<'a> {
    writer: &'a mut JsonlWriter,
    progress: &'a dyn ProgressSink,
    cancel: &'a CancelToken,
    error: Option<AppError>,
    processed: u64,
    has_names: bool,
}

struct JsonArrayVisitor<'a, 'b> {
    seed: &'a mut JsonRecordSeed<'b>,
}

impl<'de, 'b> DeserializeSeed<'de> for &mut JsonRecordSeed<'b> {
    type Value = ();

    fn deserialize<D>(self, deserializer: D) -> Result<(), D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_seq(JsonArrayVisitor { seed: self })
    }
}

fn value_to_text(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(text.clone()),
        Value::Number(number) => Some(number.to_string()),
        _ => None,
    }
}

fn json_value_to_record(value: &Value) -> Result<Record, String> {
    match value {
        Value::String(text) => Ok(Record::single(text.clone())),
        Value::Array(items) => {
            if items.is_empty() {
                return Ok(Record::new(vec![String::new()]));
            }
            let mut fields = Vec::with_capacity(items.len());
            for item in items {
                let text = value_to_text(item)
                    .ok_or_else(|| "array entries must be strings or numbers".to_string())?;
                fields.push(text);
            }
            Ok(Record::new(fields))
        }
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("fields") {
                let mut fields = Vec::with_capacity(items.len());
                for item in items {
                    let text = value_to_text(item)
                        .ok_or_else(|| "fields entries must be strings or numbers".to_string())?;
                    fields.push(text);
                }
                return Ok(Record::new(fields));
            }
            let id = map
                .get("id")
                .and_then(value_to_text)
                .ok_or_else(|| "object records need a string or numeric id field".to_string())?;
            let name = map.get("name").and_then(value_to_text);
            let mut fields = vec![id];
            if let Some(name) = name {
                fields.push(name);
            }
            Ok(Record::new(fields))
        }
        _ => Err(
            "each record must be a string, an array of strings, or an object with an id field"
                .to_string(),
        ),
    }
}

impl<'de, 'b> Visitor<'de> for JsonArrayVisitor<'_, 'b> {
    type Value = ();

    fn expecting(&self, formatter: &mut std::fmt::Formatter) -> std::fmt::Result {
        formatter.write_str("a JSON array of records")
    }

    fn visit_seq<A>(self, mut seq: A) -> Result<(), A::Error>
    where
        A: SeqAccess<'de>,
    {
        let mut index = 0u64;
        loop {
            if let Some(error) = &self.seed.error {
                return Err(de::Error::custom(error.message.clone()));
            }
            if self.seed.cancel.is_cancelled() {
                self.seed.error = Some(AppError::cancelled());
                return Err(de::Error::custom("cancelled"));
            }
            let next = seq.next_element::<Value>();
            let value = match next {
                Ok(Some(value)) => value,
                Ok(None) => break,
                Err(error) => return Err(error),
            };
            index += 1;
            match json_value_to_record(&value) {
                Ok(record) => {
                    if record.name().is_some() {
                        self.seed.has_names = true;
                    }
                    if let Err(error) = self.seed.writer.write_record(&record) {
                        self.seed.error = Some(error);
                        return Err(de::Error::custom("write failed"));
                    }
                    self.seed.processed += 1;
                    if self.seed.processed.is_multiple_of(256) {
                        self.seed
                            .progress
                            .report(self.seed.processed, self.seed.processed, 0, 0);
                    }
                }
                Err(message) => {
                    self.seed.error = Some(AppError::invalid_input(format!(
                        "JSON record {index} is malformed: {message}."
                    )));
                    return Err(de::Error::custom("invalid record"));
                }
            }
        }
        Ok(())
    }
}

fn parse_json(
    raw_path: &Path,
    writer: &mut JsonlWriter,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<bool> {
    let file = File::open(raw_path)
        .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
    let mut reader = BufReader::new(file);
    let mut deserializer = serde_json::Deserializer::from_reader(&mut reader);
    let mut seed = JsonRecordSeed {
        writer,
        progress,
        cancel,
        error: None,
        processed: 0,
        has_names: false,
    };
    let outcome = (&mut seed).deserialize(&mut deserializer);
    if let Some(error) = seed.error.take() {
        return Err(error);
    }
    if let Err(error) = outcome {
        return Err(AppError::invalid_input(format!(
            "The JSON file is malformed: {error}"
        )));
    }
    if let Err(error) = deserializer.end() {
        return Err(AppError::invalid_input(format!(
            "The JSON file contains unexpected trailing data: {error}"
        )));
    }
    progress.report(seed.processed, seed.processed, 0, 0);
    Ok(seed.has_names)
}

#[allow(clippy::large_enum_variant)]
pub enum FormattedWriter<W: Write> {
    Txt {
        writer: W,
        delimiter: char,
    },
    Csv {
        writer: csv::Writer<W>,
        has_names: bool,
    },
    Json {
        writer: W,
        has_names: bool,
        first: bool,
        finished: bool,
    },
}

impl<W: Write> FormattedWriter<W> {
    pub fn new(
        mut writer: W,
        format: DataFormat,
        delimiter: Delimiter,
        has_names: bool,
        include_header: bool,
    ) -> AppResult<Self> {
        match format {
            DataFormat::Txt => Ok(Self::Txt {
                writer,
                delimiter: delimiter.as_char(),
            }),
            DataFormat::Csv => {
                let mut csv_writer = csv::WriterBuilder::new()
                    .has_headers(false)
                    .delimiter(delimiter.as_char() as u8)
                    .from_writer(writer);
                if include_header {
                    let header: Vec<&str> = if has_names {
                        vec!["id", "name"]
                    } else {
                        vec!["id"]
                    };
                    csv_writer.write_record(&header).map_err(|error| {
                        AppError::io(format!("Could not write the CSV header: {error}"))
                    })?;
                }
                Ok(Self::Csv {
                    writer: csv_writer,
                    has_names,
                })
            }
            DataFormat::Json => {
                writer.write_all(b"[\n").map_err(|error| {
                    AppError::io(format!("Could not write the JSON output: {error}"))
                })?;
                Ok(Self::Json {
                    writer,
                    has_names,
                    first: true,
                    finished: false,
                })
            }
        }
    }

    pub fn write_record(&mut self, record: &Record) -> AppResult<()> {
        match self {
            Self::Txt { writer, delimiter } => {
                let line = record
                    .fields
                    .iter()
                    .map(|field| field.replace(['\n', '\r'], " "))
                    .collect::<Vec<String>>()
                    .join(&delimiter.to_string());
                writer.write_all(line.as_bytes()).map_err(|error| {
                    AppError::io(format!("Could not write the text output: {error}"))
                })?;
                writer.write_all(b"\n").map_err(|error| {
                    AppError::io(format!("Could not write the text output: {error}"))
                })?;
                Ok(())
            }
            Self::Csv { writer, has_names } => {
                let mut fields = record.fields.clone();
                if *has_names && fields.len() == 1 {
                    fields.push(String::new());
                }
                if fields.is_empty() {
                    fields.push(String::new());
                }
                writer.write_record(&fields).map_err(|error| {
                    AppError::io(format!("Could not write the CSV output: {error}"))
                })
            }
            Self::Json {
                writer,
                has_names,
                first,
                finished,
            } => {
                if *finished {
                    return Err(AppError::internal("The JSON output is already closed."));
                }
                let encoded = if *has_names {
                    let mut object = serde_json::Map::new();
                    object.insert(
                        "id".to_string(),
                        Value::String(record.fields.first().cloned().unwrap_or_default()),
                    );
                    if let Some(name) = record.fields.get(1) {
                        object.insert("name".to_string(), Value::String(name.clone()));
                    }
                    if record.fields.len() > 2 {
                        object.insert(
                            "fields".to_string(),
                            Value::Array(
                                record
                                    .fields
                                    .iter()
                                    .map(|field| Value::String(field.clone()))
                                    .collect(),
                            ),
                        );
                    }
                    Value::Object(object)
                } else if record.fields.len() <= 1 {
                    Value::String(record.fields.first().cloned().unwrap_or_default())
                } else {
                    Value::Array(
                        record
                            .fields
                            .iter()
                            .map(|field| Value::String(field.clone()))
                            .collect(),
                    )
                };
                let text = serde_json::to_string(&encoded).map_err(|error| {
                    AppError::internal(format!("Could not encode a JSON record: {error}"))
                })?;
                if *first {
                    *first = false;
                } else {
                    writer.write_all(b",\n").map_err(|error| {
                        AppError::io(format!("Could not write the JSON output: {error}"))
                    })?;
                }
                writer.write_all(b"  ").map_err(|error| {
                    AppError::io(format!("Could not write the JSON output: {error}"))
                })?;
                writer.write_all(text.as_bytes()).map_err(|error| {
                    AppError::io(format!("Could not write the JSON output: {error}"))
                })?;
                Ok(())
            }
        }
    }

    pub fn finish(mut self) -> AppResult<()> {
        match &mut self {
            Self::Txt { writer, .. } => writer.flush().map_err(|error| {
                AppError::io(format!("Could not finish the text output: {error}"))
            }),
            Self::Csv { writer, .. } => writer
                .flush()
                .map_err(|error| AppError::io(format!("Could not finish the CSV output: {error}"))),
            Self::Json {
                writer,
                first,
                finished,
                ..
            } => {
                if *finished {
                    return Ok(());
                }
                *finished = true;
                if !*first {
                    writer.write_all(b"\n").map_err(|error| {
                        AppError::io(format!("Could not finish the JSON output: {error}"))
                    })?;
                }
                writer.write_all(b"]\n").map_err(|error| {
                    AppError::io(format!("Could not finish the JSON output: {error}"))
                })?;
                writer.flush().map_err(|error| {
                    AppError::io(format!("Could not finish the JSON output: {error}"))
                })
            }
        }
    }
}

pub struct ExportStats {
    pub records: u64,
    pub bytes: u64,
}

#[allow(clippy::too_many_arguments)]
pub fn export_dataset_to_file(
    source: &Path,
    dest_temp: &Path,
    format: DataFormat,
    delimiter: Delimiter,
    has_names: bool,
    include_header: bool,
    expected_total: Option<u64>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<ExportStats> {
    let result = (|| -> AppResult<ExportStats> {
        let total = match expected_total {
            Some(total) => total,
            None => count_records(source)?,
        };
        if total > 0 {
            progress.set_total(total);
        }
        progress.set_message("Preparing the exported file…");
        let file = File::create(dest_temp).map_err(|error| {
            AppError::io(format!("Could not prepare the exported file: {error}"))
        })?;
        let mut writer = FormattedWriter::new(
            BufWriter::new(file),
            format,
            delimiter,
            has_names,
            include_header,
        )?;
        let mut stream = RecordStream::open(source)?;
        let mut processed = 0u64;
        while let Some(record) = stream.next_record()? {
            cancel.check()?;
            writer.write_record(&record)?;
            processed += 1;
            if processed.is_multiple_of(256) {
                progress.report(processed, processed, 0, 0);
            }
        }
        writer.finish()?;
        progress.report(processed, processed, 0, 0);
        let bytes = fs::metadata(dest_temp)
            .map(|metadata| metadata.len())
            .unwrap_or(0);
        Ok(ExportStats {
            records: processed,
            bytes,
        })
    })();
    if result.is_err() {
        let _ = fs::remove_file(dest_temp);
    }
    result
}
