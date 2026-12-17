//! Bounded upstream HTTP response body reading.

use thiserror::Error;

/// Errors returned while reading a bounded upstream HTTP response body.
#[derive(Debug, Error)]
pub enum BoundedBodyError {
    /// Transport or streaming error while reading chunks from `reqwest`.
    #[error("upstream transfer failed: {0}")]
    Transfer(#[source] reqwest::Error),
    /// The response exceeded the configured byte limit.
    #[error("upstream response exceeded byte limit")]
    TooLarge,
}

/// Read an upstream HTTP response body while enforcing a strict byte limit.
///
/// # Errors
/// Returns [`BoundedBodyError::TooLarge`] if the `Content-Length` header or streamed bytes exceed `max_bytes`,
/// or [`BoundedBodyError::Transfer`] if reading a body chunk fails.
pub async fn read_bounded_bytes(
    response: &mut reqwest::Response,
    max_bytes: usize,
) -> Result<Vec<u8>, BoundedBodyError> {
    if response
        .content_length()
        .is_some_and(|length| !usize::try_from(length).is_ok_and(|size| size <= max_bytes))
    {
        return Err(BoundedBodyError::TooLarge);
    }
    let capacity = response
        .content_length()
        .and_then(|length| usize::try_from(length).ok())
        .map_or(0, |size| size.min(max_bytes));
    let mut bytes = Vec::with_capacity(capacity);
    while let Some(chunk) = response.chunk().await.map_err(BoundedBodyError::Transfer)? {
        if bytes.len().saturating_add(chunk.len()) > max_bytes {
            return Err(BoundedBodyError::TooLarge);
        }
        bytes.extend_from_slice(&chunk);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;

    #[tokio::test]
    async fn declared_lengths_may_reach_the_limit_but_not_pass_it() {
        let url = serve("Content-Length: 5\r\n\r\nhello").await;
        assert_eq!(read(&url, 5).await.unwrap(), b"hello");
        assert!(matches!(read(&url, 4).await, Err(BoundedBodyError::TooLarge)));
    }

    #[tokio::test]
    async fn streamed_bodies_may_reach_the_limit_but_not_pass_it() {
        let url = serve("Transfer-Encoding: chunked\r\n\r\n3\r\nhel\r\n2\r\nlo\r\n0\r\n\r\n").await;
        assert_eq!(read(&url, 5).await.unwrap(), b"hello");
        assert!(matches!(read(&url, 4).await, Err(BoundedBodyError::TooLarge)));
    }

    /// Answer every connection with a `200 OK` response made of these headers and body.
    async fn serve(rest: &'static str) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/", listener.local_addr().unwrap());
        tokio::spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.unwrap();
                let mut request = [0_u8; 1024];
                let _ = stream.read(&mut request).await.unwrap();
                let response = format!("HTTP/1.1 200 OK\r\nConnection: close\r\n{rest}");
                stream.write_all(response.as_bytes()).await.unwrap();
                stream.shutdown().await.unwrap();
            }
        });
        url
    }

    async fn read(url: &str, max_bytes: usize) -> Result<Vec<u8>, BoundedBodyError> {
        let mut response = reqwest::get(url).await.unwrap();
        read_bounded_bytes(&mut response, max_bytes).await
    }
}
