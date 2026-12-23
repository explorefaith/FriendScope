use friendscope_core::{
    AppError, CancelToken, DataFormat, Delimiter, NoopProgress, ProgressSink, Record,
};
use friendscope_files::fsutil::{atomic_write, copy_utf8_to_file, unique_name};
use friendscope_files::record_io::write_records_to_jsonl;
use friendscope_files::{
    count_records, create_dataset_file, detect_format, export_dataset_to_file, parse_creator_input,
    parse_external_file, plan_divide, preview_clean, preview_dataset, read_records, run_clean,
    run_divide, write_creator_export, CleanerOptions, CreatorMode, CreatorRequest, FormattedWriter,
};
use std::fs;
use std::io::Cursor;
use std::path::Path;

fn write_records(path: &Path, records: &[&[&str]]) {
    let mut writer = friendscope_files::JsonlWriter::create(path).unwrap();
    for fields in records {
        let record = Record::new(fields.iter().map(|value| value.to_string()).collect());
        writer.write_record(&record).unwrap();
    }
    writer.finish().unwrap();
}

struct CountingProgress {
    total: std::sync::atomic::AtomicU64,
    reports: std::sync::atomic::AtomicU64,
}

impl CountingProgress {
    fn new() -> Self {
        Self {
            total: std::sync::atomic::AtomicU64::new(0),
            reports: std::sync::atomic::AtomicU64::new(0),
        }
    }
}

impl ProgressSink for CountingProgress {
    fn set_total(&self, total: u64) {
        self.total.store(total, std::sync::atomic::Ordering::SeqCst);
    }

    fn set_message(&self, _message: &str) {}

    fn report(&self, _processed: u64, _success: u64, _skipped: u64, _errors: u64) {
        self.reports
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    }
}

#[test]
fn detect_format_uses_extension_and_content() {
    let directory = tempfile::tempdir().unwrap();
    let txt = directory.path().join("raw.txt");
    fs::write(&txt, "hello").unwrap();
    assert_eq!(detect_format("people.csv", &txt).unwrap(), DataFormat::Csv);
    assert_eq!(
        detect_format("people.unknown", &txt).unwrap(),
        DataFormat::Txt
    );
    let json = directory.path().join("payload.bin");
    fs::write(&json, "  [\"a\"]").unwrap();
    assert_eq!(detect_format("payload", &json).unwrap(), DataFormat::Json);
}

#[test]
fn parses_plain_text_with_detected_delimiter() {
    let directory = tempfile::tempdir().unwrap();
    let raw = directory.path().join("friends.txt");
    let dest = directory.path().join("out.jsonl");
    fs::write(&raw, "\u{feff}1001|Alice\n1002|Bob\n1003|\n").unwrap();
    let result = parse_external_file(
        &raw,
        "friends.txt",
        &dest,
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(result.format, DataFormat::Txt);
    assert_eq!(result.delimiter, Delimiter::Pipe);
    assert_eq!(result.record_count, 3);
    assert!(result.has_names);
    let preview = preview_dataset(&dest, 10, '|').unwrap();
    assert_eq!(preview.lines, vec!["1001|Alice", "1002|Bob", "1003|"]);
    assert_eq!(preview.total_count, 3);
    assert!(preview.has_names);
}

#[test]
fn parses_csv_and_skips_header() {
    let directory = tempfile::tempdir().unwrap();
    let raw = directory.path().join("friends.csv");
    let dest = directory.path().join("out.jsonl");
    fs::write(&raw, "id,name\n1001,Alice\n1002,\"Smith, Bob\"\n").unwrap();
    let result = parse_external_file(
        &raw,
        "friends.csv",
        &dest,
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(result.format, DataFormat::Csv);
    assert_eq!(result.delimiter, Delimiter::Comma);
    assert_eq!(result.record_count, 2);
    assert!(result.has_names);
    let mut seen = Vec::new();
    read_records(&dest, |record| {
        seen.push(record.display('|'));
        Ok(())
    })
    .unwrap();
    assert_eq!(seen, vec!["1001|Alice", "1002|Smith, Bob"]);
}

#[test]
fn parses_json_records_in_supported_shapes() {
    let directory = tempfile::tempdir().unwrap();
    let raw = directory.path().join("friends.json");
    let dest = directory.path().join("out.jsonl");
    fs::write(
        &raw,
        r#"[{"id":"1001","name":"Alice"},["1002","Bob"],"1003",{"fields":["1004","Carol","extra"]}]"#,
    )
    .unwrap();
    let result = parse_external_file(
        &raw,
        "friends.json",
        &dest,
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(result.format, DataFormat::Json);
    assert_eq!(result.record_count, 4);
    assert!(result.has_names);
    let preview = preview_dataset(&dest, 10, ',').unwrap();
    assert_eq!(
        preview.lines,
        vec!["1001,Alice", "1002,Bob", "1003", "1004,Carol,extra"]
    );
}

#[test]
fn rejects_malformed_csv_and_json_and_removes_partial_output() {
    let directory = tempfile::tempdir().unwrap();
    let dest = directory.path().join("out.jsonl");
    let bad_json = directory.path().join("bad.json");
    fs::write(&bad_json, r#"[{"id":"1001"}, {"name":"missing id"}]"#).unwrap();
    let error = parse_external_file(
        &bad_json,
        "bad.json",
        &dest,
        &NoopProgress,
        &CancelToken::new(),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind, friendscope_core::ErrorKind::InvalidInput);
    assert!(!dest.exists());
    fs::write(&bad_json, "[1,2,").unwrap();
    let error = parse_external_file(
        &bad_json,
        "bad.json",
        &dest,
        &NoopProgress,
        &CancelToken::new(),
    )
    .err()
    .unwrap();
    assert_eq!(error.kind, friendscope_core::ErrorKind::InvalidInput);
    assert!(!dest.exists());
}

#[test]
fn copy_rejects_invalid_utf8_and_handles_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let dest = directory.path().join("import.txt");
    let mut invalid = Cursor::new(vec![0xff, 0xfe, 0xfd]);
    let error = copy_utf8_to_file(
        &mut invalid,
        &dest,
        Some(3),
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap_err();
    assert_eq!(error.kind, friendscope_core::ErrorKind::Encoding);
    let token = CancelToken::new();
    token.cancel();
    let mut valid = Cursor::new(b"hello".to_vec());
    let error = copy_utf8_to_file(&mut valid, &dest, Some(5), &NoopProgress, &token).unwrap_err();
    assert!(error.is_cancelled());
    let token = CancelToken::new();
    let mut valid = Cursor::new("héllo".as_bytes().to_vec());
    let written = copy_utf8_to_file(&mut valid, &dest, None, &NoopProgress, &token).unwrap();
    assert_eq!(written, "héllo".len() as u64);
    assert_eq!(fs::read_to_string(&dest).unwrap(), "héllo");
}

#[test]
fn cleaner_preview_reports_duplicates_empty_and_sorting() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[
            &[" 1001 ", " Alice "],
            &["1001", "Alice"],
            &["", ""],
            &["1002", "Bob"],
        ],
    );
    let options = CleanerOptions {
        trim: true,
        remove_empty: false,
        sort: false,
    };
    let preview = preview_clean(&source, &options, ',', 10).unwrap();
    assert_eq!(preview.total, 4);
    assert_eq!(preview.kept, 3);
    assert_eq!(preview.removed_duplicates, 1);
    assert_eq!(preview.removed_empty, 0);
    assert_eq!(preview.samples[0], "1001,Alice");
    assert_eq!(preview.samples[1], "(empty line)");
    let options = CleanerOptions {
        trim: true,
        remove_empty: true,
        sort: true,
    };
    let preview = preview_clean(&source, &options, ',', 10).unwrap();
    assert_eq!(preview.kept, 2);
    assert_eq!(preview.removed_empty, 1);
    assert_eq!(preview.samples, vec!["1001,Alice", "1002,Bob"]);
}

#[test]
fn cleaner_run_preserves_order_and_writes_atomic_output() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    let dest = directory.path().join("clean.jsonl");
    write_records(
        &source,
        &[&["1002", "Bob"], &["1001", "Alice"], &["1002", "Bob"]],
    );
    let options = CleanerOptions::default();
    let token = CancelToken::new();
    let progress = CountingProgress::new();
    let stats = run_clean(&source, &dest, &options, ',', &progress, &token).unwrap();
    assert_eq!(stats.total, 3);
    assert_eq!(stats.kept, 2);
    assert_eq!(stats.removed_duplicates, 1);
    assert!(progress.reports.load(std::sync::atomic::Ordering::SeqCst) > 0);
    let preview = preview_dataset(&dest, 10, ',').unwrap();
    assert_eq!(preview.lines, vec!["1002,Bob", "1001,Alice"]);

    let token = CancelToken::new();
    token.cancel();
    let error = run_clean(&source, &dest, &options, ',', &NoopProgress, &token)
        .err()
        .unwrap();
    assert!(error.is_cancelled());
    assert!(!dest.exists());
}

#[test]
fn creator_validates_entries_and_builds_files() {
    let error = parse_creator_input("  \n ", CreatorMode::Lines, Delimiter::Comma).unwrap_err();
    assert_eq!(error.kind, friendscope_core::ErrorKind::Validation);
    let error = parse_creator_input("bad id", CreatorMode::Ids, Delimiter::Comma).unwrap_err();
    assert!(error.message.contains("Line 1"));
    let error =
        parse_creator_input("1001 Alice", CreatorMode::IdName, Delimiter::Comma).unwrap_err();
    assert!(error.message.contains("comma"));
    let error = parse_creator_input("1001,Alice,Extra", CreatorMode::IdName, Delimiter::Comma);
    assert!(error.is_err());
    let records = parse_creator_input("1001\n1002\n", CreatorMode::Ids, Delimiter::Comma).unwrap();
    assert_eq!(records.len(), 2);
    let records = parse_creator_input(
        "1001,Alice\n1002,Bob",
        CreatorMode::IdName,
        Delimiter::Comma,
    )
    .unwrap();
    assert_eq!(records[1].name(), Some("Bob"));
    let records =
        parse_creator_input("line one\n\nline two", CreatorMode::Lines, Delimiter::Comma).unwrap();
    assert_eq!(records.len(), 3);
    assert!(records[1].is_empty());
}

#[test]
fn creator_output_supports_txt_csv_and_json() {
    let directory = tempfile::tempdir().unwrap();
    for (format, extension, expected_prefix) in [
        (DataFormat::Txt, "txt", "1001,Alice\n"),
        (DataFormat::Csv, "csv", "id,name\n"),
        (DataFormat::Json, "json", "[\n"),
    ] {
        let request = CreatorRequest {
            text: "1001,Alice\n1002,Bob".to_string(),
            mode: CreatorMode::IdName,
            delimiter: Delimiter::Comma,
            format,
        };
        let temp = directory.path().join(format!("temp-{extension}.jsonl"));
        let outcome = create_dataset_file(&request, &temp).unwrap();
        assert_eq!(outcome.record_count, 2);
        assert!(outcome.has_names);
        assert!(outcome.bytes > 0);
        assert_eq!(count_records(&temp).unwrap(), 2);
        let export = directory.path().join(format!("export.{extension}"));
        let (count, bytes, has_names) = write_creator_export(&request, &export).unwrap();
        assert_eq!(count, 2);
        assert!(bytes > 0);
        assert!(has_names);
        let content = fs::read_to_string(&export).unwrap();
        assert!(content.starts_with(expected_prefix), "{content}");
    }
}

#[test]
fn export_writes_all_formats_and_rejects_cancellation() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(&source, &[&["1001", "Alice"], &["1002", "Bob"]]);
    let csv = directory.path().join("out.csv");
    let stats = export_dataset_to_file(
        &source,
        &csv,
        DataFormat::Csv,
        Delimiter::Comma,
        true,
        true,
        Some(2),
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(stats.records, 2);
    let csv_text = fs::read_to_string(&csv).unwrap();
    assert!(csv_text.starts_with("id,name\n"));
    assert!(csv_text.contains("1002,Bob"));
    let json = directory.path().join("out.json");
    export_dataset_to_file(
        &source,
        &json,
        DataFormat::Json,
        Delimiter::Comma,
        true,
        false,
        None,
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    let parsed: serde_json::Value =
        serde_json::from_str(&fs::read_to_string(&json).unwrap()).unwrap();
    assert_eq!(parsed[0]["id"], "1001");
    assert_eq!(parsed[1]["name"], "Bob");
    let token = CancelToken::new();
    token.cancel();
    let failed = directory.path().join("out.txt");
    assert!(export_dataset_to_file(
        &source,
        &failed,
        DataFormat::Txt,
        Delimiter::Comma,
        false,
        false,
        None,
        &NoopProgress,
        &token
    )
    .is_err());
    assert!(!failed.exists());
}

#[test]
fn formatted_json_handles_empty_dataset() {
    let mut buffer = Vec::new();
    let writer = FormattedWriter::new(
        &mut buffer,
        DataFormat::Json,
        Delimiter::Comma,
        false,
        false,
    )
    .unwrap();
    writer.finish().unwrap();
    assert_eq!(String::from_utf8(buffer).unwrap(), "[\n]\n");
}

#[test]
fn divider_plan_distributes_remainder_and_validates_bounds() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    let rows: Vec<Vec<String>> = (1..=10).map(|index| vec![index.to_string()]).collect();
    let refs: Vec<Vec<&str>> = rows
        .iter()
        .map(|fields| fields.iter().map(String::as_str).collect())
        .collect();
    let slices: Vec<&[&str]> = refs.iter().map(Vec::as_slice).collect();
    write_records(&source, &slices);
    let plan = plan_divide(&source, 3, "friends.csv", DataFormat::Csv).unwrap();
    assert_eq!(plan.total, 10);
    assert_eq!(
        plan.parts
            .iter()
            .map(|part| part.count)
            .collect::<Vec<u64>>(),
        vec![4, 3, 3]
    );
    assert_eq!(plan.parts[0].name, "friends-part-01.csv");
    assert!(plan_divide(&source, 1, "friends.csv", DataFormat::Csv).is_err());
    assert!(plan_divide(&source, 51, "friends.csv", DataFormat::Csv).is_err());
    assert!(plan_divide(&source, 11, "friends.csv", DataFormat::Csv).is_err());
    let empty = directory.path().join("empty.jsonl");
    write_records(&empty, &[]);
    assert!(plan_divide(&empty, 2, "empty", DataFormat::Txt).is_err());
}

#[test]
fn divider_writes_ordered_non_overlapping_parts() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[&["1"], &["2"], &["3"], &["4"], &["5"], &["6"], &["7"]],
    );
    let plan = plan_divide(&source, 3, "data.txt", DataFormat::Txt).unwrap();
    assert_eq!(
        plan.parts
            .iter()
            .map(|part| part.count)
            .collect::<Vec<u64>>(),
        vec![3, 2, 2]
    );
    let temp_dir = directory.path().join("tmp");
    let published = directory.path().join("published");
    fs::create_dir_all(&published).unwrap();
    let stats = run_divide(
        &source,
        &plan,
        DataFormat::Txt,
        Delimiter::Comma,
        false,
        &temp_dir,
        &NoopProgress,
        &CancelToken::new(),
        |name, temp| {
            fs::rename(temp, published.join(name)).map_err(|error| AppError::io(error.to_string()))
        },
    )
    .unwrap();
    assert_eq!(stats.total, 7);
    assert_eq!(stats.files.len(), 3);
    let contents: Vec<String> = plan
        .parts
        .iter()
        .map(|part| fs::read_to_string(published.join(&part.name)).unwrap())
        .collect();
    assert_eq!(contents[0], "1\n2\n3\n");
    assert_eq!(contents[1], "4\n5\n");
    assert_eq!(contents[2], "6\n7\n");
}

#[test]
fn unique_names_avoid_collisions() {
    let mut taken = std::collections::HashSet::new();
    assert_eq!(unique_name(&mut taken, "friends.txt"), "friends.txt");
    assert_eq!(unique_name(&mut taken, "friends.txt"), "friends-2.txt");
    assert_eq!(unique_name(&mut taken, "friends.txt"), "friends-3.txt");
    assert_eq!(unique_name(&mut taken, "notes"), "notes");
    assert_eq!(unique_name(&mut taken, "notes"), "notes-2");
}

#[test]
fn atomic_write_replaces_target_and_handles_empty_content() {
    let directory = tempfile::tempdir().unwrap();
    let target = directory.path().join("nested").join("file.bin");
    atomic_write(&target, b"first").unwrap();
    assert_eq!(fs::read(&target).unwrap(), b"first");
    atomic_write(&target, b"").unwrap();
    assert!(fs::read(&target).unwrap().is_empty());
}

#[test]
fn streams_large_datasets_without_loading_everything() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("large.jsonl");
    let mut writer = friendscope_files::JsonlWriter::create(&source).unwrap();
    for index in 0..25_000u64 {
        writer
            .write_record(&Record::new(vec![
                format!("{index:06}"),
                "Name".to_string(),
            ]))
            .unwrap();
    }
    writer.finish().unwrap();
    assert_eq!(count_records(&source).unwrap(), 25_000);
    let dest = directory.path().join("clean.jsonl");
    let options = CleanerOptions {
        trim: true,
        remove_empty: true,
        sort: false,
    };
    let stats = run_clean(
        &source,
        &dest,
        &options,
        ',',
        &NoopProgress,
        &CancelToken::new(),
    )
    .unwrap();
    assert_eq!(stats.total, 25_000);
    assert_eq!(stats.kept, 25_000);
    assert_eq!(count_records(&dest).unwrap(), 25_000);
    let plan = plan_divide(&dest, 4, "large.csv", DataFormat::Csv).unwrap();
    assert_eq!(
        plan.parts.iter().map(|part| part.count).sum::<u64>(),
        25_000
    );
    assert_eq!(plan.parts[0].count, 6250);
}

#[test]
fn truncated_jsonl_is_reported_as_damaged() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("broken.jsonl");
    write_records(&source, &[&["1001", "Alice"]]);
    let mut content = fs::read_to_string(&source).unwrap();
    content.push_str("[\"truncated\"\n");
    fs::write(&source, content).unwrap();
    let error = count_records(&source).err().unwrap();
    assert_eq!(error.kind, friendscope_core::ErrorKind::Io);
    assert!(error.message.contains("line 2"));
    assert!(write_records_to_jsonl(&source, &[Record::single("1001")]).is_ok());
    assert_eq!(count_records(&source).unwrap(), 1);
}
