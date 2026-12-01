//! Real HTTP/2 client, over the `h2` crate.
//!
//! Milestone 36. This is not a mock: `Http2Client::get` opens a
//! real TCP connection, negotiates HTTP/2 with the `h2` crate
//! (prior knowledge for `http://`, ALPN `h2` over TLS for
//! `https://` with the same rustls config and Mozilla roots the
//! HTTP/1.1 client uses), sends a GET, and collects the response
//! body. The API stays synchronous: each call builds a
//! current-thread tokio runtime and blocks on it, the way the
//! rest of the runtime is caller-driven. A server that does not
//! speak HTTP/2 is a typed `NetworkError::Http2`, never a silent
//! fall back to HTTP/1.1.

use crate::{build_tls_config, server_name, NetworkError, Url};
use std::sync::Arc;
use tokio::io::{AsyncRead, AsyncWrite};

/// One HTTP/2 response.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Http2Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// An HTTP/2 client. Extra DER roots can be added the same way
/// the HTTP/1.1 client accepts them.
pub struct Http2Client {
    extra_roots: Vec<Vec<u8>>,
}

impl Http2Client {
    pub fn new() -> Self {
        Self {
            extra_roots: Vec::new(),
        }
    }

    pub fn with_extra_root(mut self, der: Vec<u8>) -> Self {
        self.extra_roots.push(der);
        self
    }

    /// GET `raw_url` over HTTP/2 and return the response.
    pub fn get(&self, raw_url: &str) -> Result<Http2Response, NetworkError> {
        let url = Url::parse(raw_url)?;
        if url.scheme != "http" && url.scheme != "https" {
            return Err(NetworkError::InvalidUrl(raw_url.to_string()));
        }
        let extra_roots = self.extra_roots.clone();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|e| NetworkError::Transport(format!("tokio runtime: {e}")))?;
        rt.block_on(get_async(url, extra_roots))
    }
}

async fn get_async(url: Url, extra_roots: Vec<Vec<u8>>) -> Result<Http2Response, NetworkError> {
    let addr = format!("{}:{}", url.host, url.port);
    let stream = tokio::net::TcpStream::connect(addr.as_str())
        .await
        .map_err(|e| NetworkError::Transport(format!("connect {addr}: {e}")))?;
    if url.scheme == "https" {
        let mut config = (*build_tls_config(&extra_roots)?).clone();
        config.alpn_protocols = vec![b"h2".to_vec()];
        let config = Arc::new(config);
        let connector = tokio_rustls::TlsConnector::from(config);
        let name = server_name(&url.host)?;
        let tls = connector
            .connect(name, stream)
            .await
            .map_err(|e| NetworkError::Tls(format!("TLS handshake: {e}")))?;
        run_h2(tls, &url).await
    } else {
        run_h2(stream, &url).await
    }
}

async fn run_h2<T>(io: T, url: &Url) -> Result<Http2Response, NetworkError>
where
    T: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut send_request, connection) = h2::client::handshake(io)
        .await
        .map_err(|e| NetworkError::Http2(format!("handshake: {e}")))?;
    tokio::spawn(async move {
        let _ = connection.await;
    });
    let uri = format!(
        "{}://{}:{}{}",
        url.scheme,
        url.host,
        url.port,
        url.request_target()
    );
    let request = http::Request::builder()
        .method(http::Method::GET)
        .uri(uri)
        .body(())
        .map_err(|e| NetworkError::Http2(format!("bad request: {e}")))?;
    let (response_future, _send_stream) = send_request
        .send_request(request, true)
        .map_err(|e| NetworkError::Http2(format!("send: {e}")))?;
    let (head, mut body) = response_future
        .await
        .map_err(|e| NetworkError::Http2(format!("response: {e}")))?
        .into_parts();
    let mut bytes = Vec::new();
    while let Some(chunk) = body.data().await {
        let chunk = chunk.map_err(|e| NetworkError::Http2(format!("body: {e}")))?;
        bytes.extend_from_slice(&chunk);
    }
    Ok(Http2Response {
        status: head.status.as_u16(),
        headers: head
            .headers
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or("").to_string()))
            .collect(),
        body: bytes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc;

    /// Spawn a one-shot h2c server on loopback answering `body`
    /// with status 200. Returns the port it listens on.
    fn spawn_h2c_server(body: &'static [u8]) -> u16 {
        let (port_tx, port_rx) = mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
                    .await
                    .unwrap();
                port_tx.send(listener.local_addr().unwrap().port()).unwrap();
                let (socket, _) = listener.accept().await.unwrap();
                let mut conn = h2::server::handshake(socket).await.unwrap();
                while let Some(result) = conn.accept().await {
                    let (_request, mut respond) = result.unwrap();
                    let response = http::Response::builder().status(200).body(()).unwrap();
                    let mut send = respond.send_response(response, false).unwrap();
                    send.send_data(bytes::Bytes::from_static(body), true)
                        .unwrap();
                }
            });
        });
        port_rx.recv().unwrap()
    }

    #[test]
    fn get_over_real_h2c_returns_the_body() {
        let port = spawn_h2c_server(b"hello-h2");
        let client = Http2Client::new();
        let response = client
            .get(&format!("http://127.0.0.1:{port}/hello"))
            .expect("h2 GET works");
        assert_eq!(response.status, 200);
        assert_eq!(response.body, b"hello-h2");
    }

    #[test]
    fn get_against_a_non_h2_server_is_a_typed_error() {
        // A plain TCP listener that closes at once: no HTTP/2
        // preface, so the handshake must fail as Http2.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        std::thread::spawn(move || {
            let _ = listener.accept();
        });
        let client = Http2Client::new();
        let err = client
            .get(&format!("http://127.0.0.1:{port}/"))
            .unwrap_err();
        assert!(
            matches!(err, NetworkError::Http2(_)),
            "expected Http2 error, got {err}"
        );
    }

    #[test]
    fn get_to_an_unreachable_host_is_a_transport_error() {
        let client = Http2Client::new();
        let err = client.get("https://127.0.0.1:1/").unwrap_err();
        assert!(
            matches!(err, NetworkError::Transport(_)),
            "expected Transport error, got {err}"
        );
    }

    #[test]
    fn get_rejects_a_non_http_scheme() {
        let client = Http2Client::new();
        let err = client.get("ftp://example.com/file").unwrap_err();
        assert!(matches!(err, NetworkError::InvalidUrl(_)));
    }
}
