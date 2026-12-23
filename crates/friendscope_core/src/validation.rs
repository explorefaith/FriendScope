use crate::error::{AppError, AppResult};
use crate::model::Delimiter;
use std::collections::HashSet;

pub const MAX_ID_CHARS: usize = 128;
pub const MAX_NAME_CHARS: usize = 120;
pub const MAX_FILENAME_CHARS: usize = 100;
pub const MAX_KEYWORDS: usize = 200;
pub const MAX_DIVIDER_PARTS: u32 = 50;
pub const MAX_MANUAL_RECORDS: usize = 500_000;
pub const MAX_MANUAL_BYTES: usize = 8 * 1024 * 1024;

pub fn validate_id(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(AppError::validation("ID cannot be empty."));
    }
    if value.chars().count() > MAX_ID_CHARS {
        return Err(AppError::validation(format!(
            "ID is too long (maximum {MAX_ID_CHARS} characters)."
        )));
    }
    for character in value.chars() {
        if character.is_control() {
            return Err(AppError::validation(
                "ID contains invalid control characters.",
            ));
        }
        if character.is_whitespace() {
            return Err(AppError::validation("ID cannot contain spaces."));
        }
        if !(character.is_alphanumeric() || matches!(character, '.' | '_' | '-' | '@' | '+')) {
            return Err(AppError::validation(format!(
                "ID contains an unsupported character: {character}"
            )));
        }
    }
    Ok(value.to_string())
}

pub fn validate_name(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(AppError::validation("Name cannot be empty."));
    }
    if value.chars().count() > MAX_NAME_CHARS {
        return Err(AppError::validation(format!(
            "Name is too long (maximum {MAX_NAME_CHARS} characters)."
        )));
    }
    if value.chars().any(|character| character.is_control()) {
        return Err(AppError::validation(
            "Name contains invalid control characters.",
        ));
    }
    Ok(value.to_string())
}

pub fn validate_name_for_delimiter(raw: &str, delimiter: Delimiter) -> AppResult<String> {
    let value = validate_name(raw)?;
    if value.contains(delimiter.as_char()) {
        return Err(AppError::validation(format!(
            "Name cannot contain the {} delimiter.",
            delimiter.label().to_lowercase()
        )));
    }
    Ok(value)
}

pub fn validate_filename(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(AppError::validation("File name cannot be empty."));
    }
    if value.chars().count() > MAX_FILENAME_CHARS {
        return Err(AppError::validation(format!(
            "File name is too long (maximum {MAX_FILENAME_CHARS} characters)."
        )));
    }
    if value == "." || value == ".." {
        return Err(AppError::validation("File name is not valid."));
    }
    if value.starts_with('.') {
        return Err(AppError::validation("File name cannot start with a dot."));
    }
    for character in value.chars() {
        if character.is_control() {
            return Err(AppError::validation(
                "File name contains invalid control characters.",
            ));
        }
        if matches!(
            character,
            '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
        ) {
            return Err(AppError::validation(format!(
                "File name contains an unsupported character: {character}"
            )));
        }
    }
    Ok(value.to_string())
}

pub fn validate_dataset_name(raw: &str) -> AppResult<String> {
    validate_filename(raw)
}

pub fn file_stem(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for extension in [".txt", ".csv", ".tsv", ".json"] {
        if lower.ends_with(extension) {
            let cut = name.len() - extension.len();
            return &name[..cut];
        }
    }
    name
}

pub fn with_extension(name: &str, extension: &str) -> String {
    let stem = file_stem(name.trim());
    let base = if stem.is_empty() { "FriendScope" } else { stem };
    format!("{base}.{extension}")
}

pub fn ensure_extension(name: &str, extension: &str) -> String {
    let lower = name.to_ascii_lowercase();
    let suffix = format!(".{}", extension.to_ascii_lowercase());
    if lower.ends_with(&suffix) {
        name.to_string()
    } else {
        format!("{name}.{extension}")
    }
}

pub fn parse_keywords(raw: &str, maximum: usize) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut keywords = Vec::new();
    for line in raw.lines() {
        let value = line.trim();
        if value.is_empty() {
            continue;
        }
        if keywords.len() >= maximum {
            return Err(AppError::validation(format!(
                "Too many entries. The maximum is {maximum}."
            )));
        }
        if seen.insert(value.to_string()) {
            keywords.push(value.to_string());
        }
    }
    Ok(keywords)
}

pub fn parse_id_keywords(raw: &str, maximum: usize) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut keywords = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let value = line.trim();
        if value.is_empty() {
            continue;
        }
        if keywords.len() >= maximum {
            return Err(AppError::validation(format!(
                "Too many IDs. The maximum is {maximum}."
            )));
        }
        let id = validate_id(value).map_err(|error| {
            AppError::validation(format!("Line {}: {}", index + 1, error.message))
        })?;
        if seen.insert(id.clone()) {
            keywords.push(id);
        }
    }
    Ok(keywords)
}

pub fn parse_name_keywords(raw: &str, maximum: usize) -> AppResult<Vec<String>> {
    let mut seen = HashSet::new();
    let mut keywords = Vec::new();
    for (index, line) in raw.lines().enumerate() {
        let value = line.trim();
        if value.is_empty() {
            continue;
        }
        if keywords.len() >= maximum {
            return Err(AppError::validation(format!(
                "Too many names. The maximum is {maximum}."
            )));
        }
        let name = validate_name(value).map_err(|error| {
            AppError::validation(format!("Line {}: {}", index + 1, error.message))
        })?;
        if seen.insert(name.to_lowercase()) {
            keywords.push(name);
        }
    }
    Ok(keywords)
}

pub fn validate_parts(raw: &str) -> AppResult<u32> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(AppError::validation("Enter the number of output files."));
    }
    let parts: u32 = value
        .parse()
        .map_err(|_| AppError::validation("Number of files must be a whole number."))?;
    if parts < 2 {
        return Err(AppError::validation("Choose at least 2 output files."));
    }
    if parts > MAX_DIVIDER_PARTS {
        return Err(AppError::validation(format!(
            "Choose no more than {MAX_DIVIDER_PARTS} output files."
        )));
    }
    Ok(parts)
}

pub fn validate_app_scoped_id(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty()
        || value.len() > 30
        || !value.chars().all(|character| character.is_ascii_digit())
    {
        return Err(AppError::auth(
            "The profile response contained an invalid app-scoped ID.",
        ));
    }
    Ok(value.to_string())
}

pub fn validate_access_token(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty() || value.len() > 4096 {
        return Err(AppError::auth(
            "Facebook did not return a valid access token.",
        ));
    }
    if value
        .chars()
        .any(|character| character.is_control() || character.is_whitespace())
    {
        return Err(AppError::auth(
            "Facebook did not return a valid access token.",
        ));
    }
    Ok(value.to_string())
}

pub fn sanitize_segment(raw: &str, maximum: usize) -> String {
    let mut output = String::new();
    for character in raw.trim().chars() {
        if character.is_alphanumeric() || matches!(character, '.' | '_' | '-') {
            output.push(character);
        } else if character.is_whitespace() {
            output.push('-');
        } else {
            output.push('_');
        }
        if output.chars().count() >= maximum {
            break;
        }
    }
    let trimmed =
        output.trim_matches(|character| character == '.' || character == '_' || character == '-');
    if trimmed.is_empty() {
        "item".to_string()
    } else {
        trimmed.to_string()
    }
}

pub fn sanitize_multi_line(raw: &str) -> String {
    raw.chars()
        .map(|character| {
            if character.is_control() {
                ' '
            } else {
                character
            }
        })
        .collect::<String>()
        .trim()
        .to_string()
}
