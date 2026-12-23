use friendscope_core::format::{
    format_bytes, format_count, format_files, format_progress, format_records, percent,
};
use friendscope_core::validation::{
    ensure_extension, file_stem, parse_id_keywords, parse_keywords, parse_name_keywords,
    sanitize_multi_line, sanitize_segment, validate_access_token, validate_app_scoped_id,
    validate_filename, validate_id, validate_name, validate_name_for_delimiter, validate_parts,
    with_extension, MAX_ID_CHARS,
};
use friendscope_core::{AppError, AppPaths, CancelToken, DataFormat, Delimiter, ErrorKind, Record};
use std::fs;

#[test]
fn validate_id_accepts_supported_characters() {
    assert_eq!(
        validate_id("  1001.user_name-2@x+y ").unwrap(),
        "1001.user_name-2@x+y"
    );
    assert_eq!(validate_id("আমার").unwrap(), "আমার");
}

#[test]
fn validate_id_rejects_empty_spaces_controls_and_symbols() {
    assert_eq!(validate_id("  ").unwrap_err().kind, ErrorKind::Validation);
    assert!(validate_id("has space").is_err());
    assert!(validate_id("bad\nline").is_err());
    assert!(validate_id("bad/slash").is_err());
    assert!(validate_id(&"9".repeat(MAX_ID_CHARS + 1)).is_err());
}

#[test]
fn validate_name_handles_trims_limits_and_delimiters() {
    assert_eq!(validate_name("  Alice  ").unwrap(), "Alice");
    assert!(validate_name("").is_err());
    assert!(validate_name("bad\tname").is_err());
    assert!(validate_name(&"a".repeat(121)).is_err());
    assert_eq!(
        validate_name_for_delimiter("Alice, Smith", Delimiter::Comma)
            .unwrap_err()
            .kind,
        ErrorKind::Validation
    );
    assert_eq!(
        validate_name_for_delimiter("Alice Smith", Delimiter::Comma).unwrap(),
        "Alice Smith"
    );
}

#[test]
fn validate_filename_blocks_path_characters_and_hidden_names() {
    assert_eq!(validate_filename(" friends.csv ").unwrap(), "friends.csv");
    for bad in [
        "", ".", "..", ".hidden", "a/b", "a\\b", "a:b", "a*b", "a?b", "a\"b", "a<b", "a>b", "a|b",
        "a\nb",
    ] {
        assert!(
            validate_filename(bad).is_err(),
            "expected invalid filename: {bad:?}"
        );
    }
}

#[test]
fn filename_helpers_preserve_stems_and_replace_extensions() {
    assert_eq!(file_stem("Friends.CSV"), "Friends");
    assert_eq!(file_stem("friends"), "friends");
    assert_eq!(with_extension("friends.txt", "json"), "friends.json");
    assert_eq!(with_extension(".txt", "csv"), "FriendScope.csv");
    assert_eq!(ensure_extension("friends", "txt"), "friends.txt");
    assert_eq!(ensure_extension("friends.TXT", "txt"), "friends.TXT");
}

#[test]
fn keyword_parsers_skip_blanks_and_deduplicate() {
    let parsed = parse_keywords("a\n\na\nb\n", 10).unwrap();
    assert_eq!(parsed, vec!["a".to_string(), "b".to_string()]);
    assert!(parse_keywords("a\nb", 1).is_err());
    let ids = parse_id_keywords(" 1 \n1\n2\n", 10).unwrap();
    assert_eq!(ids, vec!["1", "2"]);
    let error = parse_id_keywords("1\nbad id", 10).unwrap_err();
    assert!(error.message.contains("Line 2"));
    let names = parse_name_keywords("Alice\nalice\nBob", 10).unwrap();
    assert_eq!(names, vec!["Alice", "Bob"]);
}

#[test]
fn part_validation_enforces_bounds() {
    assert_eq!(validate_parts(" 2 ").unwrap(), 2);
    assert_eq!(validate_parts("50").unwrap(), 50);
    assert!(validate_parts("1").is_err());
    assert!(validate_parts("51").is_err());
    assert!(validate_parts("abc").is_err());
    assert!(validate_parts("").is_err());
}

#[test]
fn auth_field_validation_rejects_hostile_values() {
    assert_eq!(
        validate_app_scoped_id(" 123456789012345 ").unwrap(),
        "123456789012345"
    );
    assert!(validate_app_scoped_id("").is_err());
    assert!(validate_app_scoped_id("12a45").is_err());
    assert!(validate_app_scoped_id(&"1".repeat(31)).is_err());
    assert_eq!(
        validate_access_token(" token-value ").unwrap(),
        "token-value"
    );
    assert!(validate_access_token("has space").is_err());
    assert!(validate_access_token(&"x".repeat(4097)).is_err());
}

#[test]
fn sanitizers_remove_unsafe_characters() {
    assert_eq!(
        sanitize_segment("my file/name?.txt", 40),
        "my-file_name_.txt"
    );
    assert_eq!(sanitize_segment("...", 40), "item");
    assert_eq!(
        sanitize_segment("a very long segment name here", 8),
        "a-very-l"
    );
    assert_eq!(sanitize_multi_line("line1\nline2\tred"), "line1 line2 red");
}

#[test]
fn record_helpers_trim_and_expose_fields() {
    let record = Record::new(vec![" 1001 ".to_string(), " Alice ".to_string()]);
    assert_eq!(record.id(), Some("1001"));
    assert_eq!(record.name(), Some("Alice"));
    assert_eq!(record.display(','), " 1001 , Alice ");
    let trimmed = record.trimmed();
    assert_eq!(
        trimmed.fields,
        vec!["1001".to_string(), "Alice".to_string()]
    );
    assert!(!record.is_empty());
    assert!(Record::single("   ").is_empty());
    assert!(Record::new(vec![]).is_empty());
    assert_eq!(Record::single("1001").name(), None);
}

#[test]
fn model_index_round_trips() {
    for format in [DataFormat::Txt, DataFormat::Csv, DataFormat::Json] {
        assert_eq!(DataFormat::from_index(format.index()), Some(format));
        assert_eq!(DataFormat::parse(format.as_str()), Some(format));
    }
    assert_eq!(
        DataFormat::from_extension("DATA.JSON"),
        Some(DataFormat::Json)
    );
    assert_eq!(
        DataFormat::from_extension("data.tsv"),
        Some(DataFormat::Csv)
    );
    assert_eq!(DataFormat::from_extension("data.bin"), None);
    assert_eq!(DataFormat::from_index(9), None);
    for delimiter in Delimiter::ALL {
        assert_eq!(Delimiter::from_index(delimiter.index()), Some(delimiter));
        assert_eq!(Delimiter::parse(delimiter.as_str()), Some(delimiter));
    }
    assert!(Delimiter::from_index(9).is_none());
}

#[test]
fn format_helpers_produce_readable_output() {
    assert_eq!(format_count(1234567), "1,234,567");
    assert_eq!(format_records(1), "1 record");
    assert_eq!(format_records(2), "2 records");
    assert_eq!(format_files(1), "1 file");
    assert_eq!(format_bytes(512), "512 B");
    assert_eq!(format_bytes(2048), "2.0 KB");
    assert_eq!(percent(0, 0), 0);
    assert_eq!(percent(50, 200), 25);
    assert_eq!(percent(300, 200), 100);
    assert_eq!(format_progress(7, 0), "7 processed");
    assert_eq!(format_progress(7, 10), "7 / 10");
}

#[test]
fn cancel_token_reports_cancelled_state() {
    let token = CancelToken::new();
    assert!(!token.is_cancelled());
    assert!(token.check().is_ok());
    token.cancel();
    assert!(token.is_cancelled());
    let error = token.check().unwrap_err();
    assert!(error.is_cancelled());
    assert_eq!(error.kind, ErrorKind::Cancelled);
}

#[test]
fn error_display_and_conversion_are_friendly() {
    let error = AppError::validation("Invalid value.");
    assert_eq!(error.to_string(), "Invalid value.");
    let missing = AppError::from(std::io::Error::new(std::io::ErrorKind::NotFound, "gone"));
    assert_eq!(missing.kind, ErrorKind::Io);
    assert!(!missing.message.contains("gone"));
}

#[test]
fn paths_validate_dataset_identifiers() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(directory.path().to_path_buf());
    paths.ensure().unwrap();
    assert!(paths.datasets_dir().is_dir());
    assert!(paths.profile_cache_dir().is_dir());
    let valid = paths.dataset_path("ds_123_abc").unwrap();
    assert!(valid.ends_with("ds_123_abc.jsonl"));
    for bad in ["", "../escape", "a/b", "a\\b", "has space", "x.y"] {
        assert!(
            paths.dataset_path(bad).is_err(),
            "expected rejected id: {bad:?}"
        );
    }
    assert!(paths.dataset_path(&"a".repeat(65)).is_err());
}

#[test]
fn paths_generate_unique_ids_and_clean_temporary_files() {
    let directory = tempfile::tempdir().unwrap();
    let paths = AppPaths::new(directory.path().to_path_buf());
    paths.ensure().unwrap();
    let first = paths.new_dataset_id();
    let second = paths.new_dataset_id();
    assert_ne!(first, second);
    assert_ne!(paths.new_task_id(), paths.new_task_id());
    let temp = paths.temp_path("../unsafe name");
    assert_eq!(temp.parent().unwrap(), paths.tmp_dir());
    fs::write(&temp, b"data").unwrap();
    let cached = paths.profile_cache_dir().join("avatar.jpg");
    fs::write(&cached, b"image").unwrap();
    assert!(paths.cache_bytes() >= 6);
    let removed = paths.clean_cache().unwrap();
    assert_eq!(removed, 2);
    assert!(!temp.exists());
    assert!(!cached.exists());
    assert!(paths.profile_cache_dir().is_dir());
}
