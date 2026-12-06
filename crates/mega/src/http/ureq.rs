//! Cliente HTTP bloqueante (ureq + rustls) para App Fotos.
//!
//! Sustituye al cliente `reqwest` original. Las llamadas bloquean el hilo:
//! App Fotos ejecuta el cliente en un hilo propio con `futures::executor`.

use std::io::Read;
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::Duration;

use async_trait::async_trait;
use futures::io::{AsyncRead, AsyncReadExt, Cursor};
use secrecy::ExposeSecret;
use url::Url;

use crate::error::{Error, Result};
use crate::http::HttpClient;
use crate::protocol::commands::{Request, Response};
use crate::{ClientState, ErrorCode};

/// Cliente HTTP basado en `ureq`.
#[derive(Clone)]
pub struct UreqClient {
    agent: ureq::Agent,
}

impl UreqClient {
    /// Crea el cliente con tiempos de espera razonables para subir partes grandes.
    pub fn new() -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(Duration::from_secs(20))
            .timeout_read(Duration::from_secs(300))
            .timeout_write(Duration::from_secs(600))
            .user_agent("AppFotos/1.0")
            .build();
        UreqClient { agent }
    }
}

impl Default for UreqClient {
    fn default() -> Self {
        Self::new()
    }
}

fn io_err<E: std::fmt::Display>(e: E) -> Error {
    Error::IoError { source: std::io::Error::new(std::io::ErrorKind::Other, e.to_string()) }
}

fn read_all(resp: ureq::Response) -> Result<Vec<u8>> {
    let mut buf = Vec::new();
    resp.into_reader().take(256 * 1024 * 1024).read_to_end(&mut buf)?;
    Ok(buf)
}

#[async_trait]
impl HttpClient for UreqClient {
    async fn send_requests(
        &self,
        state: &ClientState,
        requests: &[Request],
        query_params: &[(&str, &str)],
    ) -> Result<Vec<Response>> {
        let url = {
            let mut url = state.origin.join("/cs")?;
            let mut qs = url.query_pairs_mut();
            let id_counter = state.id_counter.fetch_add(1, Ordering::SeqCst);
            qs.append_pair("id", id_counter.to_string().as_str());
            if let Some(session) = state.session.as_ref() {
                qs.append_pair("sid", session.expose_secret().sid.as_str());
            }
            qs.extend_pairs(query_params);
            qs.finish();
            drop(qs);
            url
        };
        let body = json::to_vec(requests)?;
        let mut delay = state.min_retry_delay;
        for attempt in 1..=state.max_retries {
            if attempt > 1 {
                std::thread::sleep(delay);
                delay = (delay * 2).min(state.max_retry_delay);
            }
            let mut req = self.agent.post(url.as_str()).set("Content-Type", "application/json");
            if let Some(t) = state.timeout {
                req = req.timeout(t);
            }
            let response = match req.send_bytes(&body) {
                Ok(r) => match read_all(r) {
                    Ok(b) => b,
                    Err(_) => continue,
                },
                // Errores de red o del servidor: se reintenta.
                Err(_) => continue,
            };
            if let Ok(code) = json::from_slice::<ErrorCode>(&response) {
                if code == ErrorCode::EAGAIN {
                    continue;
                }
                return Err(Error::from(code));
            }
            let responses: Vec<json::Value> = json::from_slice(&response)?;
            return requests
                .iter()
                .zip(responses)
                .map(|(request, response)| request.parse_response_data(response))
                .collect();
        }
        Err(Error::MaxRetriesReached)
    }

    async fn get(&self, url: Url) -> Result<Pin<Box<dyn AsyncRead + Send>>> {
        let resp = self.agent.get(url.as_str()).call().map_err(io_err)?;
        Ok(Box::pin(Cursor::new(read_all(resp)?)))
    }

    async fn post(
        &self,
        url: Url,
        mut body: Pin<Box<dyn AsyncRead + Send + Sync>>,
        _content_length: Option<u64>,
    ) -> Result<Pin<Box<dyn AsyncRead + Send>>> {
        let mut data = Vec::new();
        body.read_to_end(&mut data).await?;
        let resp = self
            .agent
            .post(url.as_str())
            .set("Content-Type", "application/octet-stream")
            .send_bytes(&data)
            .map_err(io_err)?;
        Ok(Box::pin(Cursor::new(read_all(resp)?)))
    }
}
