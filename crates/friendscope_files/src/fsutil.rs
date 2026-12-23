use friendscope_core::{AppError, AppResult, CancelToken, ProgressSink};
use std::fs::{self, File};
use std::io::{BufWriter, Read, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

pub fn copy_utf8_to_file(
    reader: &mut dyn Read,
    dest: &Path,
    known_size: Option<u64>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<u64> {
    if let Some(size) = known_size {
        if size > 0 {
            progress.set_total(size);
        }
    }
    progress.set_message("Copying file into private storage…");
    let mut output =
        BufWriter::new(File::create(dest).map_err(|error| {
            AppError::io(format!("Could not prepare the import file: {error}"))
        })?);
    let mut chunk = vec![0u8; 64 * 1024];
    let mut leftover: Vec<u8> = Vec::new();
    let mut total: u64 = 0;
    let mut last_report: u64 = 0;
    loop {
        cancel.check()?;
        let read = reader
            .read(&mut chunk)
            .map_err(|error| AppError::io(format!("Could not read the selected file: {error}")))?;
        if read == 0 {
            break;
        }
        let mut combined = Vec::with_capacity(leftover.len() + read);
        combined.extend_from_slice(&leftover);
        combined.extend_from_slice(&chunk[..read]);
        leftover.clear();
        match std::str::from_utf8(&combined) {
            Ok(_) => {}
            Err(error) => {
                if error.error_len().is_some() {
                    let offset =
                        total.saturating_sub((combined.len() - error.valid_up_to()) as u64);
                    return Err(AppError::encoding(format!(
                        "The selected file is not valid UTF-8 text (invalid byte near offset {offset})."
                    )));
                }
                let valid_up_to = error.valid_up_to();
                leftover.extend_from_slice(&combined[valid_up_to..]);
            }
        }
        output
            .write_all(&chunk[..read])
            .map_err(|error| AppError::io(format!("Could not save the import file: {error}")))?;
        total += read as u64;
        if total - last_report >= 128 * 1024 || read < chunk.len() {
            progress.report(total, 0, 0, 0);
            last_report = total;
        }
    }
    if !leftover.is_empty() {
        return Err(AppError::encoding(
            "The selected file is not valid UTF-8 text (it ends with an incomplete character).",
        ));
    }
    output.flush().map_err(|error| {
        AppError::io(format!("Could not finish saving the import file: {error}"))
    })?;
    progress.report(total, 0, 0, 0);
    Ok(total)
}

#[cfg(unix)]
pub fn copy_to_fd(
    fd: i32,
    source: &Path,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<u64> {
    use std::os::fd::FromRawFd;
    if fd < 0 {
        return Err(AppError::platform(
            "The destination file could not be opened.",
        ));
    }
    let file = unsafe { File::from_raw_fd(fd) };
    let mut output = BufWriter::new(file);
    let mut input = File::open(source).map_err(|error| {
        AppError::io(format!("Could not open the prepared output file: {error}"))
    })?;
    let total = input.metadata().map(|metadata| metadata.len()).unwrap_or(0);
    if total > 0 {
        progress.set_total(total);
    }
    progress.set_message("Writing file to the selected location…");
    let mut chunk = vec![0u8; 64 * 1024];
    let mut written: u64 = 0;
    let mut last_report: u64 = 0;
    loop {
        cancel.check()?;
        let read = input.read(&mut chunk).map_err(|error| {
            AppError::io(format!("Could not read the prepared output file: {error}"))
        })?;
        if read == 0 {
            break;
        }
        output.write_all(&chunk[..read]).map_err(|error| {
            AppError::io(format!("Could not write to the selected location: {error}"))
        })?;
        written += read as u64;
        if written - last_report >= 128 * 1024 || read < chunk.len() {
            progress.report(written, written, 0, 0);
            last_report = written;
        }
    }
    output
        .flush()
        .map_err(|error| AppError::io(format!("Could not finish writing the file: {error}")))?;
    progress.report(written, written, 0, 0);
    Ok(written)
}

#[cfg(not(unix))]
pub fn copy_to_fd(
    _fd: i32,
    _source: &Path,
    _progress: &dyn ProgressSink,
    _cancel: &CancelToken,
) -> AppResult<u64> {
    Err(AppError::platform(
        "Direct file descriptors are only supported on Unix platforms.",
    ))
}

pub fn copy_file(source: &Path, dest: &Path) -> AppResult<u64> {
    if let Some(parent) = dest.parent() {
        fs::create_dir_all(parent).map_err(|error| {
            AppError::io(format!("Could not prepare the destination folder: {error}"))
        })?;
    }
    fs::copy(source, dest)
        .map_err(|error| AppError::io(format!("Could not copy the file: {error}")))
}

pub fn atomic_write(path: &Path, bytes: &[u8]) -> AppResult<()> {
    let parent = path
        .parent()
        .ok_or_else(|| AppError::io("The destination path is not valid."))?;
    fs::create_dir_all(parent).map_err(|error| {
        AppError::io(format!("Could not prepare the destination folder: {error}"))
    })?;
    let sequence = TEMP_COUNTER.fetch_add(1, Ordering::SeqCst);
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("file");
    let temp = parent.join(format!(".{file_name}.{sequence}.tmp"));
    let result = (|| -> AppResult<()> {
        let mut file = File::create(&temp)
            .map_err(|error| AppError::io(format!("Could not create a temporary file: {error}")))?;
        file.write_all(bytes)
            .map_err(|error| AppError::io(format!("Could not write the file: {error}")))?;
        file.sync_all().map_err(|error| {
            AppError::io(format!("Could not flush the file to storage: {error}"))
        })?;
        fs::rename(&temp, path)
            .map_err(|error| AppError::io(format!("Could not finalize the file: {error}")))?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub fn unique_name(taken: &mut std::collections::HashSet<String>, name: &str) -> String {
    if taken.insert(name.to_string()) {
        return name.to_string();
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem, Some(extension)),
        _ => (name, None),
    };
    for index in 2..100_000u32 {
        let candidate = match extension {
            Some(extension) => format!("{stem}-{index}.{extension}"),
            None => format!("{stem}-{index}"),
        };
        if taken.insert(candidate.clone()) {
            return candidate;
        }
    }
    name.to_string()
}

pub fn remove_if_exists(path: &Path) {
    if path.exists() {
        let _ = fs::remove_file(path);
    }
}

#[cfg(unix)]
pub fn copy_fd_to_file(
    fd: i32,
    dest: &Path,
    known_size: Option<u64>,
    progress: &dyn ProgressSink,
    cancel: &CancelToken,
) -> AppResult<u64> {
    use std::os::fd::FromRawFd;
    if fd < 0 {
        return Err(AppError::platform("The selected file could not be opened."));
    }
    let mut file = unsafe { File::from_raw_fd(fd) };
    copy_utf8_to_file(&mut file, dest, known_size, progress, cancel)
}

#[cfg(not(unix))]
pub fn copy_fd_to_file(
    _fd: i32,
    _dest: &Path,
    _known_size: Option<u64>,
    _progress: &dyn ProgressSink,
    _cancel: &CancelToken,
) -> AppResult<u64> {
    Err(AppError::platform(
        "File descriptors are only supported on Unix platforms.",
    ))
}
