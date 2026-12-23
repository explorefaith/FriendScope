use friendscope_core::ErrorKind;
use friendscope_network::{GraphClient, ProfileApi, GRAPH_API_VERSION};
use std::io::{Read, Write};
use std::net::TcpListener;
use std::sync::mpsc;
use std::thread;

fn spawn_server(status: &str, body: &str) -> (String, mpsc::Receiver<String>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap();
    let (sender, receiver) = mpsc::channel();
    let status = status.to_string();
    let body = body.to_string();
    thread::spawn(move || {
        let (mut stream, _) = match listener.accept() {
            Ok(pair) => pair,
            Err(_) => return,
        };
        let mut buffer = Vec::new();
        let mut chunk = [0u8; 1024];
        loop {
            let read = match stream.read(&mut chunk) {
                Ok(0) | Err(_) => break,
                Ok(read) => read,
            };
            buffer.extend_from_slice(&chunk[..read]);
            if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                break;
            }
        }
        let _ = sender.send(String::from_utf8_lossy(&buffer).to_string());
        let response = format!(
            "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            body.len()
        );
        let _ = stream.write_all(response.as_bytes());
        let _ = stream.flush();
    });
    (format!("http://{address}"), receiver)
}

#[test]
fn fetch_profile_sends_bearer_token_and_parses_fields() {
    let (base, requests) = spawn_server(
        "200 OK",
        r#"{"id":"1234567890","name":"Test User","picture":{"data":{"url":"https://scontent.xx.fbcdn.net/v/pic.jpg"}}}"#,
    );
    let client = GraphClient::with_base_url(&base).unwrap();
    let profile = client.fetch_profile("token-abc").unwrap();
    assert_eq!(profile.id, "1234567890");
    assert_eq!(profile.name, "Test User");
    assert_eq!(
        profile.picture_url.as_deref(),
        Some("https://scontent.xx.fbcdn.net/v/pic.jpg")
    );
    let request = requests.recv().unwrap();
    assert!(
        request.starts_with("GET /v27.0/me?fields=id,name,picture.type(large) HTTP/1.1"),
        "{request}"
    );
    assert!(
        request.contains("authorization: Bearer token-abc")
            || request.contains("Authorization: Bearer token-abc")
    );
    assert_eq!(GRAPH_API_VERSION, "v27.0");
}

#[test]
fn fetch_profile_maps_expired_session_to_auth_error() {
    let (base, _requests) = spawn_server(
        "401 Unauthorized",
        r#"{"error":{"message":"Error validating access token","code":190}}"#,
    );
    let client = GraphClient::with_base_url(&base).unwrap();
    let error = client.fetch_profile("expired").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
    assert!(error.message.contains("expired"));
}

#[test]
fn fetch_profile_maps_graph_message_to_network_error() {
    let (base, _requests) = spawn_server(
        "400 Bad Request",
        r#"{"error":{"message":"Invalid request"},"extra":"ignored"}"#,
    );
    let client = GraphClient::with_base_url(&base).unwrap();
    let error = client.fetch_profile("token").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Network);
    assert!(error.message.contains("Invalid request"));
}

#[test]
fn fetch_profile_rejects_malformed_responses() {
    let (base, _requests) = spawn_server("200 OK", r#"{"id":"1234567890"}"#);
    let client = GraphClient::with_base_url(&base).unwrap();
    let error = client.fetch_profile("token").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Network);
    assert!(error.message.contains("display name"));
    let (base, _requests) = spawn_server("200 OK", r#"{"id":"abc","name":"Bad ID"}"#);
    let client = GraphClient::with_base_url(&base).unwrap();
    let error = client.fetch_profile("token").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
    let (base, _requests) = spawn_server("200 OK", "not json");
    let client = GraphClient::with_base_url(&base).unwrap();
    let error = client.fetch_profile("token").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Network);
    assert!(error.message.contains("unreadable"));
}

#[test]
fn fetch_profile_validates_token_before_network() {
    let client = GraphClient::new().unwrap();
    let error = client.fetch_profile(" ").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
    let error = client.fetch_profile("has space").unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
}

#[test]
fn fetch_picture_rejects_unsafe_urls_without_network() {
    let client = GraphClient::new().unwrap();
    for url in [
        "http://scontent.xx.fbcdn.net/pic.jpg",
        "https://evil.example.com/pic.jpg",
        "https://facebook.com.evil.example/pic.jpg",
        "not a url",
    ] {
        let error = client.fetch_picture(url, "token").unwrap_err();
        assert_eq!(error.kind, ErrorKind::Network, "{url}");
    }
    let error = client
        .fetch_picture("https://scontent.xx.fbcdn.net/pic.jpg", "")
        .unwrap_err();
    assert_eq!(error.kind, ErrorKind::Auth);
}
