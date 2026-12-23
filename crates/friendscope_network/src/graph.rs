use friendscope_core::validation::{validate_access_token, validate_app_scoped_id};
use friendscope_core::{AppError, AppResult};
use std::io::Read;
use std::time::Duration;

pub const GRAPH_API_VERSION: &str = "v27.0";
pub const DEFAULT_GRAPH_BASE: &str = "https://graph.facebook.com";
const MAX_IMAGE_BYTES: usize = 5 * 1024 * 1024;
const ALLOWED_IMAGE_HOSTS: [&str; 4] = ["facebook.com", "fbsbx.com", "fbcdn.net", "facebook.net"];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GraphProfile {
    pub id: String,
    pub name: String,
    pub picture_url: Option<String>,
}

pub trait ProfileApi: Send + Sync {
    fn fetch_profile(&self, access_token: &str) -> AppResult<GraphProfile>;
    fn fetch_picture(&self, url: &str, access_token: &str) -> AppResult<Vec<u8>>;
}

pub struct GraphClient {
    base_url: String,
    client: reqwest::blocking::Client,
    max_image_bytes: usize,
}

impl GraphClient {
    pub fn new() -> AppResult<Self> {
        Self::with_base_url(DEFAULT_GRAPH_BASE)
    }

    pub fn with_base_url(base_url: &str) -> AppResult<Self> {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .timeout(Duration::from_secs(25))
            .user_agent(format!(
                "FriendScope/{} (Android)",
                env!("CARGO_PKG_VERSION")
            ))
            .build()
            .map_err(|error| {
                AppError::network(format!(
                    "The secure network client could not be prepared: {error}"
                ))
            })?;
        Ok(Self {
            base_url: base_url.trim_end_matches('/').to_string(),
            client,
            max_image_bytes: MAX_IMAGE_BYTES,
        })
    }

    fn profile_url(&self) -> String {
        format!(
            "{}/{}/me?fields=id,name,picture.type(large)",
            self.base_url, GRAPH_API_VERSION
        )
    }

    fn map_transport_error(error: reqwest::Error) -> AppError {
        if error.is_timeout() {
            AppError::network(
                "Facebook took too long to respond. Check your connection and try again.",
            )
        } else if error.is_connect() {
            AppError::network(
                "Facebook could not be reached. Check your internet connection and try again.",
            )
        } else {
            AppError::network("The request to Facebook could not be completed. Please try again.")
        }
    }

    fn friendly_graph_error(status: u16, body: &str) -> AppError {
        let parsed: Option<serde_json::Value> = serde_json::from_str(body).ok();
        let error_object = parsed.as_ref().and_then(|value| value.get("error"));
        let code = error_object
            .and_then(|error| error.get("code"))
            .and_then(|code| code.as_i64());
        let message = error_object
            .and_then(|error| error.get("message"))
            .and_then(|message| message.as_str())
            .map(sanitize_message);
        if status == 401 || status == 403 || matches!(code, Some(102) | Some(190)) {
            return AppError::auth(
                "Your Facebook session has expired or was revoked. Connect your account again.",
            );
        }
        match message {
            Some(message) if !message.is_empty() => AppError::network(format!(
                "Facebook could not complete the request: {message}"
            )),
            _ => AppError::network(format!(
                "Facebook could not complete the request (HTTP {status}). Please try again."
            )),
        }
    }
}

fn sanitize_message(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|character| !character.is_control())
        .collect();
    let trimmed = cleaned.trim();
    if trimmed.chars().count() > 180 {
        let shortened: String = trimmed.chars().take(177).collect();
        format!("{shortened}...")
    } else {
        trimmed.to_string()
    }
}

fn is_allowed_image_host(host: &str) -> bool {
    let lower = host.to_ascii_lowercase();
    ALLOWED_IMAGE_HOSTS
        .iter()
        .any(|allowed| lower == *allowed || lower.ends_with(&format!(".{allowed}")))
}

fn looks_like_image(bytes: &[u8]) -> bool {
    let jpeg = bytes.len() >= 3 && bytes[0] == 0xFF && bytes[1] == 0xD8 && bytes[2] == 0xFF;
    let png = bytes.len() >= 8 && bytes[0..8] == [0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A];
    let webp = bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP";
    jpeg || png || webp
}

impl ProfileApi for GraphClient {
    fn fetch_profile(&self, access_token: &str) -> AppResult<GraphProfile> {
        let token = validate_access_token(access_token)?;
        let response = self
            .client
            .get(self.profile_url())
            .header("Authorization", format!("Bearer {token}"))
            .header("Accept", "application/json")
            .send()
            .map_err(Self::map_transport_error)?;
        let status = response.status().as_u16();
        let body = response.text().map_err(Self::map_transport_error)?;
        if !(200..300).contains(&status) {
            return Err(Self::friendly_graph_error(status, &body));
        }
        let value: serde_json::Value = serde_json::from_str(&body)
            .map_err(|_| AppError::network("Facebook returned an unreadable profile response."))?;
        let raw_id = match value.get("id") {
            Some(serde_json::Value::String(text)) => text.clone(),
            Some(serde_json::Value::Number(number)) => number.to_string(),
            _ => String::new(),
        };
        let id = validate_app_scoped_id(&raw_id)?;
        let name = value
            .get("name")
            .and_then(|name| name.as_str())
            .map(|name| {
                name.chars()
                    .filter(|character| !character.is_control())
                    .collect::<String>()
                    .trim()
                    .to_string()
            })
            .filter(|name| !name.is_empty())
            .ok_or_else(|| {
                AppError::network("Facebook returned a profile without a display name.")
            })?;
        let picture_url = value
            .get("picture")
            .and_then(|picture| picture.get("data"))
            .and_then(|data| data.get("url"))
            .and_then(|url| url.as_str())
            .map(|url| url.trim().to_string())
            .filter(|url| !url.is_empty());
        Ok(GraphProfile {
            id,
            name,
            picture_url,
        })
    }

    fn fetch_picture(&self, url: &str, access_token: &str) -> AppResult<Vec<u8>> {
        let token = validate_access_token(access_token)?;
        let parsed = reqwest::Url::parse(url).map_err(|_| {
            AppError::network("The profile picture address returned by Facebook is not valid.")
        })?;
        if parsed.scheme() != "https" {
            return Err(AppError::network(
                "The profile picture address returned by Facebook is not secure.",
            ));
        }
        let host = parsed.host_str().ok_or_else(|| {
            AppError::network("The profile picture address returned by Facebook is not valid.")
        })?;
        if !is_allowed_image_host(host) {
            return Err(AppError::network(
                "The profile picture address returned by Facebook was not recognized.",
            ));
        }
        let mut request = self.client.get(parsed.clone()).header("Accept", "image/*");
        if host.eq_ignore_ascii_case("facebook.com")
            || host.to_ascii_lowercase().ends_with(".facebook.com")
        {
            request = request.header("Authorization", format!("Bearer {token}"));
        }
        let response = request.send().map_err(Self::map_transport_error)?;
        let status = response.status().as_u16();
        if !(200..300).contains(&status) {
            return Err(AppError::network(format!(
                "The profile picture could not be downloaded (HTTP {status})."
            )));
        }
        if let Some(length) = response.content_length() {
            if length > self.max_image_bytes as u64 {
                return Err(AppError::network(
                    "The profile picture is larger than the allowed size.",
                ));
            }
        }
        let mut bytes = Vec::new();
        let mut limited = response.take(self.max_image_bytes as u64 + 1);
        limited.read_to_end(&mut bytes).map_err(|error| {
            AppError::network(format!(
                "The profile picture could not be downloaded: {error}"
            ))
        })?;
        if bytes.len() > self.max_image_bytes {
            return Err(AppError::network(
                "The profile picture is larger than the allowed size.",
            ));
        }
        if !looks_like_image(&bytes) {
            return Err(AppError::network(
                "Facebook returned an unexpected file instead of a profile picture.",
            ));
        }
        Ok(bytes)
    }
}
