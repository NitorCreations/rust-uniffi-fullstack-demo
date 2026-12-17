//! Request builders and response helpers shared by the backend integration tests.

pub mod issuer;

use axum::body::{Body, to_bytes};
use axum::http::{Method, Request, header};
use axum::response::Response;
use serde::de::DeserializeOwned;
use serde_json::Value;

/// Multipart boundary used by [`multipart_body`].
pub const BOUNDARY: &str = "fieldlog-integration-boundary";
/// `Content-Type` for bodies built by [`multipart_body`] and [`entry_body`].
pub const MULTIPART_TYPE: &str = "multipart/form-data; boundary=fieldlog-integration-boundary";

/// Build an entry write with a JSON `metadata` part and an optional JPEG `photo` part.
/// With `photo_first`, the photo part precedes the metadata.
pub fn entry_body(metadata: &Value, jpeg: Option<&[u8]>, photo_first: bool) -> Vec<u8> {
    let metadata_json = metadata.to_string();
    let metadata = ("metadata", Some("application/json"), metadata_json.as_bytes());
    jpeg.map_or_else(
        || multipart_body(&[metadata]),
        |jpeg| {
            let photo = ("photo", Some("image/jpeg"), jpeg);
            let parts = if photo_first {
                [photo, metadata]
            } else {
                [metadata, photo]
            };
            multipart_body(&parts)
        },
    )
}

/// Build a multipart body from `(name, content type, bytes)` parts, in order.
pub fn multipart_body(parts: &[(&str, Option<&str>, &[u8])]) -> Vec<u8> {
    let mut body = Vec::new();
    for (name, content_type, bytes) in parts {
        body.extend_from_slice(
            format!("--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"{name}\"\r\n").as_bytes(),
        );
        if let Some(content_type) = content_type {
            body.extend_from_slice(format!("Content-Type: {content_type}\r\n").as_bytes());
        }
        body.extend_from_slice(b"\r\n");
        body.extend_from_slice(bytes);
        body.extend_from_slice(b"\r\n");
    }
    body.extend_from_slice(format!("--{BOUNDARY}--\r\n").as_bytes());
    body
}

/// Build a request with an optional `Content-Type`.
pub fn write_request(method: Method, path: &str, content_type: Option<&str>, body: Body) -> Request<Body> {
    let mut request = Request::builder().method(method).uri(path);
    if let Some(content_type) = content_type {
        request = request.header(header::CONTENT_TYPE, content_type);
    }
    request.body(body).unwrap()
}

/// Assert that `response` is JSON and deserialize its body.
pub async fn json_body<T: DeserializeOwned>(response: Response) -> T {
    assert_eq!(
        response.headers().get(header::CONTENT_TYPE).unwrap(),
        "application/json"
    );
    let bytes = to_bytes(response.into_body(), 4096).await.unwrap();
    serde_json::from_slice(&bytes).unwrap()
}
