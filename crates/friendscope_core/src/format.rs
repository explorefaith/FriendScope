use chrono::{Datelike, Local, TimeZone, Timelike};

pub fn now_ms() -> i64 {
    chrono::Utc::now().timestamp_millis()
}

pub fn format_count(value: u64) -> String {
    let digits = value.to_string();
    let mut output = String::with_capacity(digits.len() + digits.len() / 3);
    let bytes = digits.as_bytes();
    for (index, byte) in bytes.iter().enumerate() {
        if index > 0 && (bytes.len() - index).is_multiple_of(3) {
            output.push(',');
        }
        output.push(*byte as char);
    }
    output
}

pub fn format_records(value: u64) -> String {
    if value == 1 {
        "1 record".to_string()
    } else {
        format!("{} records", format_count(value))
    }
}

pub fn format_files(value: u64) -> String {
    if value == 1 {
        "1 file".to_string()
    } else {
        format!("{} files", format_count(value))
    }
}

pub fn format_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        return format!("{bytes} B");
    }
    let units = ["KB", "MB", "GB", "TB"];
    let mut value = bytes as f64 / 1024.0;
    let mut unit_index = 0;
    while value >= 1024.0 && unit_index < units.len() - 1 {
        value /= 1024.0;
        unit_index += 1;
    }
    if value < 10.0 {
        format!("{value:.1} {}", units[unit_index])
    } else {
        format!("{value:.0} {}", units[unit_index])
    }
}

pub fn format_duration(ms: u64) -> String {
    if ms < 10_000 {
        format!("{:.1}s", ms as f64 / 1000.0)
    } else if ms < 60_000 {
        format!("{}s", ms / 1000)
    } else if ms < 3_600_000 {
        let minutes = ms / 60_000;
        let seconds = (ms % 60_000) / 1000;
        format!("{minutes}m {seconds:02}s")
    } else {
        let hours = ms / 3_600_000;
        let minutes = (ms % 3_600_000) / 60_000;
        format!("{hours}h {minutes:02}m")
    }
}

pub fn format_timestamp(epoch_ms: i64) -> String {
    format_timestamp_at(epoch_ms, now_ms())
}

pub fn format_timestamp_at(epoch_ms: i64, now_ms: i64) -> String {
    let Some(local_time) = Local.timestamp_millis_opt(epoch_ms).single() else {
        return "Unknown time".to_string();
    };
    let Some(now_time) = Local.timestamp_millis_opt(now_ms).single() else {
        return format_date(epoch_ms);
    };
    let clock = format!("{:02}:{:02}", local_time.hour(), local_time.minute());
    if local_time.date_naive() == now_time.date_naive() {
        format!("Today · {clock}")
    } else if local_time.date_naive().num_days_from_ce() + 1
        == now_time.date_naive().num_days_from_ce()
    {
        format!("Yesterday · {clock}")
    } else if local_time.year() == now_time.year() {
        format!("{} · {clock}", local_time.format("%b %-d"))
    } else {
        format!("{} · {clock}", local_time.format("%b %-d, %Y"))
    }
}

pub fn format_date(epoch_ms: i64) -> String {
    match Local.timestamp_millis_opt(epoch_ms).single() {
        Some(local_time) => local_time.format("%b %-d, %Y").to_string(),
        None => "Unknown date".to_string(),
    }
}

pub fn format_relative(epoch_ms: i64, now_ms: i64) -> String {
    let delta = now_ms.saturating_sub(epoch_ms);
    if delta < 60_000 {
        "Just now".to_string()
    } else if delta < 3_600_000 {
        format!("{} min ago", delta / 60_000)
    } else if delta < 86_400_000 {
        format!("{} h ago", delta / 3_600_000)
    } else if delta < 172_800_000 {
        "Yesterday".to_string()
    } else {
        format_date(epoch_ms)
    }
}

pub fn percent(processed: u64, total: u64) -> u8 {
    if total == 0 {
        return 0;
    }
    let value = (processed.min(total) as u128 * 100) / total as u128;
    value.min(100) as u8
}

pub fn format_progress(processed: u64, total: u64) -> String {
    if total == 0 {
        format!("{} processed", format_count(processed))
    } else {
        format!("{} / {}", format_count(processed), format_count(total))
    }
}
