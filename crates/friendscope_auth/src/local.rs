use friendscope_core::format::now_ms;
use friendscope_core::{ActivityCategory, ActivityStatus, AppError, AppResult, Platform};
use hmac::{Hmac, Mac};
use serde::{Deserialize, Serialize};
use sha2::Sha256;
use std::fs::File;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

const ACCOUNT_KEY: &str = "friendscope_local_account";
const LOCK_KEY: &str = "friendscope_local_lock";
const ITERATIONS: u32 = 10_000;
const MIN_PASSWORD_CHARS: usize = 4;
const MAX_PASSWORD_CHARS: usize = 128;
const MAX_USERNAME_CHARS: usize = 60;

type HmacSha256 = Hmac<Sha256>;

#[derive(Clone, Serialize, Deserialize)]
struct StoredAccount {
    username: String,
    salt: String,
    hash: String,
    iterations: u32,
}

pub struct LocalAccount {
    pub username: String,
    pub lock_enabled: bool,
}

fn validate_username(raw: &str) -> AppResult<String> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(AppError::validation(
            "Enter a username for the local account.",
        ));
    }
    if value.chars().count() > MAX_USERNAME_CHARS {
        return Err(AppError::validation(format!(
            "Username is too long (maximum {MAX_USERNAME_CHARS} characters)."
        )));
    }
    if value.chars().any(|character| character.is_control()) {
        return Err(AppError::validation(
            "Username contains invalid control characters.",
        ));
    }
    Ok(value.to_string())
}

fn validate_password(raw: &str) -> AppResult<()> {
    let count = raw.chars().count();
    if count < MIN_PASSWORD_CHARS {
        return Err(AppError::validation(format!(
            "Password must be at least {MIN_PASSWORD_CHARS} characters."
        )));
    }
    if count > MAX_PASSWORD_CHARS {
        return Err(AppError::validation(format!(
            "Password is too long (maximum {MAX_PASSWORD_CHARS} characters)."
        )));
    }
    if raw.chars().any(|character| character.is_control()) {
        return Err(AppError::validation(
            "Password contains invalid control characters.",
        ));
    }
    Ok(())
}

fn hex_encode(bytes: &[u8]) -> String {
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push_str(&format!("{byte:02x}"));
    }
    output
}

fn hex_decode(raw: &str) -> Option<Vec<u8>> {
    if !raw.len().is_multiple_of(2) {
        return None;
    }
    let bytes = raw.as_bytes();
    let mut output = Vec::with_capacity(bytes.len() / 2);
    for pair in bytes.chunks(2) {
        let high = (pair[0] as char).to_digit(16)?;
        let low = (pair[1] as char).to_digit(16)?;
        output.push(((high << 4) | low) as u8);
    }
    Some(output)
}

fn random_salt() -> [u8; 16] {
    let mut salt = [0u8; 16];
    if let Ok(mut file) = File::open("/dev/urandom") {
        if file.read_exact(&mut salt).is_ok() {
            return salt;
        }
    }
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_nanos() as u64)
        .unwrap_or(0x9E3779B97F4A7C15);
    let pid = std::process::id() as u64;
    let mut state = nanos ^ pid.rotate_left(32) ^ 0xA5A5A5A55A5A5A5A;
    for chunk in salt.chunks_mut(8) {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        chunk.copy_from_slice(&state.to_le_bytes()[..chunk.len()]);
    }
    salt
}

fn derive(password: &str, salt: &[u8], iterations: u32) -> [u8; 32] {
    let mut mac = HmacSha256::new_from_slice(password.as_bytes()).expect("hmac key");
    mac.update(salt);
    mac.update(&1u32.to_be_bytes());
    let mut block: [u8; 32] = mac.finalize().into_bytes().into();
    let mut output = block;
    for _ in 1..iterations {
        let mut mac = HmacSha256::new_from_slice(password.as_bytes()).expect("hmac key");
        mac.update(&block);
        block = mac.finalize().into_bytes().into();
        for index in 0..32 {
            output[index] ^= block[index];
        }
    }
    output
}

fn constant_time_equal(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for index in 0..left.len() {
        difference |= left[index] ^ right[index];
    }
    difference == 0
}

fn read_account(platform: &dyn Platform) -> AppResult<Option<StoredAccount>> {
    let raw = match platform.secure_get(ACCOUNT_KEY)? {
        Some(value) if !value.trim().is_empty() => value,
        _ => return Ok(None),
    };
    match serde_json::from_str::<StoredAccount>(&raw) {
        Ok(account) if !account.username.is_empty() && !account.salt.is_empty() => {
            Ok(Some(account))
        }
        _ => Ok(None),
    }
}

pub fn local_account(platform: &dyn Platform) -> AppResult<Option<LocalAccount>> {
    let Some(account) = read_account(platform)? else {
        return Ok(None);
    };
    let lock_enabled = platform
        .secure_get(LOCK_KEY)?
        .map(|value| value == "1")
        .unwrap_or(false);
    Ok(Some(LocalAccount {
        username: account.username,
        lock_enabled,
    }))
}

pub fn create_local_account(
    platform: &dyn Platform,
    storage: &friendscope_storage::Storage,
    username: &str,
    password: &str,
    lock_enabled: bool,
) -> AppResult<LocalAccount> {
    let username = validate_username(username)?;
    validate_password(password)?;
    let existed = read_account(platform)?.is_some();
    let salt = random_salt();
    let hash = derive(password, &salt, ITERATIONS);
    let account = StoredAccount {
        username: username.clone(),
        salt: hex_encode(&salt),
        hash: hex_encode(&hash),
        iterations: ITERATIONS,
    };
    let encoded = serde_json::to_string(&account).map_err(|error| {
        AppError::storage(format!("Could not prepare the local account: {error}"))
    })?;
    platform.secure_put(ACCOUNT_KEY, &encoded)?;
    platform.secure_put(LOCK_KEY, if lock_enabled { "1" } else { "0" })?;
    let _ = storage.record_activity(
        now_ms(),
        ActivityCategory::Account,
        if existed {
            "Local account updated"
        } else {
            "Local account created"
        },
        "Username and password hash are stored using Android Keystore-backed encryption.",
        ActivityStatus::Success,
        None,
    );
    Ok(LocalAccount {
        username,
        lock_enabled,
    })
}

pub fn verify_password(platform: &dyn Platform, password: &str) -> AppResult<bool> {
    let Some(account) = read_account(platform)? else {
        return Ok(false);
    };
    let Some(salt) = hex_decode(&account.salt) else {
        return Ok(false);
    };
    let Some(expected) = hex_decode(&account.hash) else {
        return Ok(false);
    };
    let actual = derive(password, &salt, account.iterations.max(1));
    Ok(constant_time_equal(&actual, &expected))
}

pub fn set_lock_enabled(
    platform: &dyn Platform,
    storage: &friendscope_storage::Storage,
    enabled: bool,
) -> AppResult<()> {
    if read_account(platform)?.is_none() {
        return Err(AppError::validation(
            "Create a local account before enabling app lock.",
        ));
    }
    platform.secure_put(LOCK_KEY, if enabled { "1" } else { "0" })?;
    let _ = storage.record_activity(
        now_ms(),
        ActivityCategory::Account,
        if enabled {
            "Local app lock enabled"
        } else {
            "Local app lock disabled"
        },
        "App lock applies only to the local FriendScope account.",
        ActivityStatus::Info,
        None,
    );
    Ok(())
}

pub fn remove_local_account(
    platform: &dyn Platform,
    storage: &friendscope_storage::Storage,
) -> AppResult<()> {
    let existed = read_account(platform)?.is_some();
    platform.secure_delete(ACCOUNT_KEY)?;
    platform.secure_delete(LOCK_KEY)?;
    if existed {
        let _ = storage.record_activity(
            now_ms(),
            ActivityCategory::Account,
            "Local account removed",
            "The local username, password hash, and app lock setting were deleted.",
            ActivityStatus::Info,
            None,
        );
    }
    Ok(())
}
