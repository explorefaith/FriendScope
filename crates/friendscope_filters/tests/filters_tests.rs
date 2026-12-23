use friendscope_core::{CancelToken, DataFormat, Delimiter, NoopProgress, Record};
use friendscope_files::{count_records, preview_dataset, JsonlWriter};
use friendscope_filters::{
    copy_filtered, filter_preview, filter_run, plan_id_separation, plan_name_separation,
    planned_id_output_names, planned_name_output_names, run_id_separation, run_name_separation,
    FilterCriteria, FilterMode, FilterSide,
};
use std::fs;
use std::path::Path;

fn write_records(path: &Path, records: &[&[&str]]) {
    let mut writer = JsonlWriter::create(path).unwrap();
    for fields in records {
        let record = Record::new(fields.iter().map(|value| value.to_string()).collect());
        writer.write_record(&record).unwrap();
    }
    writer.finish().unwrap();
}

fn criteria(mode: FilterMode, include: bool, keywords: &[&str]) -> FilterCriteria {
    let raw: Vec<String> = keywords.iter().map(|value| value.to_string()).collect();
    FilterCriteria::new(mode, include, &raw).unwrap()
}

#[test]
fn criteria_reject_empty_and_invalid_keywords() {
    assert!(FilterCriteria::new(FilterMode::ExactId, true, &[]).is_err());
    assert!(FilterCriteria::new(FilterMode::ExactId, true, &[" ".to_string()]).is_err());
    assert!(FilterCriteria::new(FilterMode::ExactId, true, &["has space".to_string()]).is_err());
    let duplicate = FilterCriteria::new(
        FilterMode::NameCaseInsensitive,
        true,
        &["Alice".to_string(), "alice".to_string()],
    )
    .unwrap();
    assert_eq!(duplicate.keywords.len(), 1);
    let combined = criteria(FilterMode::ExactId, true, &["1001", " 1002 ", "1001"]);
    assert_eq!(combined.keywords, vec!["1001", "1002"]);
}

#[test]
fn exact_and_partial_id_matching() {
    let exact = criteria(FilterMode::ExactId, true, &["1001"]);
    assert!(exact.selected(&Record::new(vec!["1001".to_string(), "Alice".to_string()])));
    assert!(!exact.selected(&Record::new(vec!["10010".to_string(), "Alice".to_string()])));
    assert!(!exact.selected(&Record::single("1001x")));
    let partial = criteria(FilterMode::PartialId, true, &["01"]);
    assert!(partial.selected(&Record::single("1001")));
    assert!(partial.selected(&Record::single("2013")));
    assert!(!partial.selected(&Record::single("9999")));
    let excluded = criteria(FilterMode::PartialId, false, &["01"]);
    assert!(!excluded.selected(&Record::single("1001")));
    assert!(excluded.selected(&Record::single("9999")));
}

#[test]
fn name_matching_is_case_sensitive_and_insensitive_by_mode() {
    let record = Record::new(vec!["1001".to_string(), "Alice".to_string()]);
    let sensitive = criteria(FilterMode::ExactName, true, &["alice"]);
    assert!(!sensitive.selected(&record));
    let insensitive = criteria(FilterMode::NameCaseInsensitive, true, &["ALICE"]);
    assert!(insensitive.selected(&record));
    let missing_name = Record::single("1001");
    assert!(!insensitive.selected(&missing_name));
    let unmatched = criteria(FilterMode::NameCaseInsensitive, false, &["Bob"]);
    assert!(unmatched.selected(&record));
}

#[test]
fn preview_and_copy_report_both_sides() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[
            &["1001", "Alice"],
            &["1002", "Bob"],
            &["1003", "Alice"],
            &["1004", ""],
        ],
    );
    let empty = criteria(FilterMode::NameCaseInsensitive, true, &["Alice"]);
    let _ = empty;
    let names = criteria(FilterMode::NameCaseInsensitive, true, &["alice"]);
    let preview = filter_preview(&source, &names, ',', 1).unwrap();
    assert_eq!(preview.total, 4);
    assert_eq!(preview.matched, 2);
    assert_eq!(preview.unmatched, 2);
    assert_eq!(preview.sample_matched, vec!["1001,Alice"]);
    assert_eq!(preview.sample_unmatched, vec!["1002,Bob"]);
    let copied = copy_filtered(&source, &names, FilterSide::Matched, ',', 1).unwrap();
    assert_eq!(copied.count, 1);
    assert_eq!(copied.total_selected, 2);
    assert!(copied.truncated);
    let copied = copy_filtered(&source, &names, FilterSide::Unmatched, '|', 10).unwrap();
    assert_eq!(copied.text, "1002|Bob\n1004|");
    assert!(!copied.truncated);
}

#[test]
fn filter_run_publishes_selected_side_in_requested_format() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[&["1001", "Alice"], &["1002", "Bob"], &["1003", "Alice"]],
    );
    let names = criteria(FilterMode::NameCaseInsensitive, true, &["Alice"]);
    let temp_dir = directory.path().join("temp");
    let published = directory.path().join("published");
    fs::create_dir_all(&published).unwrap();
    let stats = filter_run(
        &source,
        &names,
        FilterSide::Unmatched,
        DataFormat::Csv,
        Delimiter::Comma,
        true,
        "friends.csv",
        &temp_dir,
        &NoopProgress,
        &CancelToken::new(),
        |name, temp| {
            fs::rename(temp, published.join(name))
                .map_err(|error| friendscope_core::AppError::io(error.to_string()))
        },
    )
    .unwrap();
    assert_eq!(stats.total, 3);
    assert_eq!(stats.written, 1);
    assert_eq!(stats.side, FilterSide::Unmatched);
    let content = fs::read_to_string(published.join("friends-unmatched.csv")).unwrap();
    assert!(content.starts_with("id,name\n"));
    assert!(content.contains("1002,Bob"));
    assert!(content.trim().split('\n').count() == 2);
    let token = CancelToken::new();
    token.cancel();
    let error = filter_run(
        &source,
        &names,
        FilterSide::Matched,
        DataFormat::Txt,
        Delimiter::Comma,
        true,
        "friends.txt",
        &temp_dir,
        &NoopProgress,
        &token,
        |_name, _temp| Ok(()),
    )
    .err()
    .unwrap();
    assert!(error.is_cancelled());
}

#[test]
fn id_separation_plan_and_outputs_handle_unmatched_and_duplicates() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[
            &["1001", "Alice"],
            &["1002", "Bob"],
            &["1001", "Alicia"],
            &["1003", "Carol"],
        ],
    );
    let ids = vec!["1001".to_string(), " 1002 ".to_string(), "1001".to_string()];
    let plan = plan_id_separation(&source, &ids).unwrap();
    assert_eq!(plan.total, 4);
    assert_eq!(plan.unmatched, 1);
    assert_eq!(
        plan.groups,
        vec![
            friendscope_filters::IdGroup {
                id: "1001".to_string(),
                count: 2
            },
            friendscope_filters::IdGroup {
                id: "1002".to_string(),
                count: 1
            }
        ]
    );
    assert!(plan_id_separation(&source, &[]).is_err());
    assert!(plan_id_separation(&source, &["bad id".to_string()]).is_err());
    let names = planned_id_output_names(&ids, "friends.csv", DataFormat::Csv).unwrap();
    assert_eq!(
        names,
        vec![
            "friends-id-1001.csv",
            "friends-id-1002.csv",
            "friends-unmatched.csv"
        ]
    );
    let temp_dir = directory.path().join("temp");
    let published = directory.path().join("published");
    fs::create_dir_all(&published).unwrap();
    let stats = run_id_separation(
        &source,
        &ids,
        DataFormat::Csv,
        Delimiter::Comma,
        true,
        "friends.csv",
        &temp_dir,
        &NoopProgress,
        &CancelToken::new(),
        |name, temp| {
            fs::rename(temp, published.join(name))
                .map_err(|error| friendscope_core::AppError::io(error.to_string()))
        },
    )
    .unwrap();
    assert_eq!(stats.total, 4);
    assert_eq!(stats.matched, 3);
    assert_eq!(stats.unmatched, 1);
    assert_eq!(stats.files.len(), 3);
    let unmatched = fs::read_to_string(published.join("friends-unmatched.csv")).unwrap();
    assert!(unmatched.contains("1003,Carol"));
    let first = fs::read_to_string(published.join("friends-id-1001.csv")).unwrap();
    assert_eq!(first.matches("1001").count(), 2);
}

#[test]
fn name_separation_handles_case_missing_names_and_empty_source() {
    let directory = tempfile::tempdir().unwrap();
    let source = directory.path().join("source.jsonl");
    write_records(
        &source,
        &[
            &["1001", "Alice"],
            &["1002", "alice "],
            &["1003", "Bob"],
            &["1004"],
            &["1005", "ALICE"],
        ],
    );
    let names = vec!["Alice".to_string(), "alice".to_string()];
    let plan = plan_name_separation(&source, &names).unwrap();
    assert_eq!(plan.total, 5);
    assert_eq!(plan.matched, 3);
    assert_eq!(plan.unmatched, 2);
    assert_eq!(plan.skipped, 1);
    assert!(plan_name_separation(&source, &[" ".to_string()]).is_err());
    let planned = planned_name_output_names("people.json", DataFormat::Json);
    assert_eq!(
        planned,
        vec!["people-matched.json", "people-unmatched.json"]
    );
    let temp_dir = directory.path().join("temp");
    let published = directory.path().join("published");
    fs::create_dir_all(&published).unwrap();
    let stats = run_name_separation(
        &source,
        &names,
        DataFormat::Txt,
        Delimiter::Comma,
        true,
        "people.txt",
        &temp_dir,
        &NoopProgress,
        &CancelToken::new(),
        |name, temp| {
            fs::rename(temp, published.join(name))
                .map_err(|error| friendscope_core::AppError::io(error.to_string()))
        },
    )
    .unwrap();
    assert_eq!(stats.matched, 3);
    assert_eq!(stats.unmatched, 2);
    assert_eq!(stats.skipped, 1);
    assert_eq!(stats.files.len(), 2);
    let matched = fs::read_to_string(published.join("people-matched.txt")).unwrap();
    assert_eq!(matched.lines().count(), 3);
    assert!(matched.contains("1002,alice "));
    let unmatched = fs::read_to_string(published.join("people-unmatched.txt")).unwrap();
    assert!(unmatched.contains("1003,Bob"));
    assert!(unmatched.contains("1004"));
    let empty = directory.path().join("empty.jsonl");
    write_records(&empty, &[]);
    assert!(plan_id_separation(&empty, &["1".to_string()]).is_err());
    assert!(plan_name_separation(&empty, &["Alice".to_string()]).is_err());
    let _ = count_records(&source).unwrap();
    let preview = preview_dataset(&source, 10, ',').unwrap();
    assert_eq!(preview.total_count, 5);
}
